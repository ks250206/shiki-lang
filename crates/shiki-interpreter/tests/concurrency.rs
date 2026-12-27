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
        "Some(\"A\")\nSome(\"B\")\nNone\n"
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
  println((await Channel.new(-1)).is_err())
  println((await Channel.select([])).is_err())
  Ok(())
}"#;
    assert_eq!(
        run(source, json!({})),
        "Err(\"timeout\")\nOk((0, Some(\"second\")))\nOk((0, Some(\"first\")))\nErr(\"timeout\")\nOk((1, None))\nErr(\"channel closed\")\ntrue\ntrue\n"
    );
}

/// A channel of capacity 0 (ADR 0181). The CLI attaches `try_send` and
/// `try_recv`: `rendezvous.shiki` covers them.
#[test]
fn a_rendezvous_channel_hands_over_without_storing() {
    let source = r#"
async fn put(c: Channel[Int], ms: Int, v: Int) -> Result[Unit,String] effects { Async, Clock } {
  (await Task.sleep(ms))?
  await Channel.send(c, v)
}
async fn get(c: Channel[Int], ms: Int) -> Result[Option[Int],String] effects { Async, Clock } {
  (await Task.sleep(ms))?
  await Channel.recv(c)
}
async fn choose(a: Channel[Int], b: Channel[Int], ms: Int) -> Result[(Int, Option[Int]),String] effects { Async, Clock } {
  (await Task.sleep(ms))?
  await Channel.select([a, b])
}
async fn end(c: Channel[Int], ms: Int) -> Result[Unit,String] effects { Async, Clock } {
  (await Task.sleep(ms))?
  await Channel.close(c)
}
async fn main() -> Result[Unit,String] effects { Async, Clock, Console } {
  println(await Channel.new(-1))
  println(await Channel.new(1025))
  println(await Semaphore.new(0))
  let a = (await Channel.new[Int](0))?
  let b = (await Channel.new[Int](0))?
  println(await Task.zip(put(a, 0, 1), get(a, 30)))
  println(await Task.zip(put(a, 30, 2), get(a, 0)))
  println(await Task.zip(put(b, 0, 3), choose(a, b, 30)))
  println(await Task.zip(put(b, 30, 4), choose(a, b, 0)))
  println(await Task.timeout(20, Channel.send(a, 5)))
  println(await Task.timeout(20, choose(a, b, 0)))
  println(await Task.zip(put(a, 0, 6), put(b, 0, 7), choose(a, b, 30), choose(a, b, 60)))
  println(await Task.join(put(a, 0, 8), put(b, 0, 9)))
  println(await Task.join(get(a, 0), get(b, 0)))
  println(await Task.zip(put(a, 0, 10), end(a, 30)))
  println(await Task.zip(choose(b, b, 0), end(b, 30)))
  println(await Channel.recv(a))
  Ok(())
}"#;
    let deadlock = r#"Err("deadlock: every task is waiting on a channel or lock")"#;
    assert_eq!(
        run(source, json!({})),
        format!(
            r#"Err("expected a capacity of 0..1024")
Err("expected a capacity of 0..1024")
Err("expected a capacity of 1..1024")
(Ok(()), Ok(Some(1)))
(Ok(()), Ok(Some(2)))
(Ok(()), Ok((1, Some(3))))
(Ok(()), Ok((1, Some(4))))
Err("timeout")
Err("timeout")
(Ok(()), Ok(()), Ok((0, Some(6))), Ok((1, Some(7))))
[{deadlock}, {deadlock}]
[{deadlock}, {deadlock}]
(Err("channel closed"), Ok(()))
(Ok((0, None)), Ok(()))
Ok(None)
"#
        )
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
        "Err(\"timeout\")\n(1, 42)\nOk(Ok(42))\nErr(\"timeout\")\nOk(Ok(42))\n"
    );
}

/// ADR 0462: a branch that ends without a wait wins over all later ones, even
/// when more threads want to run than the machine has processors.
#[test]
fn select_prefers_the_first_branch_that_never_waits_under_load() {
    let source = include_str!("../../shiki-cli/tests/fixtures/native_async/select_order.shiki");
    let stop = std::sync::atomic::AtomicBool::new(false);
    let busy = 2 * thread::available_parallelism().map_or(4, usize::from);
    thread::scope(|scope| {
        for _ in 0..busy {
            scope.spawn(|| {
                while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                    std::hint::spin_loop();
                }
            });
        }
        let runs: Vec<_> = (0..4)
            .map(|_| scope.spawn(|| run(source, json!({}))))
            .collect();
        let outputs: Vec<_> = runs.into_iter().map(|run| run.join()).collect();
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        for output in outputs {
            assert_eq!(
                output.unwrap(),
                "[0, 0, 0, 0, 0, 40]\nbranch 0\n(0, 0)\n(0, 0)\n"
            );
        }
    });
}

/// ADR 0462: a branch that neither ends nor waits does not keep the later ones
/// from running.
#[test]
fn select_passes_an_endless_loop() {
    let source = r#"
async fn spin() -> Int effects { Async } { while true {}; 0 }
async fn grow() -> Int effects { Async } { let mut n = 0; while n >= 0 { n = (n + 1) % 7 }; n }
async fn done(n: Int) -> Int effects { Async } { n }
async fn stuck() -> Int effects { Async } { (await Task.join(done(0), spin())).len() }
async fn main() effects { Async, Console } {
  println(await Task.select(spin(), grow(), done(2)))
  println(await Task.select(stuck(), done(1)))
}"#;
    assert_eq!(run(source, json!({})), "(2, 2)\n(1, 1)\n");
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
        "[Ok(Ok(())), Ok(Ok(())), Ok(Ok(()))]\nOk(3)\nErr(\"atomic integer overflow\")\nOk(1)\nOk(false)\n"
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
        "Ok([\"127.0.0.1:9210\"])\n"
    );
    for grant in [
        json!({"network":["127.0.0.1:9210"]}),
        json!({"dns":["localhost"],"network":["127.0.0.1:9211"]}),
        json!({"dns":["localhost"],"network":["192.0.2.10:9210"]}),
    ] {
        assert_eq!(
            run(source, grant),
            "Err(\"permission denied: Dns.resolve\")\n"
        );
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
        "Err(\"timeout\")\ntrue\ntrue\nOk([7])\nOk([8])\nOk([])\ntrue\n"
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
        "Err(\"permission denied: Http.serve_once\")\n"
    );
    assert_eq!(
        run(
            &direct.replace(&addr.to_string(), "0.0.0.0:80"),
            json!({"listen":["0.0.0.0:80"]})
        ),
        "Err(\"permission denied: Http.serve_once\")\n"
    );
    assert_eq!(run(&src, json!({"listen":[addr]})), "Err(\"timeout\")\n");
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
        "Err(\"permission denied: Https.get\")\n"
    );
    assert_eq!(
        get("localhost", grant("wrong.test")),
        "Err(\"permission denied: Https.get\")\n"
    );
    assert!(
        get(
            "localhost",
            json!({"network":[addr],"tls":[{"address":addr,"name":"localhost"}]})
        )
        .starts_with("Err(")
    );
    assert!(get("wrong.test", grant("wrong.test")).starts_with("Err("));
    assert_eq!(get("localhost", grant("localhost")), "Ok(\"ok\")\n");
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
    assert_eq!(
        run(&src, json!({"listen":[addr]})),
        "Err(\"timeout\")\n42\n"
    );
    let response = peer.join().unwrap();
    assert!(!response.starts_with("HTTP/1.1 200"));
}

#[test]
fn typed_channels_move_records_and_enums_between_workers_and_select_in_order() {
    assert_eq!(
        run(
            include_str!("../../../examples/typed-channels.shiki"),
            json!({})
        ),
        "北\n21\n"
    );
    let src = r#"
        struct Reading { value: Int }
        enum Message { Sample(Reading), Finished }
        async fn put[T: Send](channel: Channel[T], value: T) -> Result[Unit, String] effects { Async } {
            await Channel.send(channel, value)
        }
        async fn main() -> Result[Unit,String] effects { Async, Console } {
            let a = (await Channel.new[Message](1))?
            let b = (await Channel.new[Message](1))?
            (await put(b, Sample(Reading { value: 19 })))?
            println(await Task.timeout(10, Channel.send(b, Finished)))
            let (index, item) = (await Channel.select([a,b]))?
            println(index)
            match item {
                Some(Sample(r)) => println(r.value),
                _ => println("bad")
            }
            (await put(a, Finished))?
            (await Channel.close(a))?
            println(await Channel.select([a,b]))
            println(await Channel.select([a,b]))
            println(await Channel.select[Message]([]))
            let record = (await Channel.new[Reading](1))?
            (await Channel.send(record, Reading { value: 17 }))?
            match (await Channel.recv(record))? {
                Some(r) => println(r.value),
                None => println("bad")
            }
            let q: Channel[String] = (await Channel.new(2))?
            let old: Channel = q
            (await Channel.send(old, "legacy"))?
            println(await Channel.recv(q))
            Ok(())
        }
    "#;
    assert_eq!(
        run(src, json!({})),
        "Err(\"timeout\")\n1\n19\nOk((0, Some(Finished)))\nOk((0, None))\nErr(\"expected 1..32 channels\")\n17\nOk(Some(\"legacy\"))\n"
    );
}

#[test]
fn typed_mutex_serializes_updates_and_keeps_the_state_on_timeout() {
    let src = r#"
        struct Counter { total:Int }
        fn increment(c:Counter) -> (Counter,Unit) { (Counter {total:c.total+1}, ()) }
        fn hang(c:Counter) -> (Counter,Unit) { while true {}; (Counter {total:0}, ()) }
        async fn main() -> Result[Unit,String] effects { Async, Console } {
            let m:Mutex[Counter] = (await Mutex.new(Counter {total:1}))?
            let step = 4
            println(await Task.join(Mutex.with(m, increment), Mutex.with(m, increment),
                Mutex.with(m, fn(c:Counter) { (Counter {total:c.total+step}, ()) })))
            println(await Task.timeout(12, Mutex.with(m,hang)))
            println(await Task.timeout(1000, Mutex.with(m,fn(c:Counter) { (c, c.total) })))
            Ok(())
        }
    "#;
    assert_eq!(
        run(src, json!({})),
        "[Ok(()), Ok(()), Ok(())]\nErr(\"timeout\")\nOk(Ok(7))\n"
    );
}

#[test]
fn boolean_and_float_atomics_use_exact_values() {
    let src = r#"
        async fn main() -> Result[Unit,String] effects { Async, Console } {
            let b: Atomic[Bool] = (await Atomic.new(false))?
            println(await Atomic.load(b))
            println(await Atomic.compare_exchange(b,false,true))
            println(await Atomic.load(b))
            (await Atomic.store(b,false))?
            println(await Atomic.compare_exchange(b,true,false))
            let n:Atomic[F64] = (await Atomic.new[F64](0.0))?
            println(await Atomic.compare_exchange(n,-0.0,2.5))
            (await Atomic.store(n,3.25))?
            println(await Atomic.compare_exchange(n,3.25,4.75))
            println(await Atomic.load(n))
            let count:Atomic = (await Atomic.new[Int](7))?
            (await Atomic.store(count,9))?
            println(await Atomic.fetch_add(count,2))
            Ok(())
        }
    "#;
    assert_eq!(
        run(src, json!({})),
        "Ok(false)\nOk(true)\nOk(true)\nOk(false)\nOk(false)\nOk(true)\nOk(4.75)\nOk(9)\n"
    );
}

#[test]
fn shared_storage_rejects_recursive_ownership_but_releases_drained_edges() {
    let src = r#"
        struct Link { destination: Channel[Link] }
        struct Cell { child: Option[Mutex[Cell]] }
        async fn main() -> Result[Unit,String] effects { Async, Console } {
            let a = (await Channel.new[Link](2))?
            let b = (await Channel.new[Link](2))?
            println(await Channel.send(a, Link { destination:a }))
            (await Channel.send(a, Link { destination:b }))?
            (await Channel.send(a, Link { destination:b }))?
            let _ = (await Channel.recv(a))?
            println(await Channel.send(b, Link { destination:a }))
            let _ = (await Channel.recv(a))?
            println(await Channel.send(b, Link { destination:a }))
            let m = (await Mutex.new(Cell { child:None }))?
            println(await Mutex.with(m, fn(c:Cell) { (Cell { child:Some(m) }, ()) }))
            println(await Mutex.with(m, fn(c:Cell) { (c, c.child.is_none()) }))
            Ok(())
        }
    "#;
    assert_eq!(
        run(src, json!({})),
        "Err(\"cyclic resource ownership\")\nErr(\"cyclic resource ownership\")\nOk(())\nErr(\"cyclic resource ownership\")\nOk(true)\n"
    );
}

#[test]
fn channel_ownership_depth_is_bounded_even_when_constructed_iteratively() {
    let src = r#"
        struct Link { next:Channel[Link] }
        async fn main() -> Result[Unit,String] effects { Async, Console } {
            let mut prior = (await Channel.new[Link](1))?
            for i in 0..<100 {
                let q = (await Channel.new[Link](1))?
                let r = await Channel.send(q, Link { next:prior })
                if r.is_err() {
                    println(r)
                    break
                }
                prior = q
            }
            Ok(())
        }
    "#;
    assert_eq!(
        run(src, json!({})),
        "Err(\"resource ownership is too deep\")\n"
    );
}

#[test]
fn concurrent_cross_sends_cannot_create_a_cycle() {
    let src = r#"
        struct Link { destination: Channel[Link] }
        async fn main() -> Result[Unit,String] effects { Async, Console } {
            let a = (await Channel.new[Link](1))?
            let b = (await Channel.new[Link](1))?
            let outcomes = await Task.join(
                Channel.send(a, Link { destination:b }),
                Channel.send(b, Link { destination:a })
            )
            println(outcomes[0].is_err() != outcomes[1].is_err())
            Ok(())
        }
    "#;
    assert_eq!(run(src, json!({})), "true\n");
}

#[test]
fn typed_storage_bounds_nested_messages_and_preserves_prior_state_on_error() {
    let src = r#"
        struct Notice { text:String }
        async fn main() -> Result[Unit,String] effects { Async, Console } {
            let text = "PAYLOAD"
            let q = (await Channel.new[Notice](2))?
            println(await Channel.send(q, Notice { text:text }))
            let m = (await Mutex.new("prior"))?
            println(await Mutex.with(m, fn(v:String){(text + "!", ())}))
            println(await Mutex.with(m, fn(v:String){(v,v)}))
            let legacy = (await Channel.new(1))?
            println(await Channel.send(legacy,text))
            Ok(())
        }
    "#
    .replace("PAYLOAD", &"x".repeat(65536));
    assert_eq!(
        run(&src, json!({})),
        "Err(\"message exceeds 64 KiB\")\nErr(\"message exceeds 64 KiB\")\nOk(\"prior\")\nOk(())\n"
    );
}

#[test]
fn waits_report_a_deadlock_when_no_task_can_progress() {
    // ADR 0136: no task can send, so every receiver fails at once instead
    // of waiting for the 10-second limit.
    let source = r#"
async fn take(c: Channel[Int]) -> Result[Option[Int], String] effects { Async } {
  await Channel.recv(c)
}

async fn main() -> Result[Unit, String] effects { Async, Console } {
  let a = (await Channel.new[Int](1))?
  let b = (await Channel.new[Int](1))?
  println(await Channel.recv(a))
  println(await Task.join(take(a), take(b)))
  (await Channel.send(a, 1))?
  println(await Task.join(take(a), take(b)))
  Ok(())
}
"#;
    let start = Instant::now();
    let deadlock = "Err(\"deadlock: every task is waiting on a channel or lock\")";
    assert_eq!(
        run(source, json!({})),
        format!("{deadlock}\n[{deadlock}, {deadlock}]\n[Ok(Some(1)), {deadlock}]\n")
    );
    assert!(start.elapsed() < Duration::from_secs(5));
}

#[test]
fn sleeping_and_timed_waits_are_not_deadlocks() {
    // ADR 0136: a task in Task.sleep, or a wait under Task.timeout, will
    // continue on its own, so the tasks waiting for it are not deadlocked.
    // A lock held across a receive that nobody can satisfy still is.
    let source = r#"
async fn take(c: Channel[Int]) -> Result[Option[Int], String] effects { Async } {
  await Channel.recv(c)
}

async fn late(c: Channel[Int]) -> Result[Option[Int], String] effects { Async, Clock } {
  (await Task.sleep(400))?
  (await Channel.send(c, 1))?
  Ok(None)
}

async fn relay(a: Channel[Int], b: Channel[Int]) -> Result[Option[Int], String] effects { Async } {
  let waited = await Task.timeout(400, Channel.recv(a))
  (await Channel.send(b, 7))?
  Ok(Some(match waited { Ok(_) => 0, Err(_) => -1 }))
}

async fn done() -> Result[Option[Int], String] effects { Async } {
  Ok(Some(0))
}

async fn hold(m: Mutex, c: Channel[Int]) -> Result[Result[Option[Int], String], String] effects { Async } {
  await Mutex.with(m, take(c))
}

async fn lock(m: Mutex) -> Result[Result[Option[Int], String], String] effects { Async, Clock } {
  let _ = await Task.sleep(50)
  await Mutex.with(m, done())
}

async fn main() -> Result[Unit, String] effects { Async, Clock, Console } {
  let a = (await Channel.new[Int](1))?
  let b = (await Channel.new[Int](1))?
  println(await Task.join(late(a), take(a)))
  println(await Task.join(relay(a, b), take(b)))
  let m = (await Mutex.new())?
  println(await Task.join(hold(m, a), lock(m)))
  Ok(())
}
"#;
    let start = Instant::now();
    let output = run(source, json!({}));
    let (waits, locked) = output.split_at(output.find("\n[Ok(Err").unwrap() + 1);
    assert_eq!(
        waits,
        "[Ok(None), Ok(Some(1))]\n[Ok(Some(-1)), Ok(Some(7))]\n"
    );
    // Every waiter of a deadlock may report it, so the lock waiter either
    // reports too or takes the lock after the receiver gives up.
    assert!(
        locked.starts_with("[Ok(Err(\"deadlock: every task is waiting on a channel or lock\")), "),
        "{output}"
    );
    assert!(start.elapsed() < Duration::from_secs(5));
}

#[test]
fn once_initializes_once_and_handles_failure_cancellation_and_reentry() {
    let source = include_str!("../../shiki-cli/tests/fixtures/native_sync/once.shiki");
    assert_eq!(
        run(source, json!({})),
        r#"init start
init done
[Ok(100), Ok(100), Ok(100), Ok(100), Ok(100), Ok(100), Ok(100), Ok(100)]
Ok(1)
(Err("first"), Ok(42))
Ok(2)
cancel first
cancel retry
(Err("timeout"), Ok(77))
Ok(2)
(Ok(41), Err("timeout"))
Ok(41)
Ok(1)
(1, Ok(9))
Ok(600)
Ok(105)
Ok(105)
Ok(1)
65535
Err("message exceeds 64 KiB")
Ok("ok")
Ok(2)
Ok(11)
Ok(11)
Ok(1)
Ok(22)
Ok(22)
Ok(1)
Ok(8)
Ok(8)
Ok(1)
Ok(1)
(0, Err("once: re-entrant initialization"))
Err("once: re-entrant initialization")
Ok(88)
(Err("deadlock: every task is waiting on a channel or lock"), Err("deadlock: every task is waiting on a channel or lock"))
Err("once: re-entrant initialization")
Ok(88)
"#
    );
}

#[test]
fn the_policy_timeout_raises_the_sleep_limit() {
    let source = r#"
async fn main() effects { Async, Clock, Console } {
  println(await Task.sleep(10001))
  println(await Task.sleep(20001))
  println(await Task.sleep(-1))
}
"#;
    assert_eq!(
        run(source, json!({})),
        "Err(\"duration exceeds 10 seconds; raise timeout_ms in the policy\")\n\
         Err(\"duration exceeds 10 seconds; raise timeout_ms in the policy\")\n\
         Err(\"negative duration\")\n"
    );
    // A lower timeout_ms keeps the 10-second floor; a higher one raises it.
    let raised = source.replace("Task.sleep(10001)", "Task.sleep(0)");
    assert_eq!(
        run(&raised, json!({"timeout_ms": 20000})),
        "Ok(())\nErr(\"duration exceeds 20 seconds; raise timeout_ms in the policy\")\n\
         Err(\"negative duration\")\n"
    );
}
