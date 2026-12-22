//! Keep QUIC traffic on the granted socket pair. Account for all received
//! UDP payloads, including TLS, control frames, and retransmissions, before
//! the HTTP parser can buffer them.
use quinn::{
    AsyncTimer, AsyncUdpSocket, Endpoint, Runtime, TokioRuntime, UdpPoller,
    udp::{RecvMeta, Transmit},
};
use std::{
    io::{self, IoSliceMut},
    net::{SocketAddr, UdpSocket},
    pin::Pin,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicUsize, Ordering},
    },
    task::{Context, Poll, ready},
    time::Instant,
};
use tokio::task::AbortHandle;

/// quinn names the destination of every datagram. macOS and the BSDs refuse
/// that on a connected socket (EISCONN), and quinn only logs the error. There
/// `Peer` alone ignores what others send; elsewhere the kernel does it too.
const CONNECTS: bool = !cfg!(any(
    target_vendor = "apple",
    target_os = "freebsd",
    target_os = "netbsd",
    target_os = "openbsd",
    target_os = "dragonfly"
));

#[derive(Debug)]
struct Peer {
    address: SocketAddr,
    socket: Arc<dyn AsyncUdpSocket>,
    remaining: AtomicUsize,
}

/// The drivers of one endpoint. They end with it, also when the request was
/// cancelled and the reactor goes on.
#[derive(Debug, Default)]
pub(super) struct Drivers(Mutex<Vec<AbortHandle>>);

impl Runtime for Drivers {
    fn new_timer(&self, at: Instant) -> Pin<Box<dyn AsyncTimer>> {
        TokioRuntime.new_timer(at)
    }
    fn spawn(&self, driver: Pin<Box<dyn Future<Output = ()> + Send>>) {
        let handle = tokio::spawn(driver).abort_handle();
        let mut drivers = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        drivers.push(handle);
    }
    fn wrap_udp_socket(&self, socket: UdpSocket) -> io::Result<Arc<dyn AsyncUdpSocket>> {
        TokioRuntime.wrap_udp_socket(socket)
    }
}

pub(super) struct Client {
    pub endpoint: Endpoint,
    drivers: Arc<Drivers>,
}

impl Drop for Client {
    fn drop(&mut self) {
        let drivers = &self.drivers.0;
        for driver in drivers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
        {
            driver.abort();
        }
    }
}

pub(super) fn client(address: SocketAddr) -> io::Result<Client> {
    let bind = if address.is_ipv4() {
        "0.0.0.0:0"
    } else {
        "[::]:0"
    };
    let socket = UdpSocket::bind(bind)?;
    if CONNECTS {
        socket.connect(address)?;
    }
    socket.set_nonblocking(true)?;
    let peer = Peer {
        address,
        socket: TokioRuntime.wrap_udp_socket(socket)?,
        remaining: AtomicUsize::new(2 * 1024 * 1024),
    };
    let drivers = Arc::<Drivers>::default();
    let endpoint = Endpoint::new_with_abstract_socket(
        Default::default(),
        None,
        Arc::new(peer),
        drivers.clone(),
    )?;
    Ok(Client { endpoint, drivers })
}

impl AsyncUdpSocket for Peer {
    fn create_io_poller(self: Arc<Self>) -> Pin<Box<dyn UdpPoller>> {
        self.socket.clone().create_io_poller()
    }

    fn try_send(&self, transmit: &Transmit<'_>) -> io::Result<()> {
        // A connected UDP socket alone need not forbid sendto(other_peer).
        if transmit.destination != self.address {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        self.socket.try_send(transmit)
    }

    fn poll_recv(
        &self,
        cx: &mut Context<'_>,
        bufs: &mut [IoSliceMut<'_>],
        meta: &mut [RecvMeta],
    ) -> Poll<io::Result<usize>> {
        let n = ready!(self.socket.poll_recv(cx, bufs, meta))?;
        for m in &mut meta[..n] {
            // quinn skips an empty datagram.
            if (m.addr.ip(), m.addr.port()) != (self.address.ip(), self.address.port()) {
                m.len = 0;
            }
        }
        let bytes = meta[..n].iter().map(|m| m.len).sum();
        self.remaining
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |left| {
                left.checked_sub(bytes)
            })
            .map_err(|_| io::Error::other("HTTP/3 receive limit exceeded"))?;
        Poll::Ready(Ok(n))
    }

    fn local_addr(&self) -> io::Result<SocketAddr> {
        self.socket.local_addr()
    }

    fn max_receive_segments(&self) -> usize {
        self.socket.max_receive_segments()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn rejects_destination_changes_and_charges_cumulative_received_bytes() {
        let server = UdpSocket::bind("127.0.0.1:0").unwrap();
        let client = UdpSocket::bind("127.0.0.1:0").unwrap();
        let address = server.local_addr().unwrap();
        let local = client.local_addr().unwrap();
        client.set_nonblocking(true).unwrap();
        let peer = Peer {
            address,
            socket: TokioRuntime.wrap_udp_socket(client).unwrap(),
            remaining: AtomicUsize::new(3),
        };
        let wrong_peer = Transmit {
            destination: local,
            ecn: None,
            contents: &[1],
            segment_size: None,
            src_ip: None,
        };
        assert_eq!(
            peer.try_send(&wrong_peer).unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
        // What another socket sends is neither read nor charged.
        let other = UdpSocket::bind("127.0.0.1:0").unwrap();
        for (from, n, charged, accepted) in [
            (&other, 4, 0, true),
            (&server, 2, 2, true),
            (&server, 1, 1, true),
            (&other, 1, 0, true),
            (&server, 1, 1, false),
        ] {
            from.send_to(&[0; 4][..n], local).unwrap();
            let mut buffer = [0; 32];
            let mut meta = [RecvMeta::default()];
            let read = std::future::poll_fn(|cx| {
                peer.poll_recv(cx, &mut [IoSliceMut::new(&mut buffer)], &mut meta)
            });
            let result = tokio::time::timeout(std::time::Duration::from_secs(1), read)
                .await
                .unwrap();
            assert_eq!(result.is_ok(), accepted);
            assert_eq!(meta[0].len, charged);
        }
        assert_eq!(peer.remaining.load(Ordering::Relaxed), 0);
    }
}
