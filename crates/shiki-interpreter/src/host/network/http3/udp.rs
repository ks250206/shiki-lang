//! Keep QUIC traffic on the granted socket pair. Account for all received
//! UDP payloads, including TLS, control frames, and retransmissions, before
//! the HTTP parser can buffer them.
use quinn::{
    AsyncUdpSocket, Endpoint, Runtime, TokioRuntime, UdpPoller,
    udp::{RecvMeta, Transmit},
};
use std::{
    io::{self, IoSliceMut},
    net::{SocketAddr, UdpSocket},
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    task::{Context, Poll, ready},
};

#[derive(Debug)]
struct Peer {
    address: SocketAddr,
    socket: Arc<dyn AsyncUdpSocket>,
    remaining: AtomicUsize,
}

pub(super) fn client(address: SocketAddr) -> io::Result<Endpoint> {
    let bind = if address.is_ipv4() {
        "0.0.0.0:0"
    } else {
        "[::]:0"
    };
    let socket = UdpSocket::bind(bind)?;
    socket.connect(address)?;
    socket.set_nonblocking(true)?;
    let peer = Peer {
        address,
        socket: TokioRuntime.wrap_udp_socket(socket)?,
        remaining: AtomicUsize::new(2 * 1024 * 1024),
    };
    Endpoint::new_with_abstract_socket(
        Default::default(),
        None,
        Arc::new(peer),
        Arc::new(TokioRuntime),
    )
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
        client.connect(address).unwrap();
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
        for (n, accepted) in [(2, true), (1, true), (1, false)] {
            server.send_to(&[0, 1][..n], local).unwrap();
            let mut buffer = [0; 32];
            let mut meta = [RecvMeta::default()];
            let read = std::future::poll_fn(|cx| {
                peer.poll_recv(cx, &mut [IoSliceMut::new(&mut buffer)], &mut meta)
            });
            let result = tokio::time::timeout(std::time::Duration::from_secs(1), read)
                .await
                .unwrap();
            assert_eq!(result.is_ok(), accepted);
            assert_eq!(meta[0].len, n);
        }
        assert_eq!(peer.remaining.load(Ordering::Relaxed), 0);
    }
}
