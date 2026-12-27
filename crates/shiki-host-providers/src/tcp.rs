//! `Tcp`, and `Io` on its streams. A plain stream reads and writes at the
//! same time through separate locks; a TLS session does one thing at a time.
use crate::{
    host::{
        LIMIT,
        network::{TCP_EXACT, policy},
    },
    net::{Transport, later, read_text},
    op::{Args, Reply, Result, Work, entries},
};
use std::{
    io,
    net::Shutdown,
    pin::Pin,
    sync::{Arc, Mutex, PoisonError},
    task::{Context, Poll, ready},
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf},
    net::TcpStream,
    sync::{Mutex as AsyncMutex, OwnedSemaphorePermit},
};

#[cfg(windows)]
#[path = "../../shiki-interpreter/src/host/network/windows_io.rs"]
mod windows_io;

pub struct Session {
    socket: Box<dyn Transport>,
    reader: Reader,
}

/// A connected socket. One from `Tcp.accept` counts for its listener until it
/// closes (ADR 0377). An operation in progress shares the socket but not the
/// slot, so a close frees the slot without waiting for that operation to end.
pub struct Open {
    socket: Arc<TcpStream>,
    #[cfg(windows)]
    wake: windows_io::Wake,
    _slot: Option<OwnedSemaphorePermit>,
}

/// A byte stream that another protocol puts behind the same operations. Only
/// that protocol's module names one, so a program without it links none.
pub trait Duplex: Send + Sync {
    /// At most `size` bytes. Empty at the end.
    fn read(&self, size: usize) -> Boxed<'_, Vec<u8>>;
    fn scan(&self, delimiter: u8, cap: usize) -> Boxed<'_, Scan>;
    fn write(&self, data: Vec<u8>) -> Boxed<'_, ()>;
    fn flush(&self) -> Boxed<'_, ()>;
    fn close(&self) -> Boxed<'_, ()>;
    fn abort(&self);
    fn as_any(&self) -> &dyn std::any::Any;
}
pub type Boxed<'a, T> = Pin<Box<dyn Future<Output = Result<T>> + Send + 'a>>;

pub enum Stream {
    /// Bounded by its own idle timeout, not by the policy's `timeout_ms`.
    Body(Box<dyn Duplex>),
    Plain {
        socket: Mutex<Option<Open>>,
        reader: AsyncMutex<Reader>,
        writer: AsyncMutex<()>,
    },
    Tls(AsyncMutex<Option<Session>>),
}

/// `Tcp.chunks`: a fixed read size on a shared stream.
struct Chunks {
    stream: Arc<Stream>,
    size: usize,
}

#[derive(Default)]
pub struct Reader {
    /// Received bytes not yet returned: the start of an incomplete UTF-8
    /// scalar, or what `Io.read_until` read past its delimiter.
    pending: Vec<u8>,
    eof: bool,
}

pub enum Scan {
    Found(Vec<u8>),
    End(Vec<u8>),
    Full,
}

/// One direction of a shared socket. Its lock holder is the only user.
struct Half(Arc<TcpStream>);

impl AsyncRead for Half {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        loop {
            ready!(self.0.poll_read_ready(cx))?;
            match self.0.try_read(buf.initialize_unfilled()) {
                Ok(n) => {
                    buf.advance(n);
                    return Poll::Ready(Ok(()));
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                Err(e) => return Poll::Ready(Err(e)),
            }
        }
    }
}

impl AsyncWrite for Half {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<io::Result<usize>> {
        loop {
            ready!(self.0.poll_write_ready(cx))?;
            match self.0.try_write(data) {
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                result => return Poll::Ready(result),
            }
        }
    }
    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
    fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(socket2::SockRef::from(&*self.0).shutdown(Shutdown::Write))
    }
}

impl Reader {
    /// `None`: `size` is too small for the next UTF-8 scalar.
    async fn receive(
        &mut self,
        socket: &mut (impl AsyncRead + Unpin + ?Sized),
        size: usize,
        utf8: bool,
    ) -> Result<Option<Vec<u8>>> {
        if self.eof && self.pending.is_empty() {
            return Ok(Some(vec![]));
        }
        let mut data = if self.pending.is_empty() {
            let mut data = Vec::with_capacity(size);
            let n = (&mut *socket).take(size as u64).read_buf(&mut data).await?;
            self.eof = n == 0;
            data
        } else {
            self.pending.drain(..size.min(self.pending.len())).collect()
        };
        while utf8 && let Err(error) = std::str::from_utf8(&data) {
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
        Ok(Some(data))
    }

    /// Exactly `count` bytes in reads of at most `limit`. Memory grows with
    /// what arrives, not with the count, which often comes from the peer.
    async fn exact(
        &mut self,
        socket: &mut (impl AsyncRead + Unpin + ?Sized),
        count: usize,
        limit: usize,
    ) -> Result<Vec<u8>> {
        let ready = count.min(self.pending.len());
        let mut out: Vec<u8> = self.pending.drain(..ready).collect();
        while out.len() < count {
            let missing = (count - out.len()).min(limit);
            out.reserve(missing);
            let mut source = (&mut *socket).take(missing as u64);
            if self.eof || source.read_buf(&mut out).await? == 0 {
                self.eof = true;
                let got = out.len();
                return Err(format!("unexpected end of stream: {got} of {count} bytes").into());
            }
        }
        Ok(out)
    }

    /// Through `delimiter`, without returning more than `cap` bytes.
    async fn scan(
        &mut self,
        socket: &mut (impl AsyncRead + Unpin + ?Sized),
        delimiter: u8,
        cap: usize,
        chunk: usize,
    ) -> Result<Scan> {
        let mut out = Vec::new();
        loop {
            if self.pending.is_empty() {
                let end = self.eof || {
                    self.pending.reserve(chunk);
                    let mut source = (&mut *socket).take(chunk as u64);
                    source.read_buf(&mut self.pending).await? == 0
                };
                if end {
                    self.eof = true;
                    return Ok(Scan::End(out));
                }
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
    pub fn tls(socket: Box<dyn Transport>) -> Self {
        Self::Tls(AsyncMutex::new(Some(Session {
            socket,
            reader: Reader::default(),
        })))
    }

    /// `slot` is that of an accepted connection.
    pub fn plain(socket: TcpStream, slot: Option<OwnedSemaphorePermit>) -> Self {
        Self::Plain {
            socket: Mutex::new(Some(Open {
                socket: Arc::new(socket),
                #[cfg(windows)]
                wake: windows_io::Wake::default(),
                _slot: slot,
            })),
            reader: AsyncMutex::default(),
            writer: AsyncMutex::default(),
        }
    }

    /// Ends every operation on the stream, also one of another alias.
    fn close(&self) -> Result<()> {
        match self {
            Self::Plain { socket, .. } => {
                // Shut down and free the slot before the lock: another close
                // that finds the stream closed may return at once.
                let mut socket = socket.lock().unwrap_or_else(PoisonError::into_inner);
                if let Some(open) = socket.take() {
                    #[cfg(windows)]
                    drop(open.wake);
                    let _ = socket2::SockRef::from(&*open.socket).shutdown(Shutdown::Both);
                }
            }
            Self::Tls(slot) => {
                slot.try_lock().map_err(|_| "TCP stream busy")?.take();
            }
            Self::Body(body) => body.abort(),
        }
        Ok(())
    }

    /// Fails on a closed stream.
    fn check(&self) -> Result<()> {
        match self {
            Self::Plain { .. } => self.half().map(drop),
            Self::Body(_) => Err(FOREIGN.into()),
            Self::Tls(slot) => match &*slot.try_lock().map_err(|_| "TCP stream busy")? {
                Some(_) => Ok(()),
                None => Err("stream closed".into()),
            },
        }
    }

    fn half(&self) -> Result<Half> {
        let Self::Plain { socket, .. } = self else {
            return Err(FOREIGN.into());
        };
        let socket = socket.lock().unwrap_or_else(PoisonError::into_inner);
        Ok(Half(socket.as_ref().ok_or("stream closed")?.socket.clone()))
    }

    #[cfg(windows)]
    fn windows_half(
        &self,
        direction: windows_io::Direction,
    ) -> Result<windows_io::WindowsIo<Half>> {
        let Self::Plain { socket, .. } = self else {
            return Err(FOREIGN.into());
        };
        let mut socket = socket.lock().unwrap_or_else(PoisonError::into_inner);
        let open = socket.as_mut().ok_or("stream closed")?;
        Ok(windows_io::WindowsIo::new(
            Half(open.socket.clone()),
            &mut open.wake,
            direction,
        ))
    }

    fn read_half(&self) -> Result<impl AsyncRead + Unpin> {
        #[cfg(not(windows))]
        return self.half();
        #[cfg(windows)]
        self.windows_half(windows_io::Direction::Read)
    }
}

const FOREIGN: &str = "use Io on an HTTP stream";

/// The operations of `Io` on another protocol's stream.
fn duplex(
    stream: Arc<Stream>,
    work: impl for<'a> FnOnce(&'a dyn Duplex) -> Boxed<'a, Reply> + Send + 'static,
) -> Result<Work> {
    Work::later(async move {
        match &*stream {
            Stream::Body(body) => work(&**body).await,
            _ => Err(FOREIGN.into()),
        }
    })
}

/// Closes a plain stream when an operation fails or is dropped halfway: its
/// position in the byte stream is unknown then.
struct Close<'a>(Option<&'a Stream>);

impl Drop for Close<'_> {
    fn drop(&mut self) {
        if let Some(stream) = self.0 {
            let _ = stream.close();
        }
    }
}

fn outgoing(args: &Args<'_>, i: usize) -> Result<Vec<u8>> {
    if args.size(i)? > LIMIT {
        return Err("write exceeds 64 KiB".into());
    }
    Ok(args.bytes(i)?.to_vec())
}

fn send(args: &Args<'_>) -> Result<Work> {
    let stream = args.resource::<Stream>(0)?;
    let data = outgoing(args, 1)?;
    if matches!(&*stream, Stream::Body(_)) {
        return duplex(stream, |body| {
            Box::pin(async move { body.write(data).await.map(|()| Reply::unit()) })
        });
    }
    later(async move {
        match &*stream {
            Stream::Body(_) => return Err(FOREIGN.into()),
            Stream::Plain { writer, .. } => {
                let _writer = writer.try_lock().map_err(|_| "TCP writer busy")?;
                #[cfg(windows)]
                let socket = stream.windows_half(windows_io::Direction::Write)?;
                #[cfg(not(windows))]
                let mut socket = stream.half()?;
                let mut close = Close(Some(&stream));
                socket.write_all(&data).await?;
                close.0 = None;
            }
            Stream::Tls(slot) => {
                let mut slot = slot.try_lock().map_err(|_| "TCP stream busy")?;
                let mut session = slot.take().ok_or("stream closed")?;
                session.socket.write_all(&data).await?;
                session.socket.flush().await?;
                *slot = Some(session);
            }
        }
        Ok(Reply::unit())
    })
}

fn flush(args: &Args<'_>) -> Result<Work> {
    let stream = args.resource::<Stream>(0)?;
    if matches!(&*stream, Stream::Body(_)) {
        return duplex(stream, |body| {
            Box::pin(async move { body.flush().await.map(|()| Reply::unit()) })
        });
    }
    later(async move {
        let Stream::Tls(slot) = &*stream else {
            return stream.check().map(|()| Reply::unit());
        };
        let mut slot = slot.try_lock().map_err(|_| "TCP stream busy")?;
        let mut session = slot.take().ok_or("stream closed")?;
        session.socket.flush().await?;
        *slot = Some(session);
        Ok(Reply::unit())
    })
}

#[derive(Clone, Copy, PartialEq)]
enum Read {
    /// `Tcp.read`: bytes, empty at the end. A timeout keeps the stream.
    Raw,
    Bytes,
    Text,
}

const SMALL: &str = "TCP read size too small for a UTF-8 character";

fn read(stream: Arc<Stream>, size: usize, kind: Read) -> Result<Work> {
    let utf8 = kind == Read::Text;
    later(async move {
        let data = match &*stream {
            Stream::Body(_) => return Err(FOREIGN.into()),
            Stream::Plain { reader, .. } => {
                let mut reader = reader.try_lock().map_err(|_| "TCP reader busy")?;
                let mut socket = stream.read_half()?;
                let mut close = Close((kind != Read::Raw).then_some(&stream));
                let received = reader.receive(&mut socket, size, utf8).await;
                if received.is_err() {
                    close.0 = Some(&stream);
                }
                let received = received?;
                close.0 = None;
                received.ok_or(SMALL)?
            }
            Stream::Tls(slot) => {
                let mut slot = slot.try_lock().map_err(|_| "TCP stream busy")?;
                if kind == Read::Raw {
                    // The session stays in place, so a timeout keeps it.
                    let session = slot.as_mut().ok_or("stream closed")?;
                    let received = session
                        .reader
                        .receive(&mut *session.socket, size, false)
                        .await;
                    if received.is_err() {
                        slot.take();
                    }
                    received?.unwrap_or_default()
                } else {
                    let mut session = slot.take().ok_or("stream closed")?;
                    let received = session
                        .reader
                        .receive(&mut *session.socket, size, utf8)
                        .await?;
                    *slot = Some(session);
                    received.ok_or(SMALL)?
                }
            }
        };
        let mut reply = Reply::body(data);
        reply.some = kind == Read::Raw || !(*reply.body.as_deref().unwrap()).as_ref().is_empty();
        Ok(reply)
    })
}

fn size(args: &Args<'_>, i: usize) -> Result<usize> {
    let limit = policy().receive_limit();
    if !args.has(i) {
        return Ok(limit);
    }
    usize::try_from(args.number(i)?)
        .ok()
        .filter(|n| (1..=limit).contains(n))
        .ok_or_else(|| format!("expected a read size of 1..{limit}").into())
}

/// `Tcp.read_exact` (ADR 0377). Bytes of an incomplete read are lost, so it
/// closes the connection unless every byte arrived.
fn exact(args: &Args<'_>) -> Result<Work> {
    let stream = args.resource::<Stream>(0)?;
    if matches!(&*stream, Stream::Body(_)) {
        return Err(FOREIGN.into());
    }
    let count = usize::try_from(args.number(1)?)
        .ok()
        .filter(|n| *n <= TCP_EXACT)
        .ok_or_else(|| format!("expected a byte count of 0..{TCP_EXACT}"))?;
    if count == 0 {
        // Nothing to wait for, whatever the state of the stream.
        return Ok(Work::Ready(Reply::body(vec![])));
    }
    let limit = policy().receive_limit();
    later(async move {
        let data = match &*stream {
            Stream::Body(_) => return Err(FOREIGN.into()),
            Stream::Plain { reader, .. } => {
                let mut reader = reader.try_lock().map_err(|_| "TCP reader busy")?;
                let mut socket = stream.read_half()?;
                let mut close = Close(Some(&stream));
                let data = reader.exact(&mut socket, count, limit).await?;
                close.0 = None;
                data
            }
            Stream::Tls(slot) => {
                let mut slot = slot.try_lock().map_err(|_| "TCP stream busy")?;
                let mut session = slot.take().ok_or("stream closed")?;
                let data = session
                    .reader
                    .exact(&mut *session.socket, count, limit)
                    .await?;
                *slot = Some(session);
                data
            }
        };
        Ok(Reply::body(data))
    })
}

/// `Io.read_until`, or `Io.read_line` without a delimiter.
fn scan(args: &Args<'_>) -> Result<Work> {
    let stream = args.resource::<Stream>(0)?;
    let limit = policy().receive_limit();
    let line = !args.has(1);
    let (delimiter, cap) = if line {
        (b'\n', limit + 2)
    } else {
        let delimiter = u8::try_from(args.number(1)?);
        (
            delimiter.map_err(|_| "expected a delimiter byte of 0..255")?,
            size(args, 2)?,
        )
    };
    if matches!(&*stream, Stream::Body(_)) {
        return duplex(stream, move |body| {
            Box::pin(async move {
                let data = finish(body.scan(delimiter, cap).await?, line, limit, cap);
                if data.is_err() {
                    body.abort();
                }
                Ok(data?.map_or_else(Reply::unit, Reply::body))
            })
        });
    }
    later(async move {
        // A failure of any kind closes the connection (ADR 0082).
        let data = match &*stream {
            Stream::Body(_) => return Err(FOREIGN.into()),
            Stream::Plain { reader, .. } => {
                let mut reader = reader.try_lock().map_err(|_| "TCP reader busy")?;
                let mut socket = stream.read_half()?;
                let mut close = Close(Some(&stream));
                let found = reader.scan(&mut socket, delimiter, cap, limit).await?;
                let data = finish(found, line, limit, cap)?;
                close.0 = None;
                data
            }
            Stream::Tls(slot) => {
                let mut slot = slot.try_lock().map_err(|_| "TCP stream busy")?;
                let mut session = slot.take().ok_or("stream closed")?;
                let scan = session
                    .reader
                    .scan(&mut *session.socket, delimiter, cap, limit);
                let data = finish(scan.await?, line, limit, cap)?;
                *slot = Some(session);
                data
            }
        };
        Ok(data.map_or_else(Reply::unit, Reply::body))
    })
}

fn finish(scan: Scan, line: bool, limit: usize, cap: usize) -> Result<Option<Vec<u8>>> {
    let mut data = match scan {
        Scan::End(data) if data.is_empty() => return Ok(None),
        Scan::Found(data) | Scan::End(data) => data,
        Scan::Full if line => return Err(format!("line exceeds {limit} bytes").into()),
        Scan::Full => return Err(format!("delimiter not found within {cap} bytes").into()),
    };
    if line {
        if data.last() == Some(&b'\n') {
            data.pop();
            if data.last() == Some(&b'\r') {
                data.pop();
            }
        }
        if data.len() > limit {
            return Err(format!("line exceeds {limit} bytes").into());
        }
        std::str::from_utf8(&data).map_err(|_| "invalid UTF-8 line")?;
    }
    Ok(Some(data))
}

entries! {
    shiki_host_v2_tcp_exchange => |args| {
        let target = policy().target("Tcp.exchange", args.text(0)?)?;
        if args.size(1)? > LIMIT {
            return Err("input exceeds 64 KiB".into());
        }
        let data = args.bytes(1)?.to_vec();
        later(async move {
            let mut stream = TcpStream::connect(target).await?;
            stream.write_all(&data).await?;
            stream.shutdown().await?;
            let text = read_text(stream, policy().receive_limit()).await?;
            Ok(Reply::body(text))
        })
    };
    shiki_host_v2_tcp_connect => |args| {
        let target = policy().target("Tcp.connect", args.text(0)?)?;
        later(async move {
            Ok(Reply::handle(Stream::plain(
                TcpStream::connect(target).await?,
                None,
            )))
        })
    };
    shiki_host_v2_tcp_read => |args| read(args.resource(0)?, size(args, 1)?, Read::Raw);
    shiki_host_v2_tcp_read_exact => exact;
    shiki_host_v2_tcp_recv => |args| read(args.resource(0)?, size(args, 1)?, Read::Bytes);
    shiki_host_v2_tcp_recv_text => |args| read(args.resource(0)?, size(args, 1)?, Read::Text);
    shiki_host_v2_tcp_send => send;
    shiki_host_v2_tcp_chunks => |args| {
        let stream = args.resource::<Stream>(0)?;
        let size = size(args, 1)?;
        stream.check()?;
        Ok(Work::Ready(Reply::handle(Chunks { stream, size })))
    };
    shiki_host_v2_tcp_next => |args| {
        let chunks = args.resource::<Chunks>(0)?;
        read(chunks.stream.clone(), chunks.size, Read::Bytes)
    };
    shiki_host_v2_tcp_close => |args| {
        let stream = args.resource::<Stream>(0)?;
        if matches!(&*stream, Stream::Body(_)) {
            return duplex(stream, |body| {
                Box::pin(async move { body.close().await.map(|()| Reply::unit()) })
            });
        }
        stream.close()?;
        Ok(Work::Ready(Reply::unit()))
    };
    shiki_host_v2_io_read => |args| {
        let size = usize::try_from(args.number(1)?).ok().filter(|&n| n >= 1);
        let size = size.ok_or("expected a positive read size")?;
        let size = size.min(policy().receive_limit());
        let stream = args.resource::<Stream>(0)?;
        if matches!(&*stream, Stream::Body(_)) {
            return duplex(stream, move |body| {
                Box::pin(async move {
                    let data = body.read(size).await?;
                    Ok(if data.is_empty() { Reply::unit() } else { Reply::body(data) })
                })
            });
        }
        read(stream, size, Read::Bytes)
    };
    shiki_host_v2_io_scan => scan;
    shiki_host_v2_io_flush => flush;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Fills each read and records how much it asked for.
    struct Source(Vec<usize>);

    impl AsyncRead for Source {
        fn poll_read(
            mut self: Pin<&mut Self>,
            _: &mut Context<'_>,
            buf: &mut ReadBuf<'_>,
        ) -> Poll<io::Result<()>> {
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

    /// Deterministic: the operation in progress never runs again.
    #[test]
    fn a_close_frees_the_slot_of_a_socket_in_use() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_io()
            .build()
            .unwrap();
        runtime.block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let socket = TcpStream::connect(listener.local_addr().unwrap());
            let slots = Arc::new(tokio::sync::Semaphore::new(1));
            let slot = slots.clone().try_acquire_owned().unwrap();
            let stream = Stream::plain(socket.await.unwrap(), Some(slot));
            let half = stream.half().unwrap();
            assert_eq!(slots.available_permits(), 0);
            stream.close().unwrap();
            assert_eq!(slots.available_permits(), 1);
            stream.close().unwrap();
            drop((half, stream));
            assert_eq!(slots.available_permits(), 1);
        });
    }

    /// Of two closes at once, one finds the stream closed already. It must not
    /// return before the other has freed the slot.
    #[test]
    fn every_close_returns_with_the_slot_free() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_io()
            .build()
            .unwrap();
        let _entered = runtime.enter();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let slots = Arc::new(tokio::sync::Semaphore::new(1));
        for _ in 0..1000 {
            let socket = std::net::TcpStream::connect(listener.local_addr().unwrap()).unwrap();
            let _peer = listener.accept().unwrap();
            socket.set_nonblocking(true).unwrap();
            let slot = slots.clone().try_acquire_owned().unwrap();
            let stream = Stream::plain(TcpStream::from_std(socket).unwrap(), Some(slot));
            let start = std::sync::Barrier::new(2);
            std::thread::scope(|scope| {
                // An operation that ends halfway, and `Tcp.close`.
                scope.spawn(|| {
                    let close = Close(Some(&stream));
                    start.wait();
                    drop(close);
                    assert_eq!(slots.available_permits(), 1);
                });
                start.wait();
                stream.close().unwrap();
                assert_eq!(slots.available_permits(), 1);
            });
        }
    }
}
