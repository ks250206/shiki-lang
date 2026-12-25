//! `Tcp.listen`, `Tcp.accept` and `Tcp.local_address` (ADR 0377).
use crate::{
    host::network::{Peers, TCP_LISTENERS, canonical, policy},
    net::later,
    op::{Args, Reply, Result, Work, entries},
    tcp::Stream,
};
use std::{
    future::poll_fn,
    io::ErrorKind,
    net::SocketAddr,
    sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError},
    task::Poll,
};
use tokio::{
    net::{TcpListener, TcpStream},
    sync::{Mutex as AsyncMutex, OwnedSemaphorePermit, Semaphore, watch},
};

const CLOSED: &str = "listener closed";

struct Listener {
    /// Only `close` takes it. An accept looks at it anew each time it runs,
    /// so the address is free again as soon as `close` returns.
    socket: Mutex<Option<(TcpListener, OwnedSemaphorePermit)>>,
    /// Ends the accepts in progress when the listener closes.
    closed: watch::Sender<bool>,
    /// The socket remembers one waiting task, so they take turns.
    turn: AsyncMutex<()>,
    peers: Peers,
    streams: Arc<Semaphore>,
}

impl Listener {
    fn lock(&self) -> MutexGuard<'_, Option<(TcpListener, OwnedSemaphorePermit)>> {
        self.socket.lock().unwrap_or_else(PoisonError::into_inner)
    }

    async fn accept(&self) -> Result<TcpStream> {
        let _turn = self.turn.lock().await;
        loop {
            let next = poll_fn(|cx| match &*self.lock() {
                Some((listener, _)) => listener.poll_accept(cx).map(Some),
                None => Poll::Ready(None),
            });
            match next.await.ok_or(CLOSED)? {
                Ok((stream, peer)) if self.peers.allows(peer.ip()) => return Ok(stream),
                // The client is not allowed, or gave up while it was queued.
                Ok(_) => {}
                Err(e) if e.kind() == ErrorKind::ConnectionAborted => {}
                Err(e) => return Err(e.into()),
            }
        }
    }
}

fn listen(args: &Args<'_>) -> Result<Work> {
    static SLOTS: OnceLock<Arc<Semaphore>> = OnceLock::new();
    let address = args.text(0)?.parse::<SocketAddr>()?;
    let (peers, streams) = policy()
        .tcp_listener(address)
        .ok_or("permission denied: Tcp.listen")?;
    let slot = SLOTS
        .get_or_init(|| Arc::new(Semaphore::new(TCP_LISTENERS)))
        .clone()
        .try_acquire_owned()
        .map_err(|_| "TCP listener limit exceeded")?;
    let socket = std::net::TcpListener::bind(address)?;
    socket.set_nonblocking(true)?;
    later(async move {
        Ok(Reply::handle(Listener {
            socket: Mutex::new(Some((TcpListener::from_std(socket)?, slot))),
            closed: watch::Sender::new(false),
            turn: AsyncMutex::default(),
            peers,
            streams: Arc::new(Semaphore::new(streams)),
        }))
    })
}

fn accept(args: &Args<'_>) -> Result<Work> {
    let listener = args.resource::<Listener>(0)?;
    if listener.lock().is_none() {
        return Err(CLOSED.into());
    }
    let slot = listener.streams.clone().try_acquire_owned();
    let slot = slot.map_err(|_| "TCP connection limit exceeded")?;
    later(async move {
        let mut closed = listener.closed.subscribe();
        let stream = tokio::select! {
            biased;
            _ = closed.wait_for(|closed| *closed) => return Err(CLOSED.into()),
            accepted = listener.accept() => accepted?,
        };
        Ok(Reply::handle(Stream::plain(stream, Some(slot))))
    })
}

entries! {
    shiki_host_v2_tcp_listen => listen;
    shiki_host_v2_tcp_accept => accept;
    shiki_host_v2_tcp_address => |args| {
        let listener = args.resource::<Listener>(0)?;
        let address = listener.lock().as_ref().ok_or(CLOSED)?.0.local_addr()?;
        Ok(Work::Ready(Reply::text(&canonical(address).to_string())))
    };
    shiki_host_v2_tcp_unlisten => |args| {
        let listener = args.resource::<Listener>(0)?;
        // Dropped under the lock: another close that finds the listener closed
        // may return at once, and the address and the place are free then.
        *listener.lock() = None;
        listener.closed.send_replace(true);
        Ok(Work::Ready(Reply::unit()))
    };
}
