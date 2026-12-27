//! ADR 0367. HTTP and sockets of `wasip2` suspend their task: the others keep
//! running, and a deadline, `Task.select`, a cancellation and a failure end the
//! operation at once. The peer is a server in this process whose answers depend
//! on events and not on delays, so a guest that blocks its thread does not
//! finish. The handle limits of the guests are far below what they would leak.
#![cfg(not(target_family = "wasm"))]
#[path = "wasip2/support.rs"]
mod support;
#[path = "wasip2/tcp.rs"]
mod tcp;

use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{SocketAddr, TcpListener, TcpStream, UdpSocket},
    process::{Child, Output, Stdio},
    sync::{Arc, Condvar, Mutex},
    thread,
    time::{Duration, Instant},
};
use support::{Guest, guests, success};

const LIMIT: Duration = Duration::from_secs(60);

#[derive(Default)]
struct Events {
    /// Permits that `/open` gives to `/gate`.
    open: usize,
    /// Requests that waited until their client went away.
    abandoned: usize,
    /// The size and the sum of each body that `/sink` received.
    bodies: Vec<(usize, u64)>,
}

/// The target of a request, or the text of a raw TCP exchange, selects what
/// the server does.
struct Peer {
    address: SocketAddr,
    events: Arc<(Mutex<Events>, Condvar)>,
}

impl Peer {
    fn new() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let events: Arc<(Mutex<Events>, Condvar)> = Arc::default();
        let shared = events.clone();
        thread::spawn(move || {
            for stream in listener.incoming().map_while(Result::ok) {
                let events = shared.clone();
                // A client that goes away early is part of the tests.
                thread::spawn(move || drop(answer(stream, &events)));
            }
        });
        Self { address, events }
    }

    fn wait(&self, what: &str, done: impl Fn(&Events) -> bool) {
        let (events, changed) = &*self.events;
        let result = changed
            .wait_timeout_while(events.lock().unwrap(), LIMIT, |e| !done(e))
            .unwrap();
        assert!(!result.1.timed_out(), "{what}");
    }
}

fn answer(stream: TcpStream, (events, changed): &(Mutex<Events>, Condvar)) -> std::io::Result<()> {
    stream.set_read_timeout(Some(LIMIT))?;
    let mut out = stream.try_clone()?;
    let mut input = BufReader::new(stream);
    let mut first = String::new();
    // A cancelled connect can reach accept and close before sending a byte.
    if input.read_line(&mut first)? == 0 {
        return Ok(());
    }
    let http = first.contains("HTTP/");
    let target = first.split_whitespace().nth(1).unwrap_or("").to_string();
    let mut chunked = false;
    let mut length = 0;
    if http {
        for line in input.by_ref().lines() {
            let line = line?.to_ascii_lowercase();
            if line.is_empty() {
                break;
            }
            chunked |= line.starts_with("transfer-encoding: chunked");
            if let Some(n) = line.strip_prefix("content-length: ") {
                length = n.parse().unwrap();
            }
        }
    }
    let reply = |out: &mut TcpStream, body: &[u8]| {
        if http {
            let head = format!(
                "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                body.len()
            );
            out.write_all(head.as_bytes())?;
        }
        out.write_all(body)
    };
    // Unread input does not turn the end of the connection into an event, so
    // a client that is still sending is noticed when a write fails.
    let abandoned = |out: &mut TcpStream, input: &mut BufReader<TcpStream>, reading: bool| {
        let mut byte = [0];
        if reading {
            while input.read(&mut byte).is_ok_and(|n| n > 0) {}
        } else {
            let _ = out.write_all(b"HTTP/1.1 200 OK\r\n");
            while out.write_all(b"x: y\r\n").is_ok() {
                thread::sleep(Duration::from_millis(5));
            }
        }
        events.lock().unwrap().abandoned += 1;
        changed.notify_all();
    };
    match target.as_str() {
        "/open" => {
            events.lock().unwrap().open += 1;
            changed.notify_all();
            reply(&mut out, b"opened")?;
        }
        "/hello" => reply(&mut out, b"hello")?,
        "/lines" => reply(&mut out, "\r\n雪\r\ny!z".as_bytes())?,
        "/duplex" => {
            let mut buf = [0; 3];
            input.read_exact(&mut buf)?;
            assert_eq!(&buf, "式".as_bytes());
            out.write_all("🍵".as_bytes())?;
            input.read_exact(&mut buf[..2])?;
            assert_eq!(&buf[..2], &[0, 255]);
            out.write_all(&[1, 2])?;
            input.read_exact(&mut buf)?;
            assert_eq!(&buf, b"abc");
            out.write_all(b"xyz")?;
        }
        "/idle" => abandoned(&mut out, &mut input, true),
        "/invalid" => out.write_all(&[255])?,
        "/gate" => {
            let (mut events, timeout) = changed
                .wait_timeout_while(events.lock().unwrap(), LIMIT, |e| e.open == 0)
                .unwrap();
            assert!(!timeout.timed_out(), "nobody opened the gate");
            events.open -= 1;
            drop(events);
            reply(&mut out, b"passed")?;
        }
        // Neither headers nor a body until the client gives up.
        // An exchange ends its side first, so there only a write shows it.
        "/stall" => abandoned(&mut out, &mut input, http),
        "/stall-body" => {
            out.write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 100\r\n\r\npart")?;
            abandoned(&mut out, &mut input, true);
        }
        // The request body is never read, so the client cannot send all of it.
        "/unread" => abandoned(&mut out, &mut input, false),
        "/cut" => out.write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 100\r\n\r\npart")?,
        "/cut-head" => out.write_all(b"HTTP/1.1 200")?,
        // Read slowly enough that the client has to wait for this side.
        "/sink" => {
            let mut size = 0;
            let mut sum = 0u64;
            while chunked || size < length {
                let mut left = length - size;
                if chunked {
                    let mut line = String::new();
                    input.read_line(&mut line)?;
                    left = usize::from_str_radix(line.trim(), 16).unwrap();
                }
                let mut data = vec![0; left];
                input.read_exact(&mut data)?;
                sum += data.iter().map(|b| u64::from(*b)).sum::<u64>();
                size += left;
                if chunked {
                    input.read_line(&mut String::new())?;
                    if left == 0 {
                        break;
                    }
                }
                if size % 7 == 0 {
                    thread::sleep(Duration::from_millis(1));
                }
            }
            events.lock().unwrap().bodies.push((size, sum));
            changed.notify_all();
            reply(&mut out, b"")?;
        }
        other if other.starts_with("/bytes/") => {
            let size: usize = other[7..].parse().unwrap();
            reply(&mut out, &(1..=4).cycle().take(size).collect::<Vec<_>>())?;
        }
        other => panic!("unexpected request {other:?}"),
    }
    Ok(())
}

/// `n` bytes of the peer. `Array` has no operation that makes a large value.
const COMMON: &str = r#"
async fn filled(n: Int) -> Array[Int] effects { Async, Network } {
  match await Http.request("PEER", "GET", "/bytes/" + n.to_string(), [], []) { Ok(r) => r.2, Err(_) => [] }
}
"#;

const LIMITS: [&str; 4] = [
    "-S",
    "http,inherit-network",
    "-S",
    "max-resources=40,max-component-handles=40",
];

fn command(g: &Guest, peer: &Peer, source: &str) -> Output {
    g.file(
        "grants.json",
        &serde_json::json!({ "network": [peer.address] }).to_string(),
    );
    build(g, peer, source);
    let mut flags = vec!["-W", "timeout=60000ms"];
    flags.extend(LIMITS);
    g.standalone(&flags).output().unwrap()
}

fn build(g: &Guest, peer: &Peer, source: &str) {
    let source = format!("{source}{COMMON}").replace("PEER", &peer.address.to_string());
    g.source(&source);
    success(
        g.cli("build")
            .args(["--policy", "grants.json", "-o", "guest.wasm"])
            .output()
            .unwrap(),
    );
}

fn stdout(out: Output) -> String {
    String::from_utf8(success(out).stdout).unwrap()
}

#[test]
fn siblings_progress_while_a_request_or_a_socket_waits() {
    for g in guests() {
        let peer = Peer::new();
        // `/gate` answers after `/open`, which its sibling asks for later.
        let out = command(
            &g,
            &peer,
            r#"
async fn get(path: String) -> String effects { Async, Network } {
  (await Http.get("PEER", path)).unwrap_or("failed")
}
async fn tcp(path: String) -> String effects { Async, Network } {
  (await Tcp.exchange("PEER", "tcp " + path + "\n")).unwrap_or("failed")
}
async fn later(ms: Int) -> String effects { Async, Clock, Network } {
  await Task.sleep(ms)
  await get("/open")
}
async fn ticks(done: Channel[Int]) -> Int effects { Async, Clock } {
  let mut n = 0
  while !(await Channel.is_closed(done)).unwrap_or(true) {
    await Task.sleep(1)
    n += 1
  }
  n
}
async fn sink(done: Channel[Int]) -> String effects { Async, Network } {
  let r = await Http.request("PEER", "POST", "/sink", [], await filled(2000001))
  await Channel.close(done)
  match r { Ok(answer) => answer.0.to_string(), Err(e) => e }
}
// Two of these always have work, so the executor is never idle.
async fn relay(from: Channel[Int], to: Channel[Int]) -> Result[Int, String] effects { Async } {
  while true { await Channel.send(to, (await Channel.recv(from)?).unwrap_or(0))? }
  Ok(0)
}
async fn busy() -> Result[String, String] effects { Async } {
  let a = await Channel.new[Int](1)?
  let b = await Channel.new[Int](1)?
  await Channel.send(a, 1)?
  let _ = await Task.zip(relay(a, b), relay(b, a))
  Ok("busy")
}
async fn answered() -> Result[String, String] effects { Async, Network } { await Http.get("PEER", "/hello") }
async fn cleanup() -> Int effects { Async, Network, Clock, Console } {
  defer { println(await Tcp.exchange("PEER", "tcp /hello\n")) }
  await Task.sleep(1000)
  1
}
async fn main() -> Result[Unit, String] effects { Async, Network, Console, Clock } {
  println(await Task.select(busy(), answered()))
  println(await Task.timeout(5, cleanup()))
  println(await Task.zip(get("/gate"), get("/open")))
  println(await Task.zip(tcp("/gate"), tcp("/open")))
  println(await Task.join([get("/gate"), tcp("/gate"), later(9), later(1)]))
  // The host takes the body piece by piece, and a timer fires meanwhile.
  let done = await Channel.new[Int](1)?
  let (n, sent) = await Task.zip(ticks(done), sink(done))
  println(sent)
  println(n > 1)
  println((await get("/bytes/3000000")).len())
  Ok(())
}
"#,
        );
        assert_eq!(
            stdout(out),
            "(1, Ok(\"hello\"))\nOk(\"hello\")\nErr(\"timeout\")\n(\"passed\", \"opened\")\n(\"passed\", \"opened\")\n[\"passed\", \"passed\", \"opened\", \"opened\"]\n200\ntrue\n3000000\n"
        );
        assert_eq!(
            peer.events.0.lock().unwrap().bodies,
            [(2_000_001, 5_000_001)]
        );
    }
}

#[test]
fn deadlines_and_losing_branches_end_the_operation() {
    const ROUNDS: usize = 50;
    for g in guests() {
        let peer = Peer::new();
        let out = command(
            &g,
            &peer,
            r#"
async fn get(path: String) -> String effects { Async, Network, Console } {
  defer { println("cleanup " + path) }
  (await Http.get("PEER", path)).unwrap_or("failed")
}
async fn quiet(path: String) -> String effects { Async, Network } {
  (await Http.get("PEER", path)).unwrap_or("failed")
}
async fn post() -> String effects { Async, Network } {
  let sent = await Http.post("PEER", "/unread", [], await filled(16000000))
  if sent.is_ok() { "sent" } else { "failed" }
}
async fn tcp() -> String effects { Async, Network } {
  (await Tcp.exchange("PEER", "tcp /stall\n")).unwrap_or("failed")
}
async fn soon() -> String effects { Async, Clock } {
  await Task.sleep(20)
  "soon"
}
async fn both() -> Array[String] effects { Async, Network } {
  await Task.join([quiet("/stall"), quiet("/stall-body")])
}
async fn main() effects { Async, Network, Console, Clock } {
  println(await Task.timeout(20, get("/stall")))
  println(await Task.timeout(20, get("/stall-body")))
  println(await Task.timeout(200, post()))
  println(await Task.timeout(20, tcp()))
  println(await Task.select(get("/stall"), soon()))
  println(await Task.select(soon(), post()))
  // A deadline above a group ends every operation in it.
  println(await Task.timeout(20, both()))
  for i in 0..<50 {
    let a = await Task.timeout(2, quiet("/stall"))
    let b = await Task.timeout(2, tcp())
    let c = await Task.select(quiet("/stall-body"), quiet("/open"))
    assert a.is_err() && b.is_err() && c == (1, "opened")
  }
  // What was cancelled does not disturb the next operation.
  println(await get("/open"))
}
"#,
        );
        assert_eq!(
            stdout(out),
            "cleanup /stall\nErr(\"timeout\")\ncleanup /stall-body\nErr(\"timeout\")\nErr(\"timeout\")\nErr(\"timeout\")\ncleanup /stall\n(1, \"soon\")\n(0, \"soon\")\nErr(\"timeout\")\ncleanup /open\nopened\n"
        );
        // Every connection of the first eight operations was given up. In the
        // rounds a deadline can pass before the request has left.
        peer.wait("the peer saw no disconnect", |e| e.abandoned >= 8);
        assert!(peer.events.0.lock().unwrap().open >= ROUNDS);
    }
}

#[test]
fn a_failed_sibling_ends_the_operation() {
    for g in guests() {
        let peer = Peer::new();
        let out = command(
            &g,
            &peer,
            r#"
async fn get() -> Int effects { Async, Network, Console } {
  defer { println("cleanup") }
  (await Http.get("PEER", "/stall")).unwrap_or("").len()
}
async fn fail() -> Int effects { Async, Clock } {
  await Task.sleep(20)
  let none: Array[Int] = []
  none[3]
}
async fn main() effects { Async, Network, Console, Clock } {
  println(await Task.zip(get(), fail()))
}
"#,
        );
        assert_eq!(out.status.code(), Some(1), "{out:?}");
        assert_eq!(out.stdout, b"cleanup\n", "{out:?}");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("SHK-R"),
            "{out:?}"
        );
        peer.wait("the peer saw no disconnect", |e| e.abandoned == 1);
    }
}

#[test]
fn a_peer_that_disconnects_fails_the_operation_without_a_leak() {
    for g in guests() {
        let peer = Peer::new();
        let out = command(
            &g,
            &peer,
            r#"
async fn get(path: String) -> Result[String, String] effects { Async, Network } {
  await Http.get("PEER", path)
}
async fn main() effects { Async, Network, Console } {
  println(await get("/cut"))
  println(await get("/cut-head"))
  for i in 0..<60 {
    let (a, b) = await Task.zip(get("/cut"), get("/cut-head"))
    assert a.is_err() && b.is_err()
  }
  println(await Http.post("PEER", "/sink", [], [1, 256]))
  println(await get("/open"))
}
"#,
        );
        assert_eq!(
            stdout(out),
            "Err(\"network operation failed: Http.get\")\nErr(\"network operation failed: Http.get\")\nErr(\"network operation failed: Http.post\")\nOk(\"opened\")\n"
        );
    }
}

/// The host closes the body of a GET with its head, whatever the guest still
/// sends. The answer decides, and not the closed stream. A peer that answers
/// and closes during an upload is not here: Wasmtime itself can lose the answer.
#[test]
fn a_body_that_the_host_closes_does_not_fail_the_request() {
    for g in guests() {
        let peer = Peer::new();
        let out = command(
            &g,
            &peer,
            r#"
async fn ask(body: Array[Int]) -> Int effects { Async, Network } {
  match await Http.request("PEER", "GET", "/hello", [], body) { Ok(r) => r.0, Err(_) => 0 }
}
async fn main() effects { Async, Network, Console } {
  let large = await filled(100000)
  for i in 0..<150 {
    let pair = await Task.zip(ask([]), ask(large))
    if pair != (200, 200) { println((i, pair)) }
  }
  println("end")
}
"#,
        );
        assert_eq!(stdout(out), "end\n");
    }
}

#[test]
fn datagrams_wait_and_close_with_the_other_tasks() {
    for g in guests() {
        let peer = Peer::new();
        let udp = UdpSocket::bind("127.0.0.1:0").unwrap();
        udp.set_read_timeout(Some(LIMIT)).unwrap();
        let datagrams = udp.local_addr().unwrap();
        g.file(
            "grants.json",
            &serde_json::json!({
                "network": [peer.address],
                "udp": [{ "bind": "127.0.0.1:0", "peers": [datagrams] }],
            })
            .to_string(),
        );
        build(
            &g,
            &peer,
            &r#"
async fn receive(socket: UdpSocket) -> Result[Int, String] effects { Async, Network } {
  Ok((await Udp.recv_from(socket)?).1[0])
}
async fn send(socket: UdpSocket, n: Int) -> Result[Int, String] effects { Async, Network, Clock } {
  await Task.sleep(5)
  await Udp.send_to(socket, "ECHO", [n])?
  Ok(0)
}
async fn close(socket: UdpSocket) -> Result[Int, String] effects { Async, Network, Clock } {
  await Task.sleep(5)
  await Udp.close(socket)?
  Ok(1)
}
async fn main() -> Result[Unit, String] effects { Async, Network, Console, Clock } {
  let socket = await Udp.bind("127.0.0.1:0")?
  println((await Udp.bind("127.0.0.1:0")).is_err())
  println(await Task.zip(receive(socket), send(socket, 7)))
  println(await Task.timeout(10, receive(socket)))
  // The socket goes away under a task that waits for a datagram.
  println(await Task.join([receive(socket), close(socket), receive(socket)]))
  for i in 0..<60 {
    let next = await Udp.bind("127.0.0.1:0")?
    assert (await Task.timeout(1, receive(next))).is_err()
    let (a, _) = await Task.zip(receive(next), send(next, i))
    assert a == Ok(i)
    await Udp.close(next)?
  }
  let last = await Udp.bind("127.0.0.1:0")?
  await Udp.send_to(last, "ECHO", [])?
  println("done")
  Ok(())
}
"#
            .replace("ECHO", &datagrams.to_string()),
        );
        let echo = thread::spawn(move || {
            let mut buf = [0; 16];
            loop {
                let (n, from) = udp.recv_from(&mut buf).unwrap();
                if n == 0 {
                    break;
                }
                udp.send_to(&buf[..n], from).unwrap();
            }
        });
        let mut flags = vec!["-W", "timeout=60000ms"];
        flags.extend(LIMITS);
        assert_eq!(
            stdout(g.standalone(&flags).output().unwrap()),
            "true\n(Ok(7), Ok(0))\nErr(\"timeout\")\n[Err(\"network operation failed: Udp.recv_from\"), Ok(1), Err(\"network operation failed: Udp.recv_from\")]\ndone\n"
        );
        echo.join().unwrap();
    }
}

/// One datagram readies every receiver of a socket. The first closes it while
/// the others are still queued, so they must not hold a pollable of it.
#[test]
fn a_ready_receiver_closes_the_socket_of_the_others() {
    for g in guests() {
        let peer = Peer::new();
        let udp = UdpSocket::bind("127.0.0.1:0").unwrap();
        udp.set_read_timeout(Some(LIMIT)).unwrap();
        let datagrams = udp.local_addr().unwrap();
        g.file(
            "grants.json",
            &serde_json::json!({
                "network": [peer.address],
                "udp": [{ "bind": "127.0.0.1:0", "peers": [datagrams] }],
            })
            .to_string(),
        );
        build(
            &g,
            &peer,
            &r#"
async fn receive(socket: UdpSocket, k: Int) -> Int effects { Async, Network, Clock } {
  // The last one starts the echo when all the others wait.
  if k == 0 {
    await Task.sleep(2)
    return if (await Udp.send_to(socket, "ECHO", [7])).is_ok() { 0 } else { -2 }
  }
  match await Udp.recv_from(socket) {
    Ok(got) => {
      if (await Udp.close(socket)).is_err() { return -3 }
      got.1[0]
    },
    Err(_) => -1,
  }
}
async fn tcp(path: String) -> String effects { Async, Network } {
  (await Tcp.exchange("PEER", "tcp " + path + "\n")).unwrap_or("failed")
}
async fn http(path: String) -> String effects { Async, Network } {
  (await Http.get("PEER", path)).unwrap_or("failed")
}
async fn main() -> Result[Unit, String] effects { Async, Network, Console, Clock } {
  for i in 0..<65 {
    let two = await Udp.bind("127.0.0.1:0")?
    assert (await Task.join([receive(two, 1), receive(two, 2), receive(two, 0)])) == [7, -1, 0]
  }
  // More tokens than the space before the record of an operation holds.
  let many = await Udp.bind("127.0.0.1:0")?
  println(await Task.all([1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 0], 21, fn(k: Int) { receive(many, k) }))
  // The other operations share no handle. A winner drops a ready loser.
  for i in 0..<65 {
    assert (await Task.select(tcp("/hello"), tcp("/hello"))).1 == "hello"
    assert (await Task.select(http("/hello"), http("/hello"))).1 == "hello"
  }
  let last = await Udp.bind("127.0.0.1:0")?
  await Udp.send_to(last, "ECHO", [])?
  println("done")
  Ok(())
}
"#
            .replace("ECHO", &datagrams.to_string()),
        );
        let echo = thread::spawn(move || {
            let mut buf = [0; 16];
            loop {
                let (n, from) = udp.recv_from(&mut buf).unwrap();
                if n == 0 {
                    break;
                }
                udp.send_to(&buf[..n], from).unwrap();
            }
        });
        // A poll lends each of the 20 pollables a second handle.
        let flags = [
            "-W",
            "timeout=60000ms",
            "-S",
            "inherit-network,http,max-resources=60,max-component-handles=60",
        ];
        assert_eq!(
            stdout(g.standalone(&flags).output().unwrap()),
            format!("[7{}, 0]\ndone\n", ", -1".repeat(19))
        );
        echo.join().unwrap();
    }
}

/// An async closure has no frame, so its await runs as a child task. That task
/// is interrupted and lets the others run like the task of a function.
#[test]
fn an_async_closure_that_waits_is_interrupted() {
    for g in guests() {
        let peer = Peer::new();
        let out = command(
            &g,
            &peer,
            r#"
async fn soon() -> String effects { Async, Clock } {
  await Task.sleep(20)
  "soon"
}
async fn cleaned(f: async fn(String) -> String effects { Async, Network }) -> Int effects { Async, Network, Console, Clock } {
  defer { println("cleanup " + await f("/hello")) }
  await Task.sleep(5000)
  1
}
async fn main() effects { Async, Network, Console, Clock } {
  let http = async fn(path: String) -> String effects { Async, Network } {
    (await Http.get("PEER", path)).unwrap_or("failed")
  }
  let tcp = async fn(path: String) -> String effects { Async, Network } {
    (await Tcp.exchange("PEER", "tcp " + path + "\n")).unwrap_or("failed")
  }
  println(await Task.timeout(20, http("/stall")))
  println(await Task.timeout(20, http("/stall-body")))
  println(await Task.timeout(20, tcp("/stall")))
  println(await Task.select(http("/stall"), soon()))
  println(await Task.select(soon(), tcp("/stall")))
  println(await Task.zip(http("/gate"), http("/open")))
  println(await Task.zip(tcp("/gate"), tcp("/open")))
  println(await Task.timeout(5, cleaned(http)))
  for i in 0..<45 {
    let a = await Task.timeout(2, http("/stall"))
    let b = await Task.timeout(2, tcp("/stall"))
    assert a.is_err() && b.is_err()
  }
  println(await http("/hello"))
}
"#,
        );
        assert_eq!(
            stdout(out),
            "Err(\"timeout\")\nErr(\"timeout\")\nErr(\"timeout\")\n(1, \"soon\")\n(0, \"soon\")\n(\"passed\", \"opened\")\n(\"passed\", \"opened\")\ncleanup hello\nErr(\"timeout\")\nhello\n"
        );
        peer.wait("the peer saw no disconnect", |e| e.abandoned >= 5);
    }
}

struct Server {
    child: Child,
    address: String,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Server {
    /// One instance serves every request, under limits of handles that a leak
    /// of one per request would exceed.
    fn new(g: &Guest, flags: &str) -> Self {
        let mut child = g
            .command("wasmtime")
            .args(["serve", "--addr", "127.0.0.1:0"])
            .args(["--max-instance-reuse-count", "100000"])
            .args(["--max-instance-concurrent-reuse-count", "1"])
            .args(["-S", "max-resources=40,max-component-handles=40"])
            .args(["-S", flags])
            .arg("guest.wasm")
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut log = BufReader::new(child.stderr.take().unwrap());
        let mut line = String::new();
        let address = loop {
            assert!(log.read_line(&mut line).unwrap() > 0, "{line}");
            if let Some((_, url)) = line.split_once("Serving HTTP on http://") {
                break url.trim().trim_end_matches('/').to_string();
            }
        };
        thread::spawn(move || {
            for line in log.lines().map_while(Result::ok) {
                eprintln!("{line}");
            }
        });
        Self { child, address }
    }

    fn connect(&self, path: &str) -> TcpStream {
        let mut stream = TcpStream::connect(&self.address).unwrap();
        stream.set_read_timeout(Some(LIMIT)).unwrap();
        write!(
            stream,
            "GET {path} HTTP/1.1\r\nhost: {}\r\nconnection: close\r\n\r\n",
            self.address
        )
        .unwrap();
        stream
    }

    /// Everything the server sends on one connection.
    fn get(&self, path: &str) -> String {
        let mut data = vec![];
        self.connect(path).read_to_end(&mut data).unwrap();
        String::from_utf8(data).unwrap()
    }
}

/// The only response on a connection, with its status and its last chunk.
fn single(text: &str, status: u16, body: &str) {
    assert!(text.starts_with(&format!("HTTP/1.1 {status} ")), "{text}");
    assert_eq!(text.matches("HTTP/1.1 ").count(), 1, "{text}");
    assert!(text.contains(body), "{text}");
}

#[test]
fn proxy_handlers_interrupt_their_tasks_and_respond_once() {
    for g in guests() {
        let peer = Peer::new();
        g.file(
            "grants.json",
            &serde_json::json!({ "http": [peer.address], "network": [peer.address] }).to_string(),
        );
        build(
            &g,
            &peer,
            r#"import std.http
async fn get(path: String) -> String effects { Async, Network } {
  (await Http.get("PEER", path)).unwrap_or("failed")
}
async fn tcp(path: String) -> String effects { Async, Network } {
  (await Tcp.exchange("PEER", "tcp " + path + "\n")).unwrap_or("failed")
}
async fn post() -> String effects { Async, Network } {
  let sent = await Http.post("PEER", "/unread", [], await filled(4000000))
  if sent.is_ok() { "sent" } else { "failed" }
}
async fn soon() -> String effects { Async, Clock } {
  await Task.sleep(2)
  "soon"
}
pub async fn handle(req: http.Request) -> Result[http.Response, String] effects { Async, Network, Clock } {
  if req.path == "/big" { return Ok(http.Response { status: 200, headers: [], body: await filled(8000000) }) }
  let text = match req.path {
    "/concurrent" => {
      let (a, b) = await Task.zip(get("/gate"), get("/open"))
      let (c, d) = await Task.zip(tcp("/gate"), tcp("/open"))
      a + " " + b + " " + c + " " + d
    },
    "/timeout" => match await Task.timeout(2, get("/stall-body")) { Ok(x) => x, Err(e) => e },
    "/select" => (await Task.select(tcp("/stall"), soon())).1,
    "/closure" => {
      let ask = async fn(path: String) -> String effects { Async, Network } { (await Http.get("PEER", path)).unwrap_or("failed") }
      match await Task.timeout(2, ask("/stall")) { Ok(x) => x, Err(e) => e }
    },
    "/write" => match await Task.timeout(50, post()) { Ok(x) => x, Err(e) => e },
    "/cut" => await get("/cut"),
    "/error" => {
      let _ = await Task.timeout(2, get("/stall"))
      return Err("no response")
    },
    // The status cannot be published, so the fallback is the only response.
    "/status" => { return Ok(http.Response { status: 7, headers: [], body: [] }) },
    _ => "ok",
  }
  http.text(200, text)
}
"#,
        );
        let server = Server::new(&g, "cli,inherit-network");
        for _ in 0..3 {
            single(
                &server.get("/concurrent"),
                200,
                "passed opened passed opened",
            );
        }
        single(&server.get("/write"), 200, "timeout");
        for _ in 0..45 {
            single(&server.get("/timeout"), 200, "timeout");
            single(&server.get("/select"), 200, "soon");
            single(&server.get("/closure"), 200, "timeout");
            single(&server.get("/cut"), 200, "failed");
            single(&server.get("/error"), 500, "\r\n\r\n");
            single(&server.get("/status"), 500, "\r\n\r\n");
        }
        // The client leaves after the head of a published response. The rest
        // of the body is dropped, and the instance serves the next request.
        let start = Instant::now();
        for _ in 0..45 {
            let mut stream = server.connect("/big");
            let mut head = [0; 64];
            stream.read_exact(&mut head).unwrap();
            assert!(head.starts_with(b"HTTP/1.1 200 "));
            drop(stream);
            single(&server.get("/ok"), 200, "ok");
        }
        assert!(start.elapsed() < LIMIT);
        let whole = server.get("/big");
        single(&whole, 200, "\r\n\r\n");
        assert!(whole.len() > 8_000_000 && whole.ends_with("0\r\n\r\n"));
    }
}

#[test]
fn a_trap_in_a_proxy_handler_ends_its_operations() {
    for g in guests() {
        let peer = Peer::new();
        g.file(
            "grants.json",
            &serde_json::json!({ "http": [peer.address] }).to_string(),
        );
        build(
            &g,
            &peer,
            r#"import std.http
async fn get() -> Int effects { Async, Network } {
  (await Http.get("PEER", "/stall")).unwrap_or("").len()
}
async fn fail() -> Int effects { Async, Clock } {
  await Task.sleep(20)
  let none: Array[Int] = []
  none[3]
}
pub async fn handle(req: http.Request) -> http.Response effects { Async, Network, Clock } {
  if req.path == "/trap" { let _ = await Task.zip(get(), fail()) }
  http.empty(204)
}
"#,
        );
        let server = Server::new(&g, "cli=n");
        for round in 1..=3 {
            // The host answers for the instance that trapped.
            single(&server.get("/trap"), 500, "\r\n\r\n");
            peer.wait("the peer saw no disconnect", |e| e.abandoned == round);
            single(&server.get("/"), 204, "\r\n\r\n");
        }
    }
}

#[test]
fn wasip1_still_rejects_the_network() {
    for g in guests() {
        for call in [
            r#"Http.get("127.0.0.1:1", "/")"#,
            r#"Tcp.exchange("127.0.0.1:1", "x")"#,
            r#"Tcp.connect("127.0.0.1:1")"#,
            r#"Udp.bind("127.0.0.1:0")"#,
        ] {
            g.source(&format!(
                r#"async fn work() effects {{ Async, Network }} {{ let _ = await {call} }}
async fn main() effects {{ Async, Network, Clock }} {{ let _ = await Task.timeout(5, work()) }}"#
            ));
            for target in ["wasip1", "wasm"] {
                let out = g
                    .command(env!("CARGO_BIN_EXE_shiki"))
                    .args(["build", "main.shiki", "--target", target])
                    .args(["-o", "guest.wasm"])
                    .output()
                    .unwrap();
                assert!(!out.status.success(), "{target} {call}: {out:?}");
                let text = String::from_utf8_lossy(&out.stderr);
                assert!(text.contains("SHK-B001"), "{target} {call}: {text}");
                assert!(!g.dir.path().join("guest.wasm").exists());
            }
        }
    }
}
