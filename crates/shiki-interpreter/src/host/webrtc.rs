//! One bounded WebRTC DataChannel between two explicitly granted local UDP
//! endpoints. No host discovery, external signaling, media, STUN or TURN service.
use super::{Policy, Result, Value, text};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

impl Policy {
    pub(super) async fn webrtc_loopback(&self, op: &str, args: &[Value]) -> Result<Value> {
        let left = text(&args[0]).parse::<SocketAddr>()?;
        let right = text(&args[1]).parse::<SocketAddr>()?;
        let valid = |a: SocketAddr| {
            a.port() != 0
                && (a.ip() == IpAddr::V4(Ipv4Addr::LOCALHOST)
                    || a.ip() == IpAddr::V6(Ipv6Addr::LOCALHOST))
        };
        if !valid(left)
            || !valid(right)
            || left.is_ipv4() != right.is_ipv4()
            || left.port() == right.port()
            || !self.webrtc.contains(&[left, right])
        {
            return Err(format!("permission denied: {op}").into());
        }
        #[cfg(feature = "webrtc")]
        return data::exchange(left, right, &args[2], op == "WebRtc.loopback_bytes").await;
        #[cfg(not(feature = "webrtc"))]
        Err("WebRTC requires a CLI built with --features webrtc".into())
    }
}

#[cfg(feature = "webrtc")]
mod data {
    use super::super::{LIMIT, Result, Span, Value, array, array_buffer, array_len, string, text};
    use std::{net::SocketAddr, time::Instant};
    use str0m::{
        Candidate, Event, Input, Output, Rtc,
        channel::ChannelId,
        net::{Protocol, Receive, Transmit},
    };
    use tokio::net::UdpSocket;

    const LABEL: &str = "shiki";
    const MESSAGE: usize = 16 * 1024;
    const COUNT: usize = 32;

    // Validate the entire batch before binding either socket.
    fn encode(batch: &Value, binary: bool) -> Result<Vec<Vec<u8>>> {
        let frames = array(batch);
        if !(1..=COUNT).contains(&frames.len()) {
            return Err("WebRTC expects 1..32 messages".into());
        }
        let mut total = 0;
        frames
            .iter()
            .map(|v| {
                let len = if binary { array_len(v) } else { text(v).len() };
                // This SCTP backend does not deliver zero-length writes.
                if len == 0 {
                    return Err("WebRTC messages must not be empty".into());
                }
                if len > MESSAGE || total + len > LIMIT {
                    return Err("WebRTC exceeds 16 KiB per message or 64 KiB total".into());
                }
                total += len;
                if binary {
                    match array_buffer(v) {
                        crate::array::Buffer::Packed(p) if p.kind == crate::array::Kind::Int => p
                            .data
                            .iter()
                            .map(|&w| {
                                u8::try_from(w as i64)
                                    .map_err(|_| "WebRTC expects bytes in 0..255".into())
                            })
                            .collect(),
                        buf => buf
                            .iter()
                            .map(|n| {
                                u8::try_from(n.integer())
                                    .map_err(|_| "WebRTC expects bytes in 0..255".into())
                            })
                            .collect(),
                    }
                } else {
                    Ok(text(v).as_bytes().to_vec())
                }
            })
            .collect()
    }

    fn decode(frames: Vec<Vec<u8>>, binary: bool) -> Result<Value> {
        let result = frames
            .into_iter()
            .map(|frame| -> Result<Value> {
                if binary {
                    Ok(Value::packed_bytes(&frame))
                } else {
                    Ok(string(String::from_utf8(frame)?))
                }
            })
            .collect::<Result<Vec<_>>>()?;
        Value::array(result, Span::default()).map_err(|d| d.message.into())
    }

    pub(super) async fn exchange(
        left: SocketAddr,
        right: SocketAddr,
        batch: &Value,
        binary: bool,
    ) -> Result<Value> {
        let frames = encode(batch, binary)?;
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
            result = client.drive(&frames, binary, false) => result?,
            result = echo.drive(&frames, binary, true) => result?,
        };
        client.close().await?;
        echo.close().await?;
        decode(replies, binary)
    }

    struct Peer {
        rtc: Box<Rtc>,
        socket: UdpSocket,
    }
    impl Peer {
        fn new(socket: UdpSocket) -> Result<Self> {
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

        async fn drive(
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

        async fn close(&mut self) -> Result<()> {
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
        use std::{process::Stdio, time::Duration};
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

        #[tokio::test]
        async fn dropping_an_active_handshake_releases_both_ports() {
            let left = UdpSocket::bind("127.0.0.1:0").await.unwrap();
            let right = UdpSocket::bind("127.0.0.1:0").await.unwrap();
            let (a, b) = (left.local_addr().unwrap(), right.local_addr().unwrap());
            drop((left, right));
            let data = Value::array(vec![string("hello".into())], Span::default()).unwrap();
            {
                let mut operation = std::pin::pin!(exchange(a, b, &data, false));
                assert!(futures_util::poll!(&mut operation).is_pending());
                assert!(UdpSocket::bind(a).await.is_err());
                assert!(UdpSocket::bind(b).await.is_err());
            }
            let _a = UdpSocket::bind(a).await.unwrap();
            let _b = UdpSocket::bind(b).await.unwrap();
        }

        // The external peer and its SDP are strictly test-only. Production
        // never executes a process or takes remote descriptions as input.
        #[tokio::test]
        #[ignore = "requires python3 with aiortc 1.14.0"]
        async fn aiortc_interoperability() {
            tokio::time::timeout(Duration::from_secs(10), async {
                let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
                let mut client = Peer::new(socket).unwrap();
                let mut change = client.rtc.sdp_api();
                change.add_channel(LABEL.into());
                let (offer, pending) = change.apply().unwrap();
                let mut peer = tokio::process::Command::new("python3")
                    .arg(concat!(
                        env!("CARGO_MANIFEST_DIR"),
                        "/tests/support/webrtc_peer.py"
                    ))
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .kill_on_drop(true)
                    .spawn()
                    .unwrap();
                let mut input = peer.stdin.take().unwrap();
                let mut output = BufReader::new(peer.stdout.take().unwrap());
                let sdp = serde_json::to_string(&offer.to_sdp_string()).unwrap();
                input
                    .write_all(format!("{sdp}\n").as_bytes())
                    .await
                    .unwrap();
                let mut line = String::new();
                output.read_line(&mut line).await.unwrap();
                let (port, sdp): (u16, String) = serde_json::from_str(&line).unwrap();
                client
                    .socket
                    .connect(SocketAddr::from(([127, 0, 0, 1], port)))
                    .await
                    .unwrap();
                let answer = str0m::change::SdpAnswer::from_sdp_string(&sdp).unwrap();
                client.rtc.sdp_api().accept_answer(pending, answer).unwrap();
                let text = vec!["測定開始".as_bytes().to_vec(), b"41.7".to_vec()];
                assert_eq!(client.drive(&text, false, false).await.unwrap(), text);
                client.close().await.unwrap();
                drop(input);
                assert!(peer.wait().await.unwrap().success());
            })
            .await
            .expect("WebRTC interoperability timed out");
        }
    }
}
