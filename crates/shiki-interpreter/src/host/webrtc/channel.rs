//! One bounded DataChannel between two local UDP endpoints. The native host
//! provider compiles this file too (ADR 0349).
use crate::host::{LIMIT, Result};
use std::{net::SocketAddr, time::Instant};
use str0m::{
    Candidate, Event, Input, Output, Rtc,
    channel::ChannelId,
    net::{Protocol, Receive, Transmit},
};
use tokio::net::UdpSocket;

pub(super) const LABEL: &str = "shiki";
const MESSAGE: usize = 16 * 1024;
const COUNT: usize = 32;

/// Charge one message to the budget of its batch. The whole batch is checked
/// before either socket is bound.
pub(in crate::host) fn fits(len: usize, total: &mut usize) -> Result<()> {
    // This SCTP backend does not deliver zero-length writes.
    if len == 0 {
        return Err("WebRTC messages must not be empty".into());
    }
    if len > MESSAGE || *total + len > LIMIT {
        return Err("WebRTC exceeds 16 KiB per message or 64 KiB total".into());
    }
    *total += len;
    Ok(())
}

pub(in crate::host) fn counted(messages: usize) -> Result<()> {
    if !(1..=COUNT).contains(&messages) {
        return Err("WebRTC expects 1..32 messages".into());
    }
    Ok(())
}

pub(in crate::host) async fn exchange(
    [left, right]: [SocketAddr; 2],
    frames: &[Vec<u8>],
    binary: bool,
) -> Result<Vec<Vec<u8>>> {
    // Both sockets must belong to this operation before any packet can
    // be sent. Connected UDP also rejects traffic from any other origin.
    let a = UdpSocket::bind(left).await?;
    let b = UdpSocket::bind(right).await?;
    a.connect(right).await?;
    b.connect(left).await?;
    let mut client = Peer::new(a)?;
    let mut echo = Peer::new(b)?;

    // Only these two peers exchange SDP. The caller cannot supply an
    // alternate candidate or disable DTLS fingerprint verification.
    let mut change = client.rtc.sdp_api();
    change.add_channel(LABEL.into());
    let (offer, pending) = change.apply().ok_or("missing WebRTC offer")?;
    let answer = echo.rtc.sdp_api().accept_offer(offer)?;
    client.rtc.sdp_api().accept_answer(pending, answer)?;

    // Neither peer outlives this host future. Task cancellation drops
    // both drivers and sockets even during the handshake or shutdown.
    let replies = tokio::select! {
        result = client.drive(frames, binary, false) => result?,
        result = echo.drive(frames, binary, true) => result?,
    };
    client.close().await?;
    echo.close().await?;
    Ok(replies)
}

pub(super) struct Peer {
    pub(super) rtc: Box<Rtc>,
    pub(super) socket: UdpSocket,
}
impl Peer {
    pub(super) fn new(socket: UdpSocket) -> Result<Self> {
        let mut rtc = Box::new(
            Rtc::builder()
                .set_snap_enabled(false)
                .set_sctp_max_message_size(MESSAGE as u32)
                .set_sctp_max_buffered_amount(2 * LIMIT)
                .build(Instant::now()),
        );
        rtc.add_local_candidate(Candidate::host(socket.local_addr()?, "udp")?)
            .ok_or("invalid WebRTC candidate")?;
        Ok(Self { rtc, socket })
    }

    async fn send(&self, datagram: Transmit) -> Result<()> {
        if datagram.proto != Protocol::Udp
            || datagram.source != self.socket.local_addr()?
            || datagram.destination != self.socket.peer_addr()?
        {
            return Err("unexpected WebRTC route".into());
        }
        if self.socket.send(&datagram.contents).await? != datagram.contents.len() {
            return Err("incomplete WebRTC datagram".into());
        }
        Ok(())
    }

    fn write(&mut self, channel: ChannelId, binary: bool, bytes: &[u8]) -> Result<()> {
        let mut channel = self.rtc.channel(channel).ok_or("WebRTC channel closed")?;
        if !channel.write(binary, bytes)? {
            return Err("WebRTC send buffer full".into());
        }
        Ok(())
    }

    pub(super) async fn drive(
        &mut self,
        frames: &[Vec<u8>],
        binary: bool,
        echo: bool,
    ) -> Result<Vec<Vec<u8>>> {
        let mut channel = None;
        let mut received = Vec::new();
        let mut packet = [0u8; 2048];
        for _ in 0..8192 {
            match self.rtc.poll_output()? {
                Output::Transmit(tx) => self.send(tx).await?,
                Output::Timeout(at) => {
                    let input = tokio::select! {
                        result = self.socket.recv(&mut packet) => {
                            let n = result?;
                            Input::Receive(Instant::now(), Receive {
                                proto: Protocol::Udp,
                                source: self.socket.peer_addr()?,
                                destination: self.socket.local_addr()?,
                                contents: packet[..n].try_into()?,
                            })
                        }
                        () = tokio::time::sleep_until(at.into()) => Input::Timeout(Instant::now()),
                    };
                    self.rtc.handle_input(input)?;
                }
                Output::Event(Event::ChannelOpen(id, label)) => {
                    if label != LABEL || channel.replace(id).is_some() {
                        return Err("unexpected WebRTC channel".into());
                    }
                    if !echo {
                        for bytes in frames {
                            self.write(id, binary, bytes)?;
                        }
                    }
                }
                Output::Event(Event::ChannelData(message)) => {
                    if Some(message.id) != channel
                        || message.binary != binary
                        || frames.get(received.len()) != Some(&message.data)
                    {
                        return Err("invalid WebRTC message or ordering".into());
                    }
                    if echo {
                        self.write(message.id, binary, &message.data)?;
                    }
                    received.push(message.data);
                    if !echo && received.len() == frames.len() {
                        return Ok(received);
                    }
                }
                Output::Event(Event::ChannelClose(_) | Event::Closed) => {
                    return Err("WebRTC channel closed before completion".into());
                }
                Output::Event(_) => {}
            }
        }
        Err("WebRTC event budget exceeded".into())
    }

    pub(super) async fn close(&mut self) -> Result<()> {
        self.rtc.close()?;
        for _ in 0..64 {
            match self.rtc.poll_output()? {
                Output::Timeout(_) => return Ok(()),
                Output::Transmit(tx) => self.send(tx).await?,
                Output::Event(_) => {}
            }
        }
        Err("WebRTC shutdown budget exceeded".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn dropping_an_active_handshake_releases_both_ports() {
        let left = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let right = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let (a, b) = (left.local_addr().unwrap(), right.local_addr().unwrap());
        drop((left, right));
        let data = [b"hello".to_vec()];
        {
            let mut operation = std::pin::pin!(exchange([a, b], &data, false));
            assert!(futures_util::poll!(&mut operation).is_pending());
            assert!(UdpSocket::bind(a).await.is_err());
            assert!(UdpSocket::bind(b).await.is_err());
        }
        let _a = UdpSocket::bind(a).await.unwrap();
        let _b = UdpSocket::bind(b).await.unwrap();
    }
}
