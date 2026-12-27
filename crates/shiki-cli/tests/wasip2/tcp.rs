//! ADR 0458. Keep the host's socket grant broader than the embedded policy.
//! A single leaked pollable, stream or socket per iteration exhausts LIMITS.
use super::{Guest, LIMITS, Peer, Server, build, guests, single, stdout};
use std::net::TcpListener;
#[cfg(unix)]
use std::{io::Read, thread, time::Duration};

fn run(g: &Guest, peer: &Peer, policy: serde_json::Value, source: &str) -> String {
    g.file("grants.json", &policy.to_string());
    build(g, peer, source);
    g.file("grants.json", "{}");
    let mut flags = vec!["-W", "timeout=60000ms"];
    flags.extend(LIMITS);
    stdout(g.standalone(&flags).output().unwrap())
}

#[test]
fn persistent_streams_share_a_cursor_and_reject_stale_aliases() {
    for g in guests() {
        let peer = Peer::new();
        let text = run(
            &g,
            &peer,
            serde_json::json!({
                "network": [peer.address], "max_connections": 2, "max_bytes": 8
            }),
            r#"import std.net as net
async fn main() -> Result[Unit, String] effects { Async, Network, Console } {
  let first = await net.tcp_connect("PEER")?
  await net.tcp_send_text(first, "tcp /idle\n")?
  let s = await Tcp.connect("PEER")?
  defer { let _ = await Tcp.close(s) }
  assert (await Tcp.connect("PEER")).is_err()
  assert (await Tcp.recv(s, 9)).is_err()
  assert (await Tcp.recv_binary(s, 0)).is_err()
  assert (await Tcp.read(s, 4294967297)).is_err()
  assert (await Tcp.send(s, [256])).is_err()
  assert (await Tcp.send_text(s, "x".repeat(65537))).is_err()
  let chunks = await net.tcp_chunks(s, 1)?
  await Tcp.send(s, "tcp /duplex\n")?
  await Tcp.send_text(s, "式")?
  assert (await Tcp.recv_text(s, 1)).is_err()
  println(await net.tcp_recv_text(s, 4))
  await Tcp.send(s, [0, 255])?
  println(await net.tcp_next_chunk(chunks))
  println(await Tcp.recv(s, 1))
  await Tcp.write(s, [97])?
  await Tcp.send_binary(s, [98])?
  await net.tcp_send_binary(s, [99])?
  println(await Tcp.read(s, 1))
  println(await Tcp.read_exact(s, 2))
  println(await Tcp.recv_text(s))
  println(await Tcp.recv_binary(s))
  println(await Tcp.read(s, 1))
  await net.tcp_close(s)?
  await Tcp.close(s)?
  let replacement = await Tcp.connect("PEER")?
  await Tcp.close(s)?
  println(await Tcp.recv(s))
  println(await Tcp.next(chunks))
  println(await Tcp.write(s, [0]))
  await Tcp.send_text(replacement, "tcp /hello\n")?
  println(await Tcp.read_exact(replacement, 5))
  await Tcp.close(replacement)?
  await Tcp.close(first)?
  Ok(())
}
"#,
        );
        assert_eq!(
            text,
            concat!(
                "Ok(Some(\"🍵\"))\nOk(Some([1]))\nOk(Some([2]))\nOk([120])\nOk([121, 122])\n",
                "Ok(None)\nOk(None)\nOk([])\nErr(\"stream closed\")\nErr(\"stream closed\")\n",
                "Err(\"stream closed\")\nOk([104, 101, 108, 108, 111])\n"
            )
        );
        peer.wait("first stream remained open", |e| e.abandoned == 1);
    }
}

#[test]
fn deadlines_cancellation_and_close_release_pollables_before_the_socket() {
    for g in guests() {
        let peer = Peer::new();
        let text = run(
            &g,
            &peer,
            serde_json::json!({
                "network": [peer.address], "timeout_ms": 150, "max_connections": 1
            }),
            r#"
async fn ask(s: TcpStream) -> Result[Unit, String] effects { Async, Network, Clock } {
  await Task.sleep(2)
  await Tcp.send_text(s, "tcp /hello\n")
}
// A cancelled raw read preserves the socket. Only this defer can free
// the single slot for the next connection.
async fn waiting(s: TcpStream) -> Result[Array[Int], String] effects { Async, Network } {
  defer { let _ = await Tcp.close(s) }
  await Tcp.read(s, 1)
}
async fn later(s: TcpStream) -> Result[Option[Array[Int]], String] effects { Async, Network, Clock } {
  await Task.sleep(3)
  await Tcp.close(s)?
  Ok(None)
}
async fn read(s: TcpStream) -> Result[Option[Array[Int]], String] effects { Async, Network } {
  await Tcp.recv(s)
}
async fn soon() -> Result[Option[Array[Int]], String] effects { Async, Clock } {
  await Task.sleep(3)
  Ok(None)
}
async fn main() -> Result[Unit, String] effects { Async, Network, Console, Clock } {
  let raw = await Tcp.connect("PEER")?
  println(await Tcp.read(raw, 1))
  let (response, sent) = await Task.zip(Tcp.read_exact(raw, 5), ask(raw))
  assert sent.is_ok() && response == Ok([104, 101, 108, 108, 111])
  await Tcp.close(raw)?
  let expired = await Tcp.connect("PEER")?
  await Tcp.send_text(expired, "tcp /idle\n")?
  println(await Tcp.recv(expired))
  println(await Tcp.recv(expired))
  for i in 0..<45 {
    let s = await Tcp.connect("PEER")?
    await Tcp.send_text(s, "tcp /idle\n")?
    assert (await Task.timeout(3, waiting(s))).is_err()
    let t = await Tcp.connect("PEER")?
    await Tcp.send_text(t, "tcp /idle\n")?
    assert (await Task.select(read(t), soon())).0 == 1
    assert (await Tcp.send_text(t, "late")) == Err("stream closed")
    let u = await Tcp.connect("PEER")?
    await Tcp.send_text(u, "tcp /idle\n")?
    let (x, y, z) = await Task.zip(read(u), read(u), later(u))
    assert x == Err("stream closed") && y == Err("TCP reader busy") && z == Ok(None)
  }
  println("done")
  Ok(())
}
"#,
        );
        assert_eq!(
            text,
            "Err(\"timeout\")\nErr(\"timeout\")\nErr(\"stream closed\")\ndone\n"
        );
        peer.wait("parked connections remained open", |e| e.abandoned == 136);
    }
}

#[test]
fn policy_denies_before_connect_and_errors_release_the_slot() {
    for g in guests() {
        let peer = Peer::new();
        let denied = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = denied.local_addr().unwrap();
        let text = run(
            &g,
            &peer,
            serde_json::json!({
                "network": [peer.address], "http": [addr], "dns": ["localhost"],
                "max_connections": 1
            }),
            &r#"
async fn main() -> Result[Unit, String] effects { Async, Network, Console } {
  for addr in ["OTHER", "localhost:PORT", "127.0.0.2:PORT"] {
    match await Tcp.connect(addr) { Err(e) => println(e), Ok(_) => return Err("unexpected grant") }
  }
  for i in 0..<45 {
    let s = await Tcp.connect("PEER")?
    await Tcp.send_text(s, "tcp /invalid\n")?
    assert (await Tcp.recv_text(s)) == Err("invalid TCP UTF-8")
    assert (await Tcp.recv(s)) == Err("stream closed")
    let t = await Tcp.connect("PEER")?
    await Tcp.send_text(t, "tcp /hello\n")?
    assert (await Tcp.read_exact(t, 6)).is_err()
    assert (await Tcp.write(t, [])) == Err("stream closed")
  }
  Ok(())
}
"#
            .replace("OTHER", &addr.to_string())
            .replace("PORT", &peer.address.port().to_string()),
        );
        assert_eq!(text, "permission denied: Tcp.connect\n".repeat(3));
        denied.set_nonblocking(true).unwrap();
        assert_eq!(
            denied.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
    }
}

#[cfg(unix)]
#[test]
fn peer_reset_invalidates_the_stream() {
    use std::os::fd::AsRawFd;
    for g in guests() {
        let peer = Peer::new();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let task = thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(10)))
                .unwrap();
            socket.read_exact(&mut [0]).unwrap();
            let reset = libc::linger {
                l_onoff: 1,
                l_linger: 0,
            };
            // SAFETY: the socket and linger value are live through setsockopt.
            assert_eq!(
                unsafe {
                    libc::setsockopt(
                        socket.as_raw_fd(),
                        libc::SOL_SOCKET,
                        libc::SO_LINGER,
                        std::ptr::from_ref(&reset).cast(),
                        std::mem::size_of_val(&reset) as _,
                    )
                },
                0
            );
        });
        let text = run(
            &g,
            &peer,
            serde_json::json!({"network": [addr]}),
            &r#"
async fn main() -> Result[Unit, String] effects { Async, Network, Console } {
  let s = await Tcp.connect("RESET")?
  let _ = await Tcp.write(s, [0])
  println((await Tcp.recv(s)).is_err())
  println(await Tcp.recv(s))
  await Tcp.close(s)
}
"#
            .replace("RESET", &addr.to_string()),
        );
        task.join().unwrap();
        assert_eq!(text, "true\nErr(\"stream closed\")\n");
    }
}

#[test]
fn proxy_return_and_trap_release_unclosed_streams() {
    for g in guests() {
        let peer = Peer::new();
        g.file(
            "grants.json",
            &serde_json::json!({
                "network": [peer.address], "max_connections": 1
            })
            .to_string(),
        );
        build(
            &g,
            &peer,
            r#"import std.http
pub async fn handle(req: http.Request) -> Result[http.Response, String] effects { Async, Network } {
  let s = await Tcp.connect("PEER")?
  await Tcp.send_text(s, "tcp /idle\n")?
  if req.path == "/trap" {
    let empty: Array[Int] = []
    return Ok(http.empty(empty[3]))
  }
  Ok(http.empty(204))
}
"#,
        );
        let server = Server::new(&g, "cli,inherit-network");
        for round in 1..=48 {
            if round % 16 == 0 {
                single(&server.get("/trap"), 500, "\r\n\r\n");
            } else {
                single(&server.get("/"), 204, "\r\n\r\n");
            }
            peer.wait("proxy retained a connection", |e| e.abandoned == round);
        }
    }
}

#[test]
fn tls_and_listeners_are_positioned_build_errors() {
    for g in guests() {
        for (setup, call) in [
            ("", r#"Tcp.connect_tls("example.org", "127.0.0.1:1")"#),
            ("", r#"Tcp.listen("127.0.0.1:0")"#),
            (
                "let listeners: Array[TcpListener] = []",
                "Tcp.accept(listeners[0])",
            ),
        ] {
            g.source(&format!("async fn main() effects {{ Async, Network }} {{\n  {setup}\n  let _ = await {call}\n}}"));
            let out = g.cli("build").args(["-o", "guest.wasm"]).output().unwrap();
            let err = String::from_utf8_lossy(&out.stderr);
            assert!(
                !out.status.success()
                    && err.starts_with("main.shiki:3:")
                    && err.contains("SHK-B001")
                    && err.contains(call.split_once('(').unwrap().0),
                "{err}"
            );
        }
    }
}
