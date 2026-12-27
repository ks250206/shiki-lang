//! Winsock shutdown on one alias does not reliably wake I/O on another.
//! Each direction has one lock holder, so it needs just one wake slot.
use std::{
    io,
    pin::Pin,
    task::{Context, Poll},
};
use tokio::{
    io::{AsyncRead, AsyncWrite, AsyncWriteExt, ReadBuf},
    sync::oneshot,
};

#[derive(Default)]
pub struct Wake {
    reader: Option<oneshot::Sender<()>>,
    writer: Option<oneshot::Sender<()>>,
}

pub enum Direction {
    Read,
    Write,
}

pub struct WindowsIo<S> {
    socket: S,
    closed: oneshot::Receiver<()>,
    eof: bool,
}

impl<S> WindowsIo<S> {
    pub fn new(socket: S, wake: &mut Wake, direction: Direction) -> Self {
        let (sender, closed) = oneshot::channel();
        match direction {
            Direction::Read => wake.reader = Some(sender),
            Direction::Write => wake.writer = Some(sender),
        }
        Self {
            socket,
            closed,
            eof: false,
        }
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for WindowsIo<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if self.eof || Pin::new(&mut self.closed).poll(cx).is_ready() {
            self.eof = true;
            return Poll::Ready(Ok(())); // EOF, including the partial count in read_exact
        }
        Pin::new(&mut self.socket).poll_read(cx, buf)
    }
}

impl<S: AsyncWrite + Unpin> WindowsIo<S> {
    // Consume the write half so the completed receiver cannot be polled again.
    pub async fn write_all(mut self, data: &[u8]) -> io::Result<()> {
        tokio::select! {
            biased;
            _ = self.closed => Err(io::Error::new(io::ErrorKind::BrokenPipe, "stream closed")),
            result = self.socket.write_all(data) => result,
        }
    }
}
