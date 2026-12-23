//! One bounded WebRTC DataChannel between two explicitly granted local UDP
//! endpoints. No host discovery, external signaling, media, STUN or TURN service.
use super::{Policy, Result, Value, text};

#[cfg(feature = "webrtc")]
mod channel;
mod grant;

impl Policy {
    pub(super) async fn webrtc_loopback(&self, op: &str, args: &[Value]) -> Result<Value> {
        let pair = grant::granted(&self.webrtc, op, text(&args[0]), text(&args[1]))?;
        #[cfg(feature = "webrtc")]
        {
            let binary = op == "WebRtc.loopback_bytes";
            let frames = data::encode(&args[2], binary)?;
            data::decode(channel::exchange(pair, &frames, binary).await?, binary)
        }
        #[cfg(not(feature = "webrtc"))]
        {
            let _ = pair;
            Err("WebRTC requires a CLI built with --features webrtc".into())
        }
    }
}

#[cfg(feature = "webrtc")]
mod data {
    use super::super::{Result, Span, Value, array, array_buffer, array_len, string, text};
    use super::channel::{counted, fits};

    // Validate the entire batch before binding either socket.
    pub(super) fn encode(batch: &Value, binary: bool) -> Result<Vec<Vec<u8>>> {
        let byte = |n: i64| u8::try_from(n).map_err(|_| "WebRTC expects bytes in 0..255".into());
        let frames = array(batch);
        counted(frames.len())?;
        let mut total = 0;
        frames
            .iter()
            .map(|v| {
                let len = if binary { array_len(v) } else { text(v).len() };
                fits(len, &mut total)?;
                if !binary {
                    return Ok(text(v).as_bytes().to_vec());
                }
                match array_buffer(v) {
                    crate::array::Buffer::Packed(p) if p.kind == crate::array::Kind::Int => {
                        p.data.iter().map(|&w| byte(w as i64)).collect()
                    }
                    buf => buf.iter().map(|n| byte(n.integer())).collect(),
                }
            })
            .collect()
    }

    pub(super) fn decode(frames: Vec<Vec<u8>>, binary: bool) -> Result<Value> {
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
}

// Not in channel.rs, which the native host provider compiles too.
#[cfg(all(test, feature = "webrtc"))]
mod tests {
    use super::channel::{LABEL, Peer};
    use std::{net::SocketAddr, process::Stdio, time::Duration};
    use tokio::{
        io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
        net::UdpSocket,
    };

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
