//! Keep a nonblocking OS socket between calls. Plain TCP attaches a clone to
//! each task's reactor and wakes both directions on close. TLS TCP
//! streams (opened with `Tcp.connect_tls`) own their reactor and rustls state,
//! like `WebSocket`, and share the same `TcpStream` handle and `Io` semantics.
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
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    runtime::Runtime,
    sync::{Mutex as AsyncMutex, OwnedSemaphorePermit},
};
use tokio_rustls::client::TlsStream;

#[cfg(windows)]
#[path = "windows_io.rs"]
mod windows_io;

struct TlsSession {
    socket: TlsStream<TcpStream>,
    runtime: Runtime,
    reader: Reader,
}

/// The largest `Tcp.read_exact`.
const EXACT: usize = super::peers::TCP_EXACT;

enum Inner {
    Plain {
        socket: Mutex<Option<Open>>,
        reader: AsyncMutex<Reader>,
        writer: AsyncMutex<()>,
    },
    Tls(Mutex<Option<Box<TlsSession>>>),
}

/// A connected socket. One from `Tcp.accept` counts for its listener until it
/// closes (ADR 0377).
struct Open {
    socket: std::net::TcpStream,
    #[cfg(windows)]
    wake: windows_io::Wake,
    _slot: Option<OwnedSemaphorePermit>,
}

impl Open {
    fn clone_socket(&self) -> Result<TcpStream> {
        let socket = self.socket.try_clone()?;
        #[cfg(windows)]
        socket.set_nonblocking(true)?;
        Ok(TcpStream::from_std(socket)?)
    }
}

struct Stream {
    inner: Inner,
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
    async fn receive<S: AsyncRead + Unpin>(
        &mut self,
        socket: &mut S,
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

    // Exactly `count` bytes in reads of at most `limit`. Memory grows with
    // what arrives, not with the count, which often comes from the peer.
    async fn exact<S: AsyncRead + Unpin>(
        &mut self,
        socket: &mut S,
        count: usize,
        limit: usize,
    ) -> Result<Vec<u8>> {
        let mut out: Vec<u8> = self
            .pending
            .drain(..count.min(self.pending.len()))
            .collect();
        while out.len() < count {
            let missing = (count - out.len()).min(limit);
            out.reserve(missing);
            if self.eof
                || (&mut *socket)
                    .take(missing as u64)
                    .read_buf(&mut out)
                    .await?
                    == 0
            {
                self.eof = true;
                let got = out.len();
                return Err(format!("unexpected end of stream: {got} of {count} bytes").into());
            }
        }
        Ok(out)
    }

    // Through `delimiter` without returning more than `cap` bytes. Bytes
    // received past the delimiter stay pending for the next read.
    async fn scan<S: AsyncRead + Unpin>(
        &mut self,
        socket: &mut S,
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

fn plain(socket: std::net::TcpStream, slot: Option<OwnedSemaphorePermit>) -> Value {
    Value::Handle(
        "TcpStream",
        Arc::new(Stream {
            inner: Inner::Plain {
                socket: Mutex::new(Some(Open {
                    socket,
                    #[cfg(windows)]
                    wake: windows_io::Wake::default(),
                    _slot: slot,
                })),
                reader: AsyncMutex::default(),
                writer: AsyncMutex::default(),
            },
        }),
    )
}

/// The stream of a connection that `Tcp.accept` took.
pub(super) fn accepted(socket: TcpStream, slot: OwnedSemaphorePermit) -> Result<Value> {
    Ok(plain(socket.into_std()?, Some(slot)))
}

fn exact_count(value: &Value) -> Result<usize> {
    usize::try_from(value.integer())
        .ok()
        .filter(|n| *n <= EXACT)
        .ok_or_else(|| format!("expected a byte count of 0..{EXACT}").into())
}

pub(in crate::host) fn prepare_send_bytes(value: &Value) -> Result<Vec<u8>> {
    let data = if let Value::Lit(Literal::String(s)) = value {
        s.as_bytes().to_vec()
    } else {
        if array_len(value) > LIMIT {
            return Err("write exceeds 64 KiB".into());
        }
        crate::standard::bytes(value)?
    };
    if data.len() > LIMIT {
        return Err("write exceeds 64 KiB".into());
    }
    Ok(data)
}

fn format_read_result(op: &str, utf8: bool, data: Vec<u8>) -> Result<Value> {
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

pub(in crate::host) fn finish_scan(
    op: &str,
    limit: usize,
    cap: usize,
    scanned: Result<Scan>,
) -> Result<Option<Value>> {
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
}

impl Stream {
    fn is_tls(&self) -> bool {
        matches!(self.inner, Inner::Tls(_))
    }

    fn plain_parts(&self) -> (&Mutex<Option<Open>>, &AsyncMutex<Reader>, &AsyncMutex<()>) {
        match &self.inner {
            Inner::Plain {
                socket,
                reader,
                writer,
            } => (socket, reader, writer),
            Inner::Tls(_) => unreachable!("TLS stream handled via tcp_tls_op"),
        }
    }

    #[cfg(not(windows))]
    fn socket(&self) -> Result<TcpStream> {
        let (socket, _, _) = self.plain_parts();
        let socket = socket.lock().unwrap();
        socket.as_ref().ok_or("stream closed")?.clone_socket()
    }

    #[cfg(windows)]
    fn windows_socket(
        &self,
        direction: windows_io::Direction,
    ) -> Result<windows_io::WindowsIo<TcpStream>> {
        let (socket, _, _) = self.plain_parts();
        let mut socket = socket.lock().unwrap();
        let open = socket.as_mut().ok_or("stream closed")?;
        Ok(windows_io::WindowsIo::new(
            open.clone_socket()?,
            &mut open.wake,
            direction,
        ))
    }

    fn read_socket(&self) -> Result<impl AsyncRead + Unpin> {
        #[cfg(not(windows))]
        return self.socket();
        #[cfg(windows)]
        self.windows_socket(windows_io::Direction::Read)
    }

    fn close(&self) {
        match &self.inner {
            Inner::Plain { socket, .. } => {
                if let Some(open) = socket.lock().unwrap().take() {
                    #[cfg(windows)]
                    drop(open.wake);
                    let _ = open.socket.shutdown(Shutdown::Both);
                }
            }
            Inner::Tls(slot) => {
                if let Ok(mut guard) = slot.lock() {
                    guard.take();
                }
            }
        }
    }

    async fn send(&self, ctrl: &Control, value: &Value) -> Result<Value> {
        let data = prepare_send_bytes(value)?;
        let (_, _, writer) = self.plain_parts();
        let _writer = writer.try_lock().map_err(|_| "TCP writer busy")?;
        #[cfg(windows)]
        let socket = self.windows_socket(windows_io::Direction::Write)?;
        #[cfg(not(windows))]
        let mut socket = self.socket()?;
        let result: Result<()> = tokio::select! {
            biased;
            _ = ctrl.interrupt() => Err("timeout or cancellation".into()),
            result = socket.write_all(&data) => result.map_err(Into::into),
        };
        // An interrupted write may already have sent a prefix.
        if result.is_err() {
            self.close();
        }
        result?;
        Ok(Value::Lit(Literal::Unit))
    }

    async fn read(&self, ctrl: &Control, op: &str, size: usize) -> Result<Value> {
        let (_, reader, _) = self.plain_parts();
        let mut reader = reader.try_lock().map_err(|_| "TCP reader busy")?;
        let mut socket = self.read_socket()?;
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
        format_read_result(op, utf8, data)
    }

    // `Tcp.read_exact` (ADR 0377). Bytes of an incomplete read are lost, so
    // it closes the connection unless every byte arrived.
    async fn exact(&self, ctrl: &Control, count: usize, limit: usize) -> Result<Value> {
        // Nothing to wait for, whatever the state of the stream.
        if count == 0 {
            return Ok(crate::standard::array(vec![])?);
        }
        let (_, reader, _) = self.plain_parts();
        let mut reader = reader.try_lock().map_err(|_| "TCP reader busy")?;
        let mut socket = self.read_socket()?;
        let data = tokio::select! {
            biased;
            _ = ctrl.interrupt() => Err("timeout or cancellation".into()),
            result = reader.exact(&mut socket, count, limit) => result,
        };
        if data.is_err() {
            self.close();
        }
        Ok(crate::standard::array(data?)?)
    }

    // `Io.read_until` and `Io.read_line` (ADR 0082). Like the other reads,
    // a failure, timeout or cancellation closes the connection.
    async fn scan(&self, ctrl: &Control, op: &str, args: &[Value], limit: usize) -> Result<Value> {
        let (delimiter, cap) = if op == "Io.read_line" {
            (b'\n', limit + 2)
        } else {
            (io::delimiter(&args[1])?, io::read_size(&args[2], limit)?)
        };
        let (_, reader, _) = self.plain_parts();
        let mut reader = reader.try_lock().map_err(|_| "TCP reader busy")?;
        let mut socket = self.read_socket()?;
        let scanned = tokio::select! {
            biased;
            _ = ctrl.interrupt() => Err("timeout or cancellation".into()),
            result = reader.scan(&mut socket, delimiter, cap, limit) => result,
        };
        match finish_scan(op, limit, cap, scanned) {
            Ok(value) => io::option(value),
            Err(error) => {
                drop(reader);
                self.close();
                Err(error)
            }
        }
    }

    fn tls_op(&self, ctrl: &Control, op: &str, args: &[Value], limit: usize) -> Result<Value> {
        let Inner::Tls(slot) = &self.inner else {
            unreachable!("plain stream routed to tls_op");
        };
        if op == "Tcp.read_exact" && exact_count(&args[1])? == 0 {
            return Ok(crate::standard::array(vec![])?);
        }
        let mut guard = slot.try_lock().map_err(|_| "TCP stream busy")?;
        if matches!(op, "Tcp.close" | "Io.close") {
            guard.take();
            return Ok(Value::Lit(Literal::Unit));
        }
        let session = guard.as_mut().ok_or("stream closed")?;
        match op {
            "Io.flush" => {
                let res: Result<()> = session.runtime.block_on(async {
                    tokio::select! {
                        biased;
                        _ = ctrl.interrupt() => Err("timeout or cancellation".into()),
                        r = session.socket.flush() => r.map_err(Into::into),
                    }
                });
                if res.is_err() {
                    guard.take();
                }
                res?;
                Ok(io::unit())
            }
            "Tcp.write" | "Tcp.send" | "Tcp.send_text" | "Tcp.send_binary" | "Io.write" => {
                let data = prepare_send_bytes(&args[1])?;
                let res: Result<()> = session.runtime.block_on(async {
                    tokio::select! {
                        biased;
                        _ = ctrl.interrupt() => Err("timeout or cancellation".into()),
                        r = async {
                            session.socket.write_all(&data).await?;
                            session.socket.flush().await
                        } => r.map_err(Into::into),
                    }
                });
                if res.is_err() {
                    guard.take();
                }
                res?;
                Ok(Value::Lit(Literal::Unit))
            }
            "Tcp.read_exact" => {
                let count = exact_count(&args[1])?;
                let data = session.runtime.block_on(async {
                    tokio::select! {
                        biased;
                        _ = ctrl.interrupt() => Err("timeout or cancellation".into()),
                        r = session.reader.exact(&mut session.socket, count, limit) => r,
                    }
                });
                if data.is_err() {
                    guard.take();
                }
                Ok(crate::standard::array(data?)?)
            }
            "Io.read_until" | "Io.read_line" => {
                let (delimiter, cap) = if op == "Io.read_line" {
                    (b'\n', limit + 2)
                } else {
                    (io::delimiter(&args[1])?, io::read_size(&args[2], limit)?)
                };
                let scanned = session.runtime.block_on(async {
                    tokio::select! {
                        biased;
                        _ = ctrl.interrupt() => Err("timeout or cancellation".into()),
                        r = session.reader.scan(&mut session.socket, delimiter, cap, limit) => r,
                    }
                });
                match finish_scan(op, limit, cap, scanned) {
                    Ok(value) => io::option(value),
                    Err(error) => {
                        guard.take();
                        Err(error)
                    }
                }
            }
            "Io.read" | "Tcp.read" | "Tcp.recv" | "Tcp.recv_text" | "Tcp.recv_binary"
            | "Tcp.next" => {
                let (effective_op, size) = if op == "Io.read" {
                    ("Tcp.recv", io::read_cap(&args[1], limit)?)
                } else if op == "Tcp.next" {
                    let chunks = handle::<Chunks>(&args[0]);
                    ("Tcp.recv", chunks.size)
                } else {
                    let size = args.get(1).map_or(limit as i64, Value::integer);
                    let size = usize::try_from(size)
                        .ok()
                        .filter(|n| (1..=limit).contains(n))
                        .ok_or_else(|| format!("expected a read size of 1..{limit}"))?;
                    (op, size)
                };
                let utf8 = effective_op == "Tcp.recv_text";
                let (interrupted, outcome) = session.runtime.block_on(async {
                    tokio::select! {
                        biased;
                        _ = ctrl.interrupt() => (true, Err("timeout or cancellation".into())),
                        r = session.reader.receive(&mut session.socket, size, utf8) => (false, r),
                    }
                });
                let data = match outcome {
                    Ok(Some(data)) => data,
                    Ok(None) => return Err("TCP read size too small for a UTF-8 character".into()),
                    Err(error) => {
                        if !interrupted || effective_op != "Tcp.read" {
                            guard.take();
                        }
                        return Err(error);
                    }
                };
                format_read_result(effective_op, utf8, data)
            }
            _ => unreachable!("checked TLS TCP operation"),
        }
    }
}

pub(in crate::host) fn is_tls_op(op: &str, args: &[Value]) -> bool {
    if op == "Tcp.connect_tls" {
        return true;
    }
    if op == "Tcp.next" {
        return matches!(args.first(), Some(Value::Handle("TcpChunks", _)))
            && handle::<Chunks>(&args[0]).stream.is_tls();
    }
    if (op.starts_with("Tcp.") && op != "Tcp.exchange" && op != "Tcp.connect")
        || (op.starts_with("Io.") && matches!(args.first(), Some(Value::Handle("TcpStream", _))))
    {
        return matches!(args.first(), Some(Value::Handle("TcpStream", _)))
            && handle::<Stream>(&args[0]).is_tls();
    }
    false
}

impl Policy {
    pub(in crate::host) fn tcp_tls_op(
        &self,
        ctrl: &Control,
        op: &str,
        args: &[Value],
    ) -> Result<Value> {
        if op == "Tcp.connect_tls" {
            let name = text(&args[0]);
            let addr = text(&args[1]).parse::<SocketAddr>()?;
            if !self.network.contains(&addr) {
                return Err("permission denied: Tcp.connect_tls".into());
            }
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?;
            let socket = runtime.block_on(async {
                tokio::select! {
                    biased;
                    _ = ctrl.interrupt() => Err("timeout or cancellation".into()),
                    result = self.tls_connect_raw(name, addr) => result,
                }
            })?;
            return Ok(Value::Handle(
                "TcpStream",
                Arc::new(Stream {
                    inner: Inner::Tls(Mutex::new(Some(Box::new(TlsSession {
                        socket,
                        runtime,
                        reader: Reader::default(),
                    })))),
                }),
            ));
        }
        let limit = self.receive_limit.0;
        if op == "Tcp.chunks" {
            let stream = handle::<Stream>(&args[0]);
            let size = args.get(1).map_or(limit as i64, Value::integer);
            let size = usize::try_from(size)
                .ok()
                .filter(|n| (1..=limit).contains(n))
                .ok_or_else(|| format!("expected a read size of 1..{limit}"))?;
            if let Inner::Tls(slot) = &stream.inner
                && slot.try_lock().map_err(|_| "TCP stream busy")?.is_none()
            {
                return Err("stream closed".into());
            }
            return Ok(Value::Handle(
                "TcpChunks",
                Arc::new(Chunks { stream, size }),
            ));
        }
        let stream = if op == "Tcp.next" {
            handle::<Chunks>(&args[0]).stream.clone()
        } else {
            handle::<Stream>(&args[0])
        };
        stream.tls_op(ctrl, op, args, limit)
    }

    pub(in crate::host) async fn tcp_op(
        &self,
        ctrl: &Control,
        op: &str,
        args: &[Value],
    ) -> Result<Value> {
        if op == "Tcp.listen" || matches!(args.first(), Some(Value::Handle("TcpListener", _))) {
            return self.tcp_listener_op(ctrl, op, args).await;
        }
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
            return Ok(plain(socket, None));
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
                let (socket, _, _) = stream.plain_parts();
                if socket.lock().unwrap().is_none() {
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
            "Tcp.read_exact" => stream.exact(ctrl, exact_count(&args[1])?, limit).await,
            "Tcp.chunks" | "Tcp.read" | "Tcp.recv" | "Tcp.recv_text" | "Tcp.recv_binary" => {
                let limit = self.receive_limit.0;
                let size = args.get(1).map_or(limit as i64, Value::integer);
                let size = usize::try_from(size)
                    .ok()
                    .filter(|n| (1..=limit).contains(n))
                    .ok_or_else(|| format!("expected a read size of 1..{limit}"))?;
                if op == "Tcp.chunks" {
                    let (socket, _, _) = stream.plain_parts();
                    if socket.lock().unwrap().is_none() {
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        pin::Pin,
        task::{Context, Poll},
    };

    /// Fills each read and records how much it asked for.
    struct Source(Vec<usize>);

    impl AsyncRead for Source {
        fn poll_read(
            mut self: Pin<&mut Self>,
            _: &mut Context<'_>,
            buf: &mut tokio::io::ReadBuf<'_>,
        ) -> Poll<std::io::Result<()>> {
            let n = buf.remaining();
            buf.put_slice(&vec![7; n]);
            self.0.push(n);
            Poll::Ready(Ok(()))
        }
    }

    #[test]
    fn an_exact_read_receives_at_most_the_limit_at_once() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        for (count, limit, reads) in [
            (10, 4, &[4, 4, 2][..]),
            (4, 4, &[4]),
            (100_000, 524_288, &[100_000]),
        ] {
            let mut source = Source(vec![]);
            let data = runtime.block_on(Reader::default().exact(&mut source, count, limit));
            assert_eq!(data.unwrap(), vec![7; count]);
            assert_eq!(source.0, reads);
        }
    }
}
