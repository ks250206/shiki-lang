//! Policy-scoped UDP sockets (ADR 0082). A grant names one exact bind
//! address and the numeric peers that socket may exchange datagrams with.
//! Datagrams from any other source are dropped before the program sees them.
use super::datagram::{DATAGRAM, canonical};
use crate::host::{Control, Policy, Result, Value, io, string, sync::handle, text, web};
use std::{
    net::SocketAddr,
    sync::{Arc, Mutex},
};
use tokio::{net::UdpSocket, sync::Mutex as AsyncMutex};

struct Socket {
    socket: Mutex<Option<std::net::UdpSocket>>,
    peers: Vec<SocketAddr>,
    sender: AsyncMutex<()>,
    receiver: AsyncMutex<()>,
}

impl Socket {
    fn socket(&self) -> Result<UdpSocket> {
        let socket = self.socket.lock().unwrap();
        Ok(UdpSocket::from_std(
            socket.as_ref().ok_or("socket closed")?.try_clone()?,
        )?)
    }

    fn allows(&self, addr: SocketAddr) -> bool {
        self.peers.contains(&canonical(addr))
    }
}

impl Policy {
    pub(in crate::host) async fn udp_op(
        &self,
        ctrl: &Control,
        op: &str,
        args: &[Value],
    ) -> Result<Value> {
        if op == "Udp.bind" {
            let addr = text(&args[0]).parse::<SocketAddr>()?;
            let grant = self
                .udp
                .0
                .iter()
                .find(|g| canonical(g.bind) == canonical(addr))
                .ok_or("permission denied: Udp.bind")?;
            let socket = std::net::UdpSocket::bind(addr)?;
            socket.set_nonblocking(true)?;
            return Ok(Value::Handle(
                "UdpSocket",
                Arc::new(Socket {
                    socket: Mutex::new(Some(socket)),
                    peers: grant.peers.iter().copied().map(canonical).collect(),
                    sender: AsyncMutex::default(),
                    receiver: AsyncMutex::default(),
                }),
            ));
        }
        let socket = handle::<Socket>(&args[0]);
        match op {
            "Udp.close" => {
                socket.socket.lock().unwrap().take();
                Ok(io::unit())
            }
            "Udp.local_address" => {
                let bound = socket.socket.lock().unwrap();
                let addr = bound.as_ref().ok_or("socket closed")?.local_addr()?;
                Ok(string(canonical(addr).to_string()))
            }
            "Udp.send_to" => {
                let addr = text(&args[1]).parse::<SocketAddr>()?;
                if !socket.allows(addr) {
                    return Err("permission denied: Udp.send_to".into());
                }
                let data = io::data(&args[2])?;
                if data.len() > DATAGRAM {
                    return Err(format!("datagram exceeds {DATAGRAM} bytes").into());
                }
                let _sender = socket.sender.try_lock().map_err(|_| "UDP sender busy")?;
                let udp = socket.socket()?;
                tokio::select! {
                    biased;
                    _ = ctrl.interrupt() => Err("timeout or cancellation".into()),
                    result = udp.send_to(&data, addr) => {
                        result?;
                        Ok(io::unit())
                    }
                }
            }
            "Udp.recv_from" => {
                let size = match args.get(1) {
                    Some(n) => usize::try_from(n.integer())
                        .ok()
                        .filter(|n| (1..=DATAGRAM).contains(n))
                        .ok_or_else(|| format!("expected a datagram size of 1..{DATAGRAM}"))?,
                    None => DATAGRAM,
                };
                let _receiver = socket
                    .receiver
                    .try_lock()
                    .map_err(|_| "UDP receiver busy")?;
                let udp = socket.socket()?;
                // One spare byte shows that the OS truncated a datagram.
                let mut buffer = vec![0; size + 1];
                loop {
                    let (n, from) = tokio::select! {
                        biased;
                        _ = ctrl.interrupt() => return Err("timeout or cancellation".into()),
                        result = udp.recv_from(&mut buffer) => result?,
                    };
                    if !socket.allows(from) {
                        continue;
                    }
                    if n > size {
                        return Err(format!("datagram exceeds {size} bytes").into());
                    }
                    let data = crate::standard::array_slice(&buffer[..n])?;
                    return web::tuple(vec![string(canonical(from).to_string()), data]);
                }
            }
            _ => unreachable!("checked UDP operation"),
        }
    }
}
