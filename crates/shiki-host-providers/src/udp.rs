//! `Udp` (ADR 0082). A grant names one exact bind address and the numeric
//! peers that socket may exchange datagrams with. Datagrams from any other
//! source are dropped before the program sees them.
use crate::{
    host::network::{DATAGRAM, canonical, policy},
    net::later,
    op::{Args, Reply, Result, Work, entries},
};
use std::{
    net::SocketAddr,
    sync::{Arc, Mutex, PoisonError},
};
use tokio::{net::UdpSocket, sync::Mutex as AsyncMutex};

struct Socket {
    socket: Mutex<Option<Arc<UdpSocket>>>,
    peers: Vec<SocketAddr>,
    sender: AsyncMutex<()>,
    receiver: AsyncMutex<()>,
}

impl Socket {
    fn socket(&self) -> Result<Arc<UdpSocket>> {
        let socket = self.socket.lock().unwrap_or_else(PoisonError::into_inner);
        Ok(socket.as_ref().ok_or("socket closed")?.clone())
    }
    fn allows(&self, address: SocketAddr) -> bool {
        self.peers.contains(&canonical(address))
    }
}

fn bind(args: &Args<'_>) -> Result<Work> {
    let address = args.text(0)?.parse()?;
    let peers = policy()
        .datagrams(address)
        .ok_or("permission denied: Udp.bind")?;
    let socket = std::net::UdpSocket::bind(address)?;
    socket.set_nonblocking(true)?;
    later(async move {
        Ok(Reply::handle(Socket {
            socket: Mutex::new(Some(Arc::new(UdpSocket::from_std(socket)?))),
            peers,
            sender: AsyncMutex::default(),
            receiver: AsyncMutex::default(),
        }))
    })
}

fn send(args: &Args<'_>) -> Result<Work> {
    let socket = args.resource::<Socket>(0)?;
    let address = args.text(1)?.parse()?;
    if !socket.allows(address) {
        return Err("permission denied: Udp.send_to".into());
    }
    if args.size(2)? > DATAGRAM {
        return Err(format!("datagram exceeds {DATAGRAM} bytes").into());
    }
    let data = args.bytes(2)?.to_vec();
    later(async move {
        let _sender = socket.sender.try_lock().map_err(|_| "UDP sender busy")?;
        socket.socket()?.send_to(&data, address).await?;
        Ok(Reply::unit())
    })
}

fn receive(args: &Args<'_>) -> Result<Work> {
    let socket = args.resource::<Socket>(0)?;
    let size = if args.has(1) {
        usize::try_from(args.number(1)?)
            .ok()
            .filter(|n| (1..=DATAGRAM).contains(n))
            .ok_or_else(|| format!("expected a datagram size of 1..{DATAGRAM}"))?
    } else {
        DATAGRAM
    };
    later(async move {
        let _receiver = socket
            .receiver
            .try_lock()
            .map_err(|_| "UDP receiver busy")?;
        let udp = socket.socket()?;
        // One spare byte shows that the OS truncated a datagram.
        let mut buffer = vec![0; size + 1];
        loop {
            let (n, from) = udp.recv_from(&mut buffer).await?;
            if !socket.allows(from) {
                continue;
            }
            if n > size {
                return Err(format!("datagram exceeds {size} bytes").into());
            }
            buffer.truncate(n);
            let mut reply = Reply::body(buffer);
            reply.push(canonical(from).to_string().as_bytes());
            return Ok(reply);
        }
    })
}

entries! {
    shiki_host_v2_udp_bind => bind;
    shiki_host_v2_udp_send => send;
    shiki_host_v2_udp_receive => receive;
    shiki_host_v2_udp_address => |args| {
        let address = args.resource::<Socket>(0)?.socket()?.local_addr()?;
        Ok(Work::Ready(Reply::text(&canonical(address).to_string())))
    };
    shiki_host_v2_udp_close => |args| {
        let socket = args.resource::<Socket>(0)?;
        // A receiver in progress keeps its own reference until it ends.
        let taken = socket.socket.lock().unwrap_or_else(PoisonError::into_inner).take();
        drop(taken);
        Ok(Work::Ready(Reply::unit()))
    };
}
