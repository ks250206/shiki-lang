//! Keep a nonblocking OS socket between calls. Each task attaches a clone
//! to its own reactor, so shutdown on any alias also wakes active readers.
use crate::host::{
    Control, LIMIT, Policy, Result, Value, array_len,
    io::{self, Scan},
    string,
    sync::handle,
    text,
};
use shiki_syntax::{Literal, Span};
use std::{
    net::{Shutdown, SocketAddr},
    sync::{Arc, Mutex},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    sync::Mutex as AsyncMutex,
};

struct Stream {
    socket: Mutex<Option<std::net::TcpStream>>,
    reader: AsyncMutex<Reader>,
    writer: AsyncMutex<()>,
}

struct Chunks {
    stream: Arc<Stream>,
    size: usize,
}

#[derive(Default)]
struct Reader {
    // Received bytes not yet returned: the start of an incomplete UTF-8
    // scalar, or what `Io.read_until` read past its delimiter. Raw reads
    // must see these first, even through another alias or a chunks iterator.
    pending: Vec<u8>,
    eof: bool,
}

impl Reader {
    async fn receive(
        &mut self,
        socket: &mut TcpStream,
        size: usize,
        utf8: bool,
    ) -> Result<Option<Vec<u8>>> {
        if self.eof && self.pending.is_empty() {
            return Ok(Some(vec![]));
        }
        let mut data = if self.pending.is_empty() {
            let mut data = vec![0; size];
            let n = socket.read(&mut data).await?;
            data.truncate(n);
            self.eof = n == 0;
            data
        } else {
            self.pending.drain(..size.min(self.pending.len())).collect()
        };
        if utf8 {
            while let Err(error) = std::str::from_utf8(&data) {
                if error.error_len().is_some() {
                    return Err("invalid TCP UTF-8".into());
                }
                if error.valid_up_to() != 0 {
                    // The incomplete tail is read again before later bytes.
                    let tail = data.split_off(error.valid_up_to());
                    self.pending.splice(..0, tail);
                    break;
                }
                if data.len() == size {
                    // A larger text read or a byte read can recover the prefix.
                    self.pending.splice(..0, data);
                    return Ok(None);
                }
                let next = if self.pending.is_empty() {
                    socket.read_u8().await?
                } else {
                    self.pending.remove(0)
                };
                data.push(next);
            }
        }
        Ok(Some(data))
    }

    // Through `delimiter` without returning more than `cap` bytes. Bytes
    // received past the delimiter stay pending for the next read.
    async fn scan(
        &mut self,
        socket: &mut TcpStream,
        delimiter: u8,
        cap: usize,
        chunk: usize,
    ) -> Result<Scan> {
        let mut out = Vec::new();
        loop {
            if self.pending.is_empty() {
                if self.eof {
                    return Ok(Scan::End(out));
                }
                let mut data = vec![0; chunk];
                let n = socket.read(&mut data).await?;
                if n == 0 {
                    self.eof = true;
                    return Ok(Scan::End(out));
                }
                data.truncate(n);
                self.pending = data;
            }
            let window = self.pending.len().min(cap - out.len());
            if let Some(i) = self.pending[..window].iter().position(|&b| b == delimiter) {
                out.extend(self.pending.drain(..=i));
                return Ok(Scan::Found(out));
            }
            out.extend(self.pending.drain(..window));
            if out.len() == cap {
                return Ok(Scan::Full);
            }
        }
    }
}

impl Stream {
    fn socket(&self) -> Result<TcpStream> {
        let socket = self.socket.lock().unwrap();
        Ok(TcpStream::from_std(
            socket.as_ref().ok_or("stream closed")?.try_clone()?,
        )?)
    }

    fn close(&self) {
        if let Some(socket) = self.socket.lock().unwrap().take() {
            let _ = socket.shutdown(Shutdown::Both);
        }
    }

    async fn send(&self, ctrl: &Control, value: &Value) -> Result<Value> {
        let owned;
        let data = if let Value::Lit(Literal::String(s)) = value {
            s.as_bytes()
        } else {
            if array_len(value) > LIMIT {
                return Err("write exceeds 64 KiB".into());
            }
            owned = crate::standard::bytes(value)?;
            &owned[..]
        };
        if data.len() > LIMIT {
            return Err("write exceeds 64 KiB".into());
        }
        let _writer = self.writer.try_lock().map_err(|_| "TCP writer busy")?;
        let mut socket = self.socket()?;
        let result: Result<()> = tokio::select! {
            biased;
            _ = ctrl.interrupt() => Err("timeout or cancellation".into()),
            result = socket.write_all(data) => result.map_err(Into::into),
        };
        // An interrupted write may already have sent a prefix.
        if result.is_err() {
            self.close();
        }
        result?;
        Ok(Value::Lit(Literal::Unit))
    }

    async fn read(&self, ctrl: &Control, op: &str, size: usize) -> Result<Value> {
        let mut reader = self.reader.try_lock().map_err(|_| "TCP reader busy")?;
        let mut socket = self.socket()?;
        let utf8 = op == "Tcp.recv_text";
        let data = tokio::select! {
            biased;
            _ = ctrl.interrupt() => {
                // Tcp.read is the original, resumable byte-read API.
                if op != "Tcp.read" {
                    self.close();
                }
                return Err("timeout or cancellation".into());
            },
            result = reader.receive(&mut socket, size, utf8) => match result {
                Ok(Some(data)) => data,
                Ok(None) => return Err("TCP read size too small for a UTF-8 character".into()),
                Err(error) => {
                    self.close();
                    return Err(error);
                }
            },
        };
        if op == "Tcp.read" {
            return Ok(crate::standard::array(data)?);
        }
        let (name, fields) = if data.is_empty() {
            ("None", vec![])
        } else if utf8 {
            ("Some", vec![string(String::from_utf8(data)?)])
        } else {
            ("Some", vec![crate::standard::array(data)?])
        };
        Value::variant(name, fields, Span::default()).map_err(|d| d.message.into())
    }
}

impl Stream {
    // `Io.read_until` and `Io.read_line` (ADR 0082). Like the other reads,
    // a failure, timeout or cancellation closes the connection.
    async fn scan(&self, ctrl: &Control, op: &str, args: &[Value], limit: usize) -> Result<Value> {
        let (delimiter, cap) = if op == "Io.read_line" {
            (b'\n', limit + 2)
        } else {
            (io::delimiter(&args[1])?, io::read_size(&args[2], limit)?)
        };
        let mut reader = self.reader.try_lock().map_err(|_| "TCP reader busy")?;
        let mut socket = self.socket()?;
        let scanned = tokio::select! {
            biased;
            _ = ctrl.interrupt() => Err("timeout or cancellation".into()),
            result = reader.scan(&mut socket, delimiter, cap, limit) => result,
        };
        let value = (|| -> Result<Option<Value>> {
            let mut data = match scanned? {
                Scan::Found(data) => data,
                Scan::End(data) if data.is_empty() => return Ok(None),
                Scan::End(data) => data,
                Scan::Full if op == "Io.read_line" => {
                    return Err(format!("line exceeds {limit} bytes").into());
                }
                Scan::Full => return Err(format!("delimiter not found within {cap} bytes").into()),
            };
            if op != "Io.read_line" {
                return Ok(Some(crate::standard::array(data)?));
            }
            if data.last() == Some(&b'\n') {
                data.pop();
                if data.last() == Some(&b'\r') {
                    data.pop();
                }
            }
            if data.len() > limit {
                return Err(format!("line exceeds {limit} bytes").into());
            }
            let text = String::from_utf8(data).map_err(|_| "invalid UTF-8 line")?;
            Ok(Some(string(text)))
        })();
        match value {
            Ok(value) => io::option(value),
            Err(error) => {
                drop(reader);
                self.close();
                Err(error)
            }
        }
    }
}

impl Policy {
    pub(in crate::host) async fn tcp_op(
        &self,
        ctrl: &Control,
        op: &str,
        args: &[Value],
    ) -> Result<Value> {
        if op == "Tcp.connect" {
            let addr = text(&args[0]).parse::<SocketAddr>()?;
            if !self.network.contains(&addr) {
                return Err("permission denied: Tcp.connect".into());
            }
            let socket = tokio::select! {
                biased;
                _ = ctrl.interrupt() => return Err("timeout or cancellation".into()),
                result = TcpStream::connect(addr) => result?.into_std()?,
            };
            return Ok(Value::Handle(
                "TcpStream",
                Arc::new(Stream {
                    socket: Mutex::new(Some(socket)),
                    reader: AsyncMutex::default(),
                    writer: AsyncMutex::default(),
                }),
            ));
        }
        if op == "Tcp.next" {
            let chunks = handle::<Chunks>(&args[0]);
            return chunks.stream.read(ctrl, op, chunks.size).await;
        }
        let stream = handle::<Stream>(&args[0]);
        let limit = self.receive_limit.0;
        match op {
            "Io.read" => {
                let size = io::read_cap(&args[1], limit)?;
                return stream.read(ctrl, "Tcp.recv", size).await;
            }
            "Io.read_until" | "Io.read_line" => return stream.scan(ctrl, op, args, limit).await,
            "Io.write" => return stream.send(ctrl, &args[1]).await,
            "Io.flush" => {
                if stream.socket.lock().unwrap().is_none() {
                    return Err("stream closed".into());
                }
                return Ok(io::unit());
            }
            _ => {}
        }
        match op {
            "Tcp.close" | "Io.close" => {
                stream.close();
                Ok(Value::Lit(Literal::Unit))
            }
            "Tcp.write" | "Tcp.send" | "Tcp.send_text" | "Tcp.send_binary" => {
                stream.send(ctrl, &args[1]).await
            }
            "Tcp.chunks" | "Tcp.read" | "Tcp.recv" | "Tcp.recv_text" | "Tcp.recv_binary" => {
                let limit = self.receive_limit.0;
                let size = args.get(1).map_or(limit as i64, Value::integer);
                let size = usize::try_from(size)
                    .ok()
                    .filter(|n| (1..=limit).contains(n))
                    .ok_or_else(|| format!("expected a read size of 1..{limit}"))?;
                if op == "Tcp.chunks" {
                    if stream.socket.lock().unwrap().is_none() {
                        return Err("stream closed".into());
                    }
                    Ok(Value::Handle(
                        "TcpChunks",
                        Arc::new(Chunks { stream, size }),
                    ))
                } else {
                    stream.read(ctrl, op, size).await
                }
            }
            _ => unreachable!("checked TCP operation"),
        }
    }
}
