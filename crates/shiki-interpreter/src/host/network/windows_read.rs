//! Winsock shutdown on one alias does not reliably wake a pending read on
//! another. Dropping Open also drops its sender and wakes the sole reader.
use std::{
    io,
    pin::Pin,
    task::{Context, Poll},
};
use tokio::{
    io::{AsyncRead, ReadBuf},
    sync::oneshot,
};

pub struct WindowsRead<S> {
    socket: S,
    closed: oneshot::Receiver<()>,
}

impl<S> WindowsRead<S> {
    pub fn new(socket: S, wake: &mut Option<oneshot::Sender<()>>) -> Self {
        let (sender, closed) = oneshot::channel();
        *wake = Some(sender);
        Self { socket, closed }
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for WindowsRead<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if Pin::new(&mut self.closed).poll(cx).is_ready() {
            return Poll::Ready(Ok(())); // EOF, including the partial count in read_exact
        }
        Pin::new(&mut self.socket).poll_read(cx, buf)
    }
}
