use serde_json::{Value, json};
use shiki_interpreter::{Policy, check};
use shiki_syntax::{load, parse};
use std::{
    io::{Read, Write},
    net::{Shutdown, SocketAddr, TcpListener, TcpStream},
    thread,
    time::{Duration, Instant},
};

fn run(src: &str, grants: Value) -> String {
    let p = load(src, |_, _| Err(std::io::ErrorKind::NotFound.into())).unwrap();
    let checked = check(&p).unwrap();
    let mut out = vec![];
    let policy: Policy = serde_json::from_value(grants).unwrap();
    checked.run_with(&mut out, &policy).unwrap();
    String::from_utf8(out).unwrap()
}

#[test]
fn bounded_queue_waits_without_losing_a_wakeup() {
    assert_eq!(
        run(
            include_str!("../../../examples/concurrency.shiki"),
            json!({})
        ),
        "Some(A)\nSome(B)\nNone\n"
    );
    let source = r#"
async fn main() -> Result[Unit,String] effects { Async, Console } {
  let a = (await Channel.new(1))?
  let b = (await Channel.new(1))?
  (await Channel.send(a,"first"))?
  (await Channel.send(b,"second"))?
  println(await Task.timeout(12,Channel.send(a,"cancelled")))
  println(await Channel.select([b,a]))
  println(await Channel.select([a,b]))
  println(await Task.timeout(12,Channel.select([a,b])))
  (await Channel.close(b))?
  println(await Channel.select([a,b]))
  println(await Channel.send(b,"closed"))
  println((await Channel.new(0)).is_err())
  println((await Channel.select([])).is_err())
  Ok(())
}"#;
    assert_eq!(
        run(source, json!({})),
        "Err(timeout)\nOk((0, Some(second)))\nOk((0, Some(first)))\nErr(timeout)\nOk((1, None))\nErr(channel closed)\ntrue\ntrue\n"
    );
}

#[test]
fn select_interrupts_losers_and_poison_free_scopes_release_permits() {
    let source = r#"
async fn wait() -> Int effects { Async } { while true {}; 0 }
async fn done() -> Int effects { Async } { 42 }
async fn main() -> Result[Unit,String] effects { Async, Console } {
  let m = (await Mutex.new())?
  let s = (await Semaphore.new(2))?
  println(await Task.timeout(20, Mutex.with(m,wait())))
  println(await Task.select(wait(),done(),wait()))
  println(await Task.timeout(500, Mutex.with(m,done())))
  println(await Task.timeout(20, Task.join(Semaphore.with(s,wait()), Semaphore.with(s,wait()), Semaphore.with(s,wait()))))
  println(await Task.timeout(500, Semaphore.with(s,done())))
  Ok(())
}"#;
    assert_eq!(
        run(source, json!({})),
        "Err(timeout)\n(1, 42)\nOk(Ok(42))\nErr(timeout)\nOk(Ok(42))\n"
    );
}

#[test]
fn mutual_exclusion_and_checked_atomic_operations() {
    let source = r#"
async fn change(counter: Atomic) -> Result[Unit,String] effects { Async, Clock } {
  let old = (await Atomic.load(counter))?
  (await Task.sleep(4))?
  assert (await Atomic.compare_exchange(counter, old, old + 1))?
  Ok(())
}
async fn main() -> Result[Unit,String] effects { Async, Clock, Console } {
  let m = (await Mutex.new())?
  let counter = (await Atomic.new(0))?
  println(await Task.join(Mutex.with(m,change(counter)), Mutex.with(m,change(counter)), Mutex.with(m,change(counter))))
  println(await Atomic.fetch_add(counter, -2))
  println(await Atomic.fetch_add(counter, Int.MAX))
  println(await Atomic.load(counter))
  println(await Atomic.compare_exchange(counter, 0, 99))
  Ok(())
}"#;
    assert_eq!(
        run(source, json!({})),
        "[Ok(Ok(())), Ok(Ok(())), Ok(Ok(()))]\nOk(3)\nErr(atomic integer overflow)\nOk(1)\nOk(false)\n"
    );
}

#[test]
fn opaque_types_preserve_legacy_names_and_cannot_be_forged_or_serialized() {
    assert_eq!(
        run(
            "struct Channel { n: Int } fn main() effects { Console } { let q: Channel = Channel { n: 3 }; println(q.n) }",
            json!({})
        ),
        "3\n"
    );
    for s in [
        r#"async fn f() effects { Async } { let _ = await Channel.send(42,"x") }"#,
        r#"async fn f() effects { Async } { let _ = await Tcp.connect("127.0.0.1:80") }"#,
        r#"async fn f() effects { Async } { let _ = await Task.select(Atomic.new(0),Mutex.new()) }"#,
        r#"fn f() -> Result[TcpStream,String] { Json.decode("1") }"#,
        r#"fn f(x: Mutex) -> Bool { x == x }"#,
        r#"async fn f() effects { Async, Network } { let _ = await Http.serve_once("127.0.0.1:80", fn(path:String) {path}) }"#,
    ] {
        let p = parse(s).unwrap();
        assert!(check(&p).is_err(), "{s}");
    }
}

#[test]
fn dns_filters_answers_and_requires_an_exact_grant() {
    let source = r#"async fn main() effects { Async, Network, Console } {
        println(await Dns.resolve("localhost", 9210))
    }"#;
    assert_eq!(
        run(
            source,
            json!({"dns":["localhost"],"network":["127.0.0.1:9210"]})
        ),
        "Ok([127.0.0.1:9210])\n"
    );
    for grant in [
        json!({"network":["127.0.0.1:9210"]}),
        json!({"dns":["localhost"],"network":["127.0.0.1:9211"]}),
        json!({"dns":["localhost"],"network":["192.0.2.10:9210"]}),
    ] {
        assert_eq!(run(source, grant), "Err(permission denied: Dns.resolve)\n");
    }
}

#[test]
fn tcp_stream_keeps_one_session_across_tasks_and_deadlines() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let peer = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let mut bytes = [0; 3];
        stream.read_exact(&mut bytes).unwrap();
        assert_eq!(&bytes, &[0, 128, 255]);
        stream.write_all(&[7, 8]).unwrap();
        stream.shutdown(Shutdown::Write).unwrap();
    });
    let source = format!(
        r#"
async fn main() -> Result[Unit,String] effects {{ Async, Network, Console }} {{
    let s: TcpStream = (await Tcp.connect("{addr}"))?
    println(await Task.timeout(12, Tcp.read(s,1)))
    println((await Tcp.write(s,[0,-1])).is_err())
    println((await Tcp.read(s,65537)).is_err())
    (await Tcp.write(s,[0,128,255]))?
    println(await Tcp.read(s,1))
    println(await Tcp.read(s,1))
    println(await Tcp.read(s,1))
    (await Tcp.close(s))?
    println((await Tcp.read(s,1)).is_err())
    Ok(())
}}
"#
    );
    assert_eq!(
        run(&source, json!({"network":[addr]})),
        "Err(timeout)\ntrue\ntrue\nOk([7])\nOk([8])\nOk([])\ntrue\n"
    );
    peer.join().unwrap();
}

fn free_loopback() -> SocketAddr {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
}

fn client(addr: SocketAddr, request: &'static [u8]) -> thread::JoinHandle<String> {
    thread::spawn(move || {
        let start = Instant::now();
        loop {
            if let Ok(mut socket) = TcpStream::connect(addr) {
                socket
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                socket.write_all(request).unwrap();
                let mut response = String::new();
                socket.read_to_string(&mut response).unwrap();
                return response;
            }
            assert!(start.elapsed() < Duration::from_secs(3));
            thread::sleep(Duration::from_millis(3));
        }
    })
}

#[test]
fn http_once_serves_utf8_through_a_pure_handler_and_releases_its_socket() {
    let addr = free_loopback();
    let program = include_str!("../../../examples/http-server.shiki")
        .replace("127.0.0.1:8080", &addr.to_string());
    let peer = client(
        addr,
        b"POST /echo HTTP/1.1\r\nHost: localhost\r\nContent-Length: 3\r\n\r\n\xe5\xbc\x8f",
    );
    assert_eq!(run(&program, json!({"listen":[addr]})), "Ok(())\n");
    let response = peer.join().unwrap();
    assert!(response.starts_with("HTTP/1.1 200 "), "{response}");
    assert!(response.ends_with("\r\n\r\n式"), "{response}");
    let probe = format!(
        r#"
async fn main() effects {{ Network, Async, Console }} {{
    let prefix = "requested "
    println(await Http.serve_once("{addr}",fn(m:String,p:String,b:String) {{ prefix + m + p }}))
}}"#
    );
    let peer = client(addr, b"GET /a?q=b HTTP/1.1\r\nHost: localhost\r\n\r\n");
    assert_eq!(run(&probe, json!({"listen":[addr]})), "Ok(())\n");
    assert!(peer.join().unwrap().ends_with("requested GET/a?q=b"));
    let peer = client(addr, b"DELETE / HTTP/1.1\r\nHost: localhost\r\n\r\n");
    assert!(run(&probe, json!({"listen":[addr]})).starts_with("Err("));
    assert!(peer.join().unwrap().starts_with("HTTP/1.1 405 "));
}

#[test]
fn http_server_requires_separate_loopback_authority_and_observes_timeout() {
    let addr = free_loopback();
    let src = format!(
        r#"
fn echo(m:String,p:String,b:String) -> String {{ b }}
async fn main() effects {{ Network,Async,Console }} {{
    println(await Task.timeout(10,Http.serve_once("{addr}",echo)))
}}"#
    );
    let direct = src
        .replace("Task.timeout(10,Http.serve_once", "Http.serve_once")
        .replace("echo)))", "echo))");
    assert_eq!(
        run(&direct, json!({"network":[addr]})),
        "Err(permission denied: Http.serve_once)\n"
    );
    assert_eq!(
        run(
            &direct.replace(&addr.to_string(), "0.0.0.0:80"),
            json!({"listen":["0.0.0.0:80"]})
        ),
        "Err(permission denied: Http.serve_once)\n"
    );
    assert_eq!(run(&src, json!({"listen":[addr]})), "Err(timeout)\n");
    let _listener = TcpListener::bind(addr).unwrap();
}

#[test]
fn https_verifies_both_trust_chain_and_hostname_before_sending() {
    use tokio_rustls::rustls::{
        self, ServerConfig, ServerConnection, StreamOwned, pki_types::PrivatePkcs8KeyDer,
    };
    let rcgen::CertifiedKey { cert, signing_key } =
        rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
    let config = std::sync::Arc::new(
        ServerConfig::builder_with_provider(rustls::crypto::aws_lc_rs::default_provider().into())
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(
                vec![cert.der().clone()],
                PrivatePkcs8KeyDer::from(signing_key.serialize_der()).into(),
            )
            .unwrap(),
    );
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = server.local_addr().unwrap();
    let worker = thread::spawn(move || {
        for index in 0..3 {
            let (socket, _) = server.accept().unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut stream =
                StreamOwned::new(ServerConnection::new(config.clone()).unwrap(), socket);
            let mut data = [0; 512];
            let n = stream.read(&mut data);
            if index < 2 {
                assert!(!matches!(n,Ok(len) if len > 0));
                continue;
            }
            let mut end = n.unwrap();
            while !data[..end].ends_with(b"\r\n\r\n") {
                let count = stream.read(&mut data[end..]).unwrap();
                assert!(count > 0);
                end += count;
            }
            let request = std::str::from_utf8(&data[..end]).unwrap();
            assert!(request.starts_with("GET /echo HTTP/1.1"));
            assert!(
                request
                    .to_lowercase()
                    .contains(&format!("host: localhost:{}", addr.port()))
            );
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok")
                .unwrap();
            stream.flush().unwrap();
        }
    });
    let get = |name: &str, grant: Value| {
        let src = format!(
            r#"async fn main() effects {{ Console,Async,Network }} {{
            println(await Https.get("{name}", "{addr}", "/echo"))
        }}"#
        );
        run(&src, grant)
    };
    let grant = |name: &str| json!({"network":[addr],"tls":[{"address":addr,"name":name,"ca_der":cert.der().as_ref()}]});
    assert_eq!(
        get("localhost", json!({"network":[addr]})),
        "Err(permission denied: Https.get)\n"
    );
    assert_eq!(
        get("localhost", grant("wrong.test")),
        "Err(permission denied: Https.get)\n"
    );
    assert!(
        get(
            "localhost",
            json!({"network":[addr],"tls":[{"address":addr,"name":"localhost"}]})
        )
        .starts_with("Err(")
    );
    assert!(get("wrong.test", grant("wrong.test")).starts_with("Err("));
    assert_eq!(get("localhost", grant("localhost")), "Ok(ok)\n");
    worker.join().unwrap();
}

#[test]
fn selecting_a_trap_preserves_the_error_without_waiting_on_an_empty_queue() {
    let p = parse(
        r#"
async fn fail() -> Result[Option[String],String] effects { Async } { assert false; Ok(None) }
async fn main() -> Result[Unit,String] effects { Async } {
  let q = (await Channel.new(1))?
  let _ = await Task.timeout(1000,Task.select(Channel.recv(q),fail(),Channel.recv(q)))
  Ok(())
}"#,
    )
    .unwrap();
    assert_eq!(
        check(&p).unwrap().run(&mut vec![]).unwrap_err().code,
        "SHK-R003"
    );
}

#[test]
fn cancelling_a_pure_http_handler_stops_vm_execution_and_restores_the_caller() {
    let addr = free_loopback();
    let src = format!(
        r#"
fn wait(m: String,p: String,b: String) -> String {{ while true {{}}; "" }}
async fn main() effects {{ Network,Async,Console }} {{
    println(await Task.timeout(200,Http.serve_once("{addr}",wait)))
    println(42)
}}"#
    );
    let peer = client(addr, b"GET / HTTP/1.1\r\nHost: localhost\r\n\r\n");
    assert_eq!(run(&src, json!({"listen":[addr]})), "Err(timeout)\n42\n");
    let response = peer.join().unwrap();
    assert!(!response.starts_with("HTTP/1.1 200"));
}
