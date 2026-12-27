//! `Tcp.listen`, `Tcp.accept` and `Tcp.local_address` (ADR 0377). Like a
//! plain stream, a listener keeps a nonblocking OS socket and lends each
//! waiting task a clone for its own reactor.
use super::{
    datagram::canonical,
    peers::{Peers, TCP_LISTENERS},
    tcp,
};
use crate::host::{Control, Error, Policy, Result, Value, io, string, sync::handle, text};
use std::{
    net::SocketAddr,
    sync::{Arc, Mutex},
};
use tokio::{
    net::{TcpListener, TcpStream},
    sync::{Mutex as AsyncMutex, OwnedSemaphorePermit, Semaphore, watch},
};

struct Listener {
    socket: Mutex<Option<(std::net::TcpListener, OwnedSemaphorePermit)>>,
    /// Ends the accepts in progress when the listener closes.
    closed: watch::Sender<bool>,
    /// The waiting tasks take turns. `close` returns after the last one has
    /// given its clone of the socket back.
    turn: AsyncMutex<()>,
    peers: Peers,
    streams: Arc<Semaphore>,
}

const CLOSED: &str = "listener closed";

impl Listener {
    fn socket(&self) -> Result<std::net::TcpListener> {
        let socket = self.socket.lock().unwrap();
        Ok(socket.as_ref().ok_or(CLOSED)?.0.try_clone()?)
    }

    async fn accept(&self) -> Result<TcpStream> {
        let _turn = self.turn.lock().await;
        let socket = self.socket()?;
        // A cloned Winsock handle must stay nonblocking even after a
        // rejected peer, so the next accept can still be cancelled.
        #[cfg(windows)]
        socket.set_nonblocking(true)?;
        let listener = TcpListener::from_std(socket)?;
        loop {
            match listener.accept().await {
                Ok((stream, peer)) if self.peers.allows(peer.ip()) => return Ok(stream),
                // The client is not allowed, or gave up while it was queued.
                Ok(_) => {}
                Err(e) if e.kind() == std::io::ErrorKind::ConnectionAborted => {}
                Err(e) => return Err(e.into()),
            }
        }
    }
}

impl Policy {
    pub(super) async fn tcp_listener_op(
        &self,
        ctrl: &Control,
        op: &str,
        args: &[Value],
    ) -> Result<Value> {
        if op == "Tcp.listen" {
            let address = text(&args[0]).parse::<SocketAddr>()?;
            let (peers, streams) = self
                .tcp_listen
                .grant(address)
                .ok_or("permission denied: Tcp.listen")?;
            let slot = self
                .tcp_listeners
                .get_or_init(|| Arc::new(Semaphore::new(TCP_LISTENERS)))
                .clone()
                .try_acquire_owned()
                .map_err(|_| "TCP listener limit exceeded")?;
            let socket = std::net::TcpListener::bind(address)?;
            socket.set_nonblocking(true)?;
            return Ok(Value::Handle(
                "TcpListener",
                Arc::new(Listener {
                    socket: Mutex::new(Some((socket, slot))),
                    closed: watch::Sender::new(false),
                    turn: AsyncMutex::default(),
                    peers,
                    streams: Arc::new(Semaphore::new(streams)),
                }),
            ));
        }
        let listener = handle::<Listener>(&args[0]);
        let interrupted = || -> Error { "timeout or cancellation".into() };
        match op {
            "Tcp.local_address" => {
                let address = listener.socket()?.local_addr()?;
                Ok(string(canonical(address).to_string()))
            }
            "Tcp.accept" => {
                listener.socket()?;
                let slot = listener.streams.clone().try_acquire_owned();
                let slot = slot.map_err(|_| "TCP connection limit exceeded")?;
                let mut closed = listener.closed.subscribe();
                let stream = tokio::select! {
                    biased;
                    _ = ctrl.interrupt() => return Err(interrupted()),
                    _ = closed.wait_for(|closed| *closed) => return Err(CLOSED.into()),
                    accepted = listener.accept() => accepted?,
                };
                tcp::accepted(stream, slot)
            }
            "Tcp.close" => {
                drop(listener.socket.lock().unwrap().take());
                listener.closed.send_replace(true);
                tokio::select! {
                    biased;
                    _ = ctrl.interrupt() => {}
                    _ = listener.turn.lock() => {}
                }
                Ok(io::unit())
            }
            _ => unreachable!("checked TCP listener operation"),
        }
    }
}
