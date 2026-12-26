use serde_json::{Value, json};
use shiki_interpreter::{Policy, check};
use shiki_syntax::load;
use std::{fs, net::TcpListener};

fn run(src: &str, policy: &Policy) -> String {
    let p = load(src, |_, _| Err(std::io::ErrorKind::NotFound.into())).unwrap();
    let mut out = vec![];
    check(&p).unwrap().run_with(&mut out, policy).unwrap();
    String::from_utf8(out).unwrap()
}

fn address() -> String {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .to_string()
}

fn grants(addr: &str) -> Value {
    json!({"listen":[addr],"network":[addr]})
}

#[test]
fn route_and_middleware_without_network() {
    assert_eq!(
        run(
            include_str!("../../../examples/http.shiki"),
            &Policy::default()
        ),
        "404\nOk(\"{\\\"error\\\":\\\"missing\\\"}\")\n"
    );
}

fn exercise(is_tls: bool, explicit_clients: bool) {
    let addr = address();
    let mut rules = grants(&addr);
    let bind = if explicit_clients {
        let bind = addr.replace("127.0.0.1", "0.0.0.0");
        rules["listen"] = json!([bind]);
        rules["http_clients"] = json!([{"address":bind,"allow":["127.0.0.1/32"]}]);
        bind
    } else {
        addr.clone()
    };
    let dir = tempfile::tempdir().unwrap();
    if is_tls {
        let cert = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
        fs::write(dir.path().join("cert.der"), cert.cert.der()).unwrap();
        fs::write(dir.path().join("key.der"), cert.signing_key.serialize_der()).unwrap();
        rules["tls"] =
            json!([{"address":addr,"name":"localhost","ca_der":cert.cert.der().as_ref()}]);
        rules["tls_listen"] = json!([{"address":bind,"certificate":"cert.der","key":"key.der"}]);
    }
    let file = dir.path().join("policy.json");
    fs::write(&file, rules.to_string()).unwrap();
    let policy = Policy::load(file.to_str().unwrap()).unwrap();
    let src=r#"
import std.http
import std.web

fn handle(req: http.Request) -> http.Response {
  assert req.method == "PATCH" && req.path == "/samples?q=1"
  assert http.header_values(req.headers, "X-Count") == ["a", "b"]
  http.Response { status: 422, headers: [("x-reason", "one"), ("x-reason", "two")], body: req.body }
}

async fn server_task(s: HttpServer) -> Result[Unit, String] effects { Async, Network } {
  await web.serve(s, handle, 3)
}

async fn send(client: HttpClient, n: Int) -> Result[Unit, String] effects { Async, Network } {
  let input = http.Request { method: "PATCH", path: "/samples?q=1", headers: [("X-count","a"),("x-count","b")], body: [n,0,255] }
  let response = (await web.send(client, input))?
  assert response.status == 422 && response.body == input.body
  assert http.header_values(response.headers, "X-Reason") == ["one","two"]
  Ok(())
}

async fn client() -> Result[Unit, String] effects { Async, Network } {
  let c = (await OPEN)?
  assert (await Http.protocol(c))? == "PROTOCOL"
  let responses = await Task.join(send(c,10),send(c,20))
  assert responses[0].is_ok() && responses[1].is_ok()
  (await send(c, 30))?
  (await Http.disconnect(c))?
  assert (await send(c, 40)).is_err()
  Ok(())
}

async fn main() effects { Async, Network, Console } {
  let listening = await LISTEN("BIND")
  match listening {
    Err(message) => println(message),
    Ok(server) => {
      let pair = await Task.join(server_task(server), client())
      println(pair)
      println(await Http.close(server))
      assert (await Http.accept(server)).is_err()
    },
  }
}
"#.replace("OPEN",if is_tls {r#"Http2.connect("localhost","ADDR")"#}else{r#"Http.connect("ADDR")"#})
.replace("BIND",&bind).replace("LISTEN",if is_tls {"Https.listen"}else{"Http.listen"})
.replace("PROTOCOL",if is_tls {"HTTP/2"}else{"HTTP/1.1"}).replace("ADDR",&addr);
    assert_eq!(run(&src, &policy), "[Ok(()), Ok(())]\nOk(())\n");
    TcpListener::bind(addr).unwrap();
}

#[test]
fn keep_alive_and_repeated_headers() {
    exercise(false, false);
}
#[test]
fn tls_termination_http2_and_multiplexing() {
    exercise(true, false);
}

#[test]
fn grants_are_independent_and_http_callbacks_require_network() {
    let addr = address();
    let src = r#"async fn main() effects { Async, Network, Console } {
      println((await Https.listen("ADDR")).is_err())
      println((await Https.connect("localhost","ADDR")).is_err())
      println((await Http.listen("0.0.0.0:9999")).is_err())
      println((await Http.listen("127.0.0.1:0")).is_err())
    }"#
    .replace("ADDR", &addr);
    let policy = serde_json::from_value(grants(&addr)).unwrap();
    assert_eq!(run(&src, &policy), "true\ntrue\ntrue\ntrue\n");
    let p = shiki_syntax::parse(
        "async fn main() effects { Async } { let _ = await Http.listen(\"127.0.0.1:9999\") }",
    )
    .unwrap();
    assert_eq!(check(&p).err().unwrap().code, "SHK-E001");
}

#[test]
fn invalid_response_can_be_corrected_but_not_sent_twice() {
    let addr = address();
    let src = r#"
    import std.http
    import std.web
    async fn server(s: HttpServer) -> Result[Unit,String] effects { Async, Network } {
      let req = (await web.accept(s))?.ok_or("idle")?
      assert (await Http.respond(req.exchange, 600, [], [])).is_err()
      assert (await Http.respond(req.exchange, 204, [], [1])).is_err()
      assert (await Http.respond(req.exchange, 200, [("Content-Length","5")], [])).is_err()
      assert (await Http.respond(req.exchange, 200, [("x","a\nb")], [])).is_err()
      assert (await Http.respond(req.exchange, 200, [], [256])).is_err()
      (await Http.respond(req.exchange, 404, [], [255]))?
      assert (await Http.respond(req.exchange, 200, [], [])).is_err()
      Ok(())
    }
    async fn client() -> Result[Unit,String] effects { Async, Network } {
      let reply = (await web.request("ADDR", http.request("GET","/")))?
      assert reply.status == 404 && reply.body == [255]
      Ok(())
    }
    async fn main() -> Result[Unit, String] effects { Async, Network, Console } {
      let s = (await Http.listen("ADDR"))?
      assert (await Task.timeout(5, Http.accept(s))).is_err()
      println(await Task.join(server(s),client()))
      await Http.close(s)
    }"#
    .replace("ADDR", &addr);
    assert_eq!(
        run(&src, &serde_json::from_value(grants(&addr)).unwrap()),
        "[Ok(()), Ok(())]\n"
    );
}

// Every peer accepts exactly one connection. A reconnect for each operation
// or a leaked socket cannot make these round trips pass.
fn stream_case(body: &str, peer: impl FnOnce(std::net::TcpStream) + Send + 'static) -> String {
    stream_case_with_timeout(1500, body, peer)
}

fn stream_case_with_timeout(
    timeout_ms: u32,
    body: &str,
    peer: impl FnOnce(std::net::TcpStream) + Send + 'static,
) -> String {
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = server.local_addr().unwrap();
    let worker = std::thread::spawn(move || {
        let socket = server.accept().unwrap().0;
        socket
            .set_read_timeout(Some(std::time::Duration::from_secs(3)))
            .unwrap();
        peer(socket)
    });
    let src = format!(
        r#"
        async fn main() -> Result[Unit,String] effects {{ Async, Network, Console }} {{
            let addr = "{addr}"
            {body}
            Ok(())
        }}
    "#
    );
    let policy = serde_json::from_value(
        json!({"network":[addr], "receive_limit": 32, "timeout_ms": timeout_ms}),
    )
    .unwrap();
    let output = run(&src, &policy);
    worker.join().unwrap();
    output
}

#[test]
fn tcp_round_trips_share_one_utf8_and_byte_cursor() {
    use std::io::{Read, Write};
    let output = stream_case(
        r#"
        let s = (await Tcp.connect(addr))?
        defer { let _ = await Tcp.close(s) }
        assert (await Tcp.chunks(s,0)).is_err()
        assert (await Tcp.recv(s,33)).is_err()
        assert (await Tcp.send(s, [256])).is_err()
        let chunks: TcpChunks = (await Tcp.chunks(s,1))?
        (await Tcp.send(s, "式"))?
        assert (await Tcp.recv_text(s,1)).is_err()
        println(await Tcp.recv_text(s,4))
        (await Tcp.send(s,[0,255]))?
        println(await Tcp.next(chunks))
        println(await Tcp.recv(s,1))
        (await Tcp.send_text(s,"x"))?
        assert (await Tcp.recv_text(s,1)).is_err()
        println(await Tcp.next(chunks))
        println(await Tcp.recv_binary(s))
        println(await Tcp.next(chunks))
        println(await Tcp.next(chunks))
        (await Tcp.close(s))?
        assert (await Tcp.next(chunks)).is_err()
    "#,
        |mut socket| {
            let mut request = [0u8; 3];
            socket.read_exact(&mut request).unwrap();
            assert_eq!(&request, "式".as_bytes());
            socket.write_all("🍵".as_bytes()).unwrap();
            socket.read_exact(&mut request[..2]).unwrap();
            assert_eq!(&request[..2], &[0, 255]);
            socket.write_all(&[255, 0]).unwrap();
            socket.read_exact(&mut request[..1]).unwrap();
            assert_eq!(request[0], b'x');
            socket.write_all("é".as_bytes()).unwrap();
        },
    );
    assert_eq!(
        output,
        "Ok(Some(\"🍵\"))\nOk(Some([255]))\nOk(Some([0]))\nOk(Some([195]))\nOk(Some([169]))\nOk(None)\nOk(None)\n"
    );
}

#[test]
fn websocket_iterator_observes_frames_and_stable_eof() {
    use tokio_tungstenite::tungstenite::{Message, accept};
    let output = stream_case(
        r#"
        let ws = (await WebSocket.connect(addr, "/"))?
        let frames: WebSocketMessages = (await WebSocket.messages(ws))?
        assert (await WebSocket.send(ws, [-1])).is_err()
        (await WebSocket.send(ws, "é"))?
        println(await WebSocket.next(frames))
        (await WebSocket.send(ws, [0,255]))?
        println(await WebSocket.next(frames))
        (await WebSocket.send_text(ws, "last"))?
        println(await WebSocket.recv_text(ws))
        println(await WebSocket.next(frames))
        println(await WebSocket.next(frames))
        assert (await WebSocket.send(ws, "closed")).is_err()
        (await WebSocket.close(ws))?
    "#,
        |socket| {
            let mut ws = accept(socket).unwrap();
            for expected in [
                Message::text("é"),
                Message::binary(vec![0, 255]),
                Message::text("last"),
            ] {
                assert_eq!(ws.read().unwrap(), expected);
                ws.send(expected).unwrap();
            }
            ws.close(None).unwrap();
            let _ = ws.read();
        },
    );
    assert_eq!(
        output,
        "Ok(Some((\"text\", [195, 169])))\nOk(Some((\"binary\", [0, 255])))\nOk(Some(\"last\"))\nOk(None)\nOk(None)\n"
    );
}

fn expect_disconnect(mut socket: std::net::TcpStream) {
    use std::io::{ErrorKind, Read};
    match socket.read(&mut [0; 1]) {
        Ok(0) => (),
        Err(e)
            if matches!(
                e.kind(),
                ErrorKind::ConnectionReset | ErrorKind::ConnectionAborted
            ) => {}
        result => panic!("peer did not observe disconnect: {result:?}"),
    }
}

#[test]
fn iterator_timeout_closes_every_alias_and_the_remote_socket() {
    let output = stream_case(
        r#"
        let s = (await Tcp.connect(addr))?
        let chunks = (await Tcp.chunks(s,1))?
        println(await Task.timeout(50,Tcp.next(chunks)))
        println(await Tcp.send(s,"after"))
        println(await Tcp.next(chunks))
    "#,
        expect_disconnect,
    );
    assert_eq!(
        output,
        "Err(\"timeout\")\nErr(\"stream closed\")\nErr(\"stream closed\")\n"
    );
    let output = stream_case(
        r#"
        let s = (await WebSocket.connect(addr,"/"))?
        let frames = (await WebSocket.messages(s))?
        println(await Task.timeout(50,WebSocket.next(frames)))
        println(await WebSocket.send(s,"after"))
        println(await WebSocket.next(frames))
    "#,
        |socket| {
            let socket = tokio_tungstenite::tungstenite::accept(socket).unwrap();
            expect_disconnect(socket.into_inner());
        },
    );
    assert_eq!(
        output,
        "Err(\"timeout\")\nErr(\"WebSocket closed\")\nErr(\"WebSocket closed\")\n"
    );
}

#[test]
fn selecting_busy_receiver_cancels_and_closes_the_blocked_iterator() {
    let output = stream_case(
        r#"
        let s = (await Tcp.connect(addr))?
        let chunks = (await Tcp.chunks(s,1))?
        println(await Task.select(Tcp.next(chunks), Tcp.next(chunks)))
        println(await Tcp.recv(s))
    "#,
        expect_disconnect,
    );
    assert!(
        output.ends_with(", Err(\"TCP reader busy\"))\nErr(\"stream closed\")\n"),
        "{output}"
    );
    let output = stream_case(
        r#"
        let s = (await WebSocket.connect(addr,"/"))?
        let frames = (await WebSocket.messages(s))?
        println(await Task.select(WebSocket.next(frames), WebSocket.next(frames)))
        println(await WebSocket.recv(s))
    "#,
        |socket| {
            let socket = tokio_tungstenite::tungstenite::accept(socket).unwrap();
            expect_disconnect(socket.into_inner());
        },
    );
    assert!(
        output.ends_with(", Err(\"WebSocket busy\"))\nErr(\"WebSocket closed\")\n"),
        "{output}"
    );
}

#[test]
fn stream_calls_require_network_and_check_the_payload_and_cursor_type() {
    for (effects, call, code) in [
        ("Async", "Tcp.next(chunks)", "SHK-E001"),
        ("Async", "WebSocket.send(ws, [1])", "SHK-E001"),
        ("Async, Network", "WebSocket.next(chunks)", "SHK-T001"),
        ("Async, Network", "Tcp.send(s, true)", "SHK-T001"),
        ("Async, Network", "WebSocket.send(ws, [false])", "SHK-T001"),
    ] {
        let p = shiki_syntax::parse(&format!(
            "async fn use_socket(s: TcpStream, ws: WebSocket, chunks: TcpChunks) effects {{ {effects} }} {{ let _ = await {call} }}"
        )).unwrap();
        assert_eq!(check(&p).err().unwrap().code, code, "{call}");
    }
}

#[test]
fn http_clients_permits_an_explicit_listener_for_plain_and_tls() {
    exercise(false, true);
    exercise(true, true);
}

#[test]
fn http_clients_must_match_both_the_listener_and_the_incoming_address() {
    let addr = address();
    let bind = addr.replace("127.0.0.1", "0.0.0.0");
    let src = r#"async fn main() effects { Async, Network, Console } {
        println(await Http.listen("BIND"))
        println(await WebSocket.accept("BIND","/"))
    }"#
    .replace("BIND", &bind);
    for policy in [
        json!({"listen":[bind]}),
        json!({"http_clients":[{"address":bind,"allow":["127.0.0.0/8"]}]}),
        json!({"listen":[bind],"http_clients":[{"address":addr,"allow":["127.0.0.0/8"]}]}),
    ] {
        assert_eq!(
            run(&src, &serde_json::from_value(policy).unwrap()),
            "Err(\"permission denied: Http.listen\")\nErr(\"permission denied: WebSocket.accept\")\n"
        );
    }
    // The actual TCP peer is 127.0.0.1. Even a forged forwarding header
    // cannot make it match the configured documentation-only subnet.
    let policy = json!({
        "network":[addr],"listen":[bind],"timeout_ms":1500,
        "http_clients":[{"address":bind,"allow":["192.0.2.0/24"]}]
    });
    let src = r#"
        async fn main() -> Result[Unit,String] effects { Async, Network, Console } {
            let s = (await Http.listen("BIND"))?
            println(await WebSocket.accept("BIND","/"))
            let reply = await Http.request("ADDR","GET","/",[("X-Forwarded-For","192.0.2.10")],[])
            println(reply.is_err())
            println(await Task.timeout(50,Http.accept(s)))
            await Http.close(s)
        }
    "#
    .replace("BIND", &bind)
    .replace("ADDR", &addr);
    assert_eq!(
        run(&src, &serde_json::from_value(policy).unwrap()),
        "Err(\"permission denied: WebSocket.accept\")\ntrue\nErr(\"timeout\")\n"
    );
}

#[test]
fn one_shot_server_rejects_unlisted_clients_before_the_handler() {
    use std::time::{Duration, Instant};
    let addr = address();
    let client = addr.clone();
    let worker = std::thread::spawn(move || {
        let start = Instant::now();
        loop {
            if let Ok(socket) = std::net::TcpStream::connect(&client) {
                socket
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                expect_disconnect(socket);
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(3));
            std::thread::sleep(Duration::from_millis(3));
        }
    });
    let policy =
        json!({"listen":[addr],"http_clients":[{"address":addr,"allow":["2001:db8::/32"]}]});
    let source =
        include_str!("../../../examples/http-server.shiki").replace("127.0.0.1:8080", &addr);
    assert_eq!(
        run(&source, &serde_json::from_value(policy).unwrap()),
        "Err(\"permission denied: HTTP client\")\n"
    );
    worker.join().unwrap();
}

#[test]
fn malformed_empty_and_duplicate_client_grants_are_not_silently_widened() {
    let addr = "127.0.0.1:8080";
    let rule = json!({"address":addr,"allow":["192.0.2.0/24"]});
    for grants in [
        json!([rule, rule]),
        json!([{"address":addr,"allow":[]}]),
        json!([{"address":addr,"allow":["192.0.2.3/24"]}]),
        json!([{"address":addr,"allow":["127.0.0.1"]}]),
        json!([{"address":addr,"allow":["::/129"]}]),
        json!([{"address":"0.0.0.0:0","allow":["127.0.0.0/8"]}]),
    ] {
        assert!(
            serde_json::from_value::<Policy>(json!({"http_clients":grants})).is_err(),
            "{grants}"
        );
    }
}

#[test]
fn tcp_chapter_example_counts_multiple_chunks_until_eof() {
    use std::io::{Read, Write};
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = server.local_addr().unwrap();
    let worker = std::thread::spawn(move || {
        let mut socket = server.accept().unwrap().0;
        socket
            .set_read_timeout(Some(std::time::Duration::from_secs(3)))
            .unwrap();
        let request = b"GET / HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n";
        let mut buf = vec![0; request.len()];
        socket.read_exact(&mut buf).unwrap();
        assert_eq!(buf, request);
        let header = b"HTTP/1.1 200 OK\r\nContent-Length: 2049\r\n\r\n";
        socket.write_all(header).unwrap();
        socket.write_all(&[42; 2049]).unwrap();
        header.len() + 2049
    });
    let source = include_str!("../../../examples/tcp-chunks.shiki")
        .replace("127.0.0.1:8080", &addr.to_string());
    let policy = serde_json::from_value(json!({"network":[addr]})).unwrap();
    let output = run(&source, &policy);
    assert_eq!(output, format!("Ok({})\n", worker.join().unwrap()));
}

#[test]
fn incomplete_utf8_is_bounded_by_both_eof_and_the_host_deadline() {
    use std::io::Write;
    for eof in [false, true] {
        let output = stream_case_with_timeout(
            200,
            r#"
            let s = (await Tcp.connect(addr))?
            println((await Tcp.recv_text(s)).is_err())
            println(await Tcp.recv(s))
        "#,
            move |mut socket| {
                socket.write_all(&[0xf0, 0x9f]).unwrap();
                if eof {
                    socket.shutdown(std::net::Shutdown::Write).unwrap();
                }
                expect_disconnect(socket);
            },
        );
        assert_eq!(output, "true\nErr(\"stream closed\")\n");
    }
}

#[test]
fn async_handler_runs_under_the_serving_policy_and_returns_one_reply() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("message.txt"), "shiki").unwrap();
    for allow_file in [true, false] {
        let addr = address();
        let mut grant = grants(&addr);
        if allow_file {
            grant["read_root"] = json!(".");
        }
        let file = dir.path().join("policy.json");
        fs::write(&file, grant.to_string()).unwrap();
        let policy = Policy::load(file.to_str().unwrap()).unwrap();
        let src = r#"
import std.http
import std.web
import std.bytes

async fn handler(req: http.Request) -> Result[http.Response,String] effects { Async, FileSystem } {
  assert req.path == "/message"
  let value = (await Fs.read_text("message.txt"))?
  http.text(200, value)
}
async fn client() -> Result[Unit,String] effects { Async, Network, Console } {
  let response = (await web.request("ADDR",http.request("GET","/message")))?
  println((response.status,bytes.from_utf8(response.body)?))
  Ok(())
}
async fn main() -> Result[Unit,String] effects { Async, Console, Network, FileSystem } {
  let server = (await Http.listen("ADDR"))?
  assert (await web.serve_async(server,handler,-1)) == Err("invalid request count")
  let pair = await Task.join(web.serve_async(server,handler,1),client())
  println(pair)
  await Http.close(server)
}
"#
        .replace("ADDR", &addr);
        let expected = if allow_file {
            "(200, \"shiki\")\n[Ok(()), Ok(())]\n"
        } else {
            "(500, \"\")\n[Err(\"permission denied: Fs.read_text\"), Ok(())]\n"
        };
        assert_eq!(run(&src, &policy), expected);
    }
}

#[test]
fn async_callbacks_retain_residual_effects_and_require_await() {
    let source = r#"
import std.http
import std.web
async fn handler(req: http.Request) -> Result[http.Response,String] effects { Async, FileSystem } {
  http.text(200,(await Fs.read_text("item"))?)
}
async fn run(server: HttpServer) -> Result[Unit,String] effects { Async, Network } {
  await web.serve_async(server,handler,1)
}
"#;
    let reject = |src: &str, code: &str| {
        let program = load(src, |_, _| Err(std::io::ErrorKind::NotFound.into())).unwrap();
        let error = check(&program).err().expect("must reject invalid handler");
        assert_eq!(error.code, code, "{error:?}");
    };
    reject(source, "SHK-E001");
    reject(
        &source
            .replace("async fn handler", "fn handler")
            .replace("(await Fs.read_text(\"item\"))?", "\"local\""),
        "SHK-E002",
    );
    reject(
        "async fn call(f: async fn(Int) -> Int effects { Async }) -> Int effects { Async } { f(1) }",
        "SHK-E002",
    );
    reject(
        "async fn call(f: async fn(Int) -> Int effects { Async }) -> Int effects { Async } { let alias = f; alias(1) }",
        "SHK-E002",
    );
    reject(
        "async fn call(f: async fn(Int) -> Int effects { Async }) -> Int effects { Async } { await f(true) }",
        "SHK-T001",
    );
    reject(
        "fn use_sync(f: fn(Int) -> Int effects { Async }) -> Int effects { Async } { f(1) }\nasync fn call(f: async fn(Int) -> Int effects { Async }) -> Int effects { Async } { use_sync(f) }",
        "SHK-E002",
    );
    assert_eq!(
        shiki_syntax::parse("async fn call(f: async fn(Int) -> Int) effects { Async } {}")
            .err()
            .unwrap()
            .code,
        "SHK-E001"
    );
}

#[test]
fn forwarded_async_callbacks_keep_their_effect_row_and_cancellation_scope() {
    let source = r#"
async fn apply(f: async fn(Int) -> Int effects { Async | e }, x: Int) -> Int effects { Async | e } {
  await f(x)
}
async fn forward(f: async fn(Int) -> Int effects { Async | e }, x: Int) -> Int effects { Async | e } {
  await apply(f,x)
}
async fn delayed(x: Int) -> Int effects { Async, Clock } {
  let result = await Task.sleep(x)
  x + 1
}
async fn main() effects { Async, Clock, Console } {
  println(await forward(delayed,0))
  println(await Task.timeout(5,forward(delayed,1000)))
}
"#;
    assert_eq!(run(source, &Policy::default()), "1\nErr(\"timeout\")\n");
}

#[test]
fn async_closure_handlers_keep_shared_state_in_their_captures() {
    let addr = address();
    let policy = serde_json::from_value(grants(&addr)).unwrap();
    let src = r#"
import std.http
import std.web

struct Config { greeting: String }

async fn show(req: http.Request, params: Array[(String, String)]) -> Result[http.Response, String] effects { Async } {
  http.text(200, "item " + params[0].1)
}
async fn missing(req: http.Request) -> Result[http.Response, String] effects { Async } {
  Ok(http.empty(404))
}
async fn get(path: String) -> Result[Unit, String] effects { Async, Network, Console } {
  println(path + " " + (await web.request("ADDR", http.request("GET", path)))?.status.to_string())
  Ok(())
}
async fn main() -> Result[Unit, String] effects { Async, Console, Network } {
  let config = Config { greeting: "hello" }
  let hits = (await Atomic.new(0))?
  let seen: Mutex[Array[String]] = (await Mutex.new([]))?
  let items = async fn(req: http.Request) -> Result[http.Response, String] effects { Async } {
    await http.route_params_async(req, "GET", "/items/{id}", show, missing)
  }
  let handler = async fn(req: http.Request) -> Result[http.Response, String] effects { Async } {
    let _ = (await Atomic.fetch_add(hits, 1))?
    (await Mutex.with(seen, fn(paths: Array[String]) { (paths.push(req.path), ()) }))?
    if req.path == "/" { http.text(200, config.greeting) } else { await items(req) }
  }
  let server = (await Http.listen("ADDR"))?
  let served = await Task.join(
    web.serve_concurrent(server, handler, web.ServeOptions { count: 4, limit: 2, .. }),
    get("/"), get("/items/7"), get("/items/%zz"), get("/other"))
  (await Http.close(server))?
  println(served)
  println((await Atomic.load(hits))?)
  println((await Mutex.with(seen, fn(paths: Array[String]) { (paths, paths.sorted()) }))?)
  Ok(())
}
"#
    .replace("ADDR", &addr);
    // Task output appears in argument order (ADR 0166).
    assert_eq!(
        run(&src, &policy),
        "/ 200\n/items/7 200\n/items/%zz 400\n/other 404\n\
         [Ok(()), Ok(()), Ok(()), Ok(()), Ok(())]\n4\n\
         [\"/\", \"/items/%zz\", \"/items/7\", \"/other\"]\n"
    );
}

#[test]
fn parameter_routes_and_queries_preserve_order_and_decoding_boundaries() {
    let source = r#"
import std.http
fn hit(req: http.Request, params: Array[(String, String)]) -> http.Response {
  assert params == [("group","a+b"),("id","式/1")]
  http.empty(200)
}
fn miss(req: http.Request) -> http.Response { http.empty(404) }
fn exercise() -> Result[Bool,String] {
  let route = http.route_params("GET","/{group}/items/{id}",hit,miss)
  let req = http.request("GET","/a+b/items/%E5%BC%8F%2F1?tag=a+b&tag=%2B&k=a=b?&flag")
  assert route(req).status == 200
  assert http.query(req)? == [("tag","a b"),("tag","+"),("k","a=b?"),("flag","")]
  assert route(http.request("GET","/a/items/")).status == 404
  assert route(http.request("GET","/a/items/%q3")).status == 400
  assert route(http.request("POST",req.path)).status == 404
  assert http.path_params("/{id}/items/{id}",req).is_err()
  assert http.path_params("/{x",req).is_err()
  assert http.query(http.request("GET","/?x=%ef")).is_err()
  assert http.query(http.request("GET","/?x=%")).is_err()
  assert http.query(http.request("GET","/"))?.is_empty()
  Ok(true)
}
fn main() { assert exercise().unwrap_or(false) }
"#;
    assert_eq!(run(source, &Policy::default()), "");
}

#[test]
fn flat_async_routes_and_fallible_middleware_work_with_question_mark() {
    let source = r#"
import std.http

fn require_token(req: http.Request) -> Result[String, String] {
  match http.header(req.headers, "x-token") {
    Some(tok) => Ok(tok),
    None => Err("missing header"),
  }
}

async fn get_health(req: http.Request) -> Result[http.Response, String] effects { Async } {
  http.text(200, "healthy")
}

async fn get_item(req: http.Request, params: Array[(String, String)]) -> Result[http.Response, String] effects { Async } {
  http.text(200, "item:" + params[0].1)
}

async fn router(req: http.Request) -> Result[http.Response, String] effects { Async } {
  if let Some(res) = (await http.try_route_async(req, "GET", "/health", get_health))? {
    return Ok(res)
  }
  if let Some(res) = (await http.try_route_params_async(req, "GET", "/items/{id}", get_item))? {
    return Ok(res)
  }
  Ok(http.empty(404))
}

async fn auth(req: http.Request) -> Result[http.Middleware, String] effects { Async } {
  if http.matches(req, "GET", "/health") {
    return Ok(http.Middleware.Continue(req))
  }
  let token = require_token(req)?
  if token != "secret" {
    return Ok(http.Middleware.Respond(http.text(401, "unauthorized")?))
  }
  Ok(http.Middleware.Continue(req))
}

async fn add_tag(req: http.Request, res: http.Response) -> Result[http.Response, String] effects { Async } {
  Ok(http.with_header(res, "x-handled", "yes"))
}

async fn main() -> Result[Unit, String] effects { Async, Console } {
  let r1 = (await http.try_wrap_async(http.request("GET", "/health?v=1"), auth, router, add_tag))?
  let r2 = await http.try_wrap_async(http.request("GET", "/items/42"), auth, router, add_tag)
  let r3 = (await http.try_wrap_async(
    http.with_request_header(http.request("GET", "/items/42"), "x-token", "wrong"),
    auth, router, add_tag))?
  let r4 = (await http.try_wrap_async(
    http.with_request_header(http.request("GET", "/items/42"), "x-token", "secret"),
    auth, router, add_tag))?
  let r5 = (await http.try_wrap_async(
    http.request("GET", "/missing"),
    http.pass, router, http.keep))?
  let r6 = (await http.try_wrap_async(
    http.request("GET", "/other/%zz"),
    http.pass, router, http.keep))?
  println((r1.status, http.header(r1.headers, "x-handled")))
  println(r2)
  println((r3.status, http.header(r3.headers, "x-handled")))
  println((r4.status, http.header(r4.headers, "x-handled")))
  println((r5.status, r6.status))
  Ok(())
}
"#;
    assert_eq!(
        run(source, &Policy::default()),
        "(200, Some(\"yes\"))\nErr(\"missing header\")\n(401, Some(\"yes\"))\n(200, Some(\"yes\"))\n(404, 404)\n"
    );
}

#[test]
fn bounded_form_decoding_preserves_multipart_bytes_and_repeated_fields() {
    run(
        r#"import std.http
import std.url
import std.bytes
fn post(kind: String, data: Array[Int]) -> http.Request {
  http.Request { method: "POST", path: "/", headers: [("Content-Type", kind)], body: data }
}
fn test() -> Result[Bool, String] {
  let fields = [("name","式 x"),("name","a+b=")]
  assert url.build_query(fields)? == "name=%E5%BC%8F%20x&name=a%2Bb%3D"
  assert url.parse_query(url.build_query(fields)?)? == fields
  assert url.decode("+")? == "+"
  assert url.decode("%FF").is_err() && url.decode("%0").is_err() && url.parse_query("v=%xz").is_err()
  let form = post("application/x-www-form-urlencoded; charset=utf-8", bytes.utf8("name=a+b&name=%2B")?)
  assert http.form(form, 2).is_err()
  let parts = http.form(form, 256)?
  assert parts.len() == 2 && bytes.from_utf8(parts[0].data)? == "a b" && parts[1].data == [43]
  let big = post("application/x-www-form-urlencoded", bytes.utf8("a".repeat(65536))?)
  assert http.form(big, 65535).is_err()
  let head = "--part\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a;b.png\"\r\nContent-Type: image/png\r\n\r\n"
  let body = bytes.utf8(head)?.concat([0, 255, 128]).concat(bytes.utf8("\r\n--part--\r\n")?)
  let kind = "multipart/form-data; boundary=\"part\""
  let file = http.form(post(kind, body), body.len())?[0]
  assert file.filename == "a;b.png" && file.data == [0,255,128] && file.content_type == "image/png"
  assert http.form(post(kind, bytes.utf8(head)?), 4096).is_err()
  assert http.form(post("multipart/form-data", body), 4096).is_err()
  Ok(true)
}
fn main() { assert test() == Ok(true) }"#,
        &Policy::default(),
    );
}

#[test]
fn escape_html_and_validate_typed_bodies_and_signed_cookie_lifetime() {
    run(
        r#"import std.http
import std.html
import std.session
import std.bytes
struct Note { title: String }
fn note(text: String) -> Result[Note, String] { Json.decode(text) }
fn test() -> Result[Bool, String] {
  let title = html.render("<h1>{}</h1>", ["<b>'\"&</b>"])?
  assert title == "<h1>&lt;b&gt;&#39;&quot;&amp;&lt;/b&gt;</h1>"
  assert html.render("{}", []).is_err()
  assert http.html(200, title)?.headers[0].1 == "text/html; charset=utf-8"
  assert http.redirect(303, "/notes")?.status == 303 && http.redirect(303, "//other").is_err()
  let req = http.Request { method:"POST",path:"/",headers:[("content-type","application/json; charset=utf-8")],body:bytes.utf8("{\"title\":\"ok\"}")? }
  assert http.decode_json(req, note)?.title == "ok"
  assert http.decode_json(http.request("GET","/"), note).is_err()
  let key = (0..<32).collect()
  let signed = session.sign(key, "abc", 120)?
  let reply = http.set_cookie(http.empty(204), "sid", signed, 20)?
  assert reply.headers[0].1.contains("Secure; HttpOnly; SameSite=Lax")
  let req2 = http.Request { method:"GET",path:"/",headers:[("Cookie","a=123; sid=" + signed)],body:[] }
  assert session.verify(key,http.cookies(req2)?[1].1,119)? == "abc"
  assert session.verify(key,signed,120).is_err()
  assert session.verify(key,signed.replace(".120.",".121."),119).is_err()
  assert http.set_cookie(reply, "sid", "a;b", 5).is_err()
  Ok(true)
}
fn main() { assert test() == Ok(true) }"#,
        &Policy::default(),
    );
}

#[test]
fn static_assets_obey_read_root_and_reject_parent_segments() {
    let root = tempfile::tempdir().unwrap();
    fs::write(root.path().join("style.css"), b"p{}").unwrap();
    fs::write(root.path().join("large.png"), vec![0; 65537]).unwrap();
    let config = root.path().join("policy.json");
    fs::write(&config, json!({"read_root":"."}).to_string()).unwrap();
    let policy = Policy::load(config.to_str().unwrap()).unwrap();
    let source = r#"import std.http
import std.web
async fn main() effects { Async, FileSystem, Console } {
  for name in ["/../x", "/%2e%2e/x", "/%2Fstyle.css", "/%ff"] {
    assert (await web.static_file(http.request("GET", name))).is_err()
  }
  let big = await web.static_file(http.request("GET", "/large.png"))
  if let Ok(large) = big { println(large.status) }
  let reply = await web.static_file(http.request("GET", "/style.css?v=1"))
  match reply {
    Ok(r) => { println(r.headers[0].1); println(r.body) },
    Err(reason) => println("denied"),
  }
}"#;
    assert_eq!(
        run(source, &policy),
        "413\ntext/css; charset=utf-8\n[112, 123, 125]\n"
    );
    assert_eq!(run(source, &Policy::default()), "denied\n");
}

#[test]
fn failing_requests_answer_500_without_stopping_the_server() {
    let addr = address();
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("policy.json");
    fs::write(&file, grants(&addr).to_string()).unwrap();
    let policy = Policy::load(file.to_str().unwrap()).unwrap();
    let src = r#"
import std.http
import std.web
import std.bytes

async fn handler(req: http.Request) -> Result[http.Response,String] effects { Async } {
  if req.path == "/fail" { return Err("rejected " + req.path) }
  if req.path == "/bad-status" { return Ok(http.empty(42)) }
  http.text(200, "ok " + req.path)
}
fn plain(req: http.Request) -> http.Response {
  if req.path == "/bad-status" { http.empty(42) } else { http.empty(204) }
}
async fn serve_plain(server: HttpServer) -> Result[Unit,String] effects { Async, Network } {
  await web.serve(server,plain,2)
}
async fn client(paths: Array[String]) -> Result[Unit,String] effects { Async, Network, Console } {
  let mut seen: Array[Int] = []
  for path in paths {
    let response = (await web.request("ADDR",http.request("GET",path)))?
    seen = seen.push(response.status)
  }
  println(seen)
  Ok(())
}
async fn main() -> Result[Unit,String] effects { Async, Console, Network } {
  let server = (await Http.listen("ADDR"))?
  let first = await Task.join(web.serve_async(server,handler,4),client(["/fail","/ok","/bad-status","/ok"]))
  println(first)
  let second = await Task.join(serve_plain(server),client(["/bad-status","/ok"]))
  println(second)
  let third = await Task.join(web.serve_async(server,handler,1),client(["/ok"]))
  println(third)
  await Http.close(server)
}
"#
    .replace("ADDR", &addr);
    assert_eq!(
        run(&src, &policy),
        "[500, 200, 500, 200]\n[Err(\"rejected /fail\"), Ok(())]\n\
         [500, 204]\n[Err(\"expected a final HTTP status in 200..599\"), Ok(())]\n\
         [200]\n[Ok(()), Ok(())]\n"
    );
}

// ADR 0069: concurrent handlers, a limit on how many run at once, and the
// body_limit policy for request and reply bodies.
#[test]
fn concurrent_serving_answers_fast_requests_first_and_respects_the_limit() {
    let addr = address();
    let policy = serde_json::from_value(grants(&addr)).unwrap();
    let src = r#"
import std.http
import std.web

async fn handler(req: http.Request) -> Result[http.Response, String] effects { Async, Clock } {
  if req.path == "/slow" { (await Task.sleep(800))? }
  if req.path == "/wait" { (await Task.sleep(200))? }
  if req.path == "/fail" { return Err("rejected") }
  http.text(200, "ok " + req.path)
}
// Prints the path, status and the order in which the answer arrived (worker
// output appears in argument order, so the counter shows the timing).
async fn get(path: String, delay: Int, order: Atomic[Int]) -> Result[Unit, String] effects { Async, Network, Console, Clock } {
  (await Task.sleep(delay))?
  let response = (await web.request("ADDR", http.request("GET", path)))?
  let place = (await Atomic.fetch_add(order, 1))?
  let shown = if path == "/wait" { "" } else { " " + place.to_string() }
  println(path + " " + response.status.to_string() + shown)
  Ok(())
}
async fn wait_all() -> Result[Unit, String] effects { Async, Network, Clock, Console } {
  let start = (await Clock.monotonic_nanos())?
  let o = (await Atomic.new(0))?
  let done = await Task.join(get("/wait", 0, o), get("/wait", 0, o), get("/wait", 0, o), get("/wait", 0, o), get("/wait", 0, o), get("/wait", 0, o))
  for r in done { r? }
  let elapsed = ((await Clock.monotonic_nanos())? - start) / 1000000
  println(elapsed >= 550)
  Ok(())
}
async fn main() -> Result[Unit, String] effects { Async, Console, Network, Clock } {
  let server = (await Http.listen("ADDR"))?
  let order = (await Atomic.new(0))?
  // The fast request arrives later but is answered first; a failure is a 500
  // and the other handlers keep running.
  println(await Task.join(
    web.serve_concurrent(server, handler, web.ServeOptions { count: 3, limit: 4, .. }),
    get("/slow", 0, order), get("/fast", 150, order), get("/fail", 300, order)))
  // Six 200 ms requests with two handlers take at least three rounds.
  println(await Task.join(web.serve_concurrent(server, handler, web.ServeOptions { count: 6, limit: 2, .. }), wait_all()))
  println(web.serve_options().limit)
  println((await web.serve_concurrent(server, handler, web.ServeOptions { count: 1, limit: 33, .. })).is_err())
  await Http.close(server)
}
"#
    .replace("ADDR", &addr);
    assert_eq!(
        run(&src, &policy),
        "/slow 200 2\n/fast 200 0\n/fail 500 1\n[Err(\"rejected\"), Ok(()), Ok(()), Ok(())]\n\
         /wait 200\n/wait 200\n/wait 200\n/wait 200\n/wait 200\n/wait 200\ntrue\n[Ok(()), Ok(())]\n8\ntrue\n"
    );
}

fn connect_when_ready(addr: &str) -> std::net::TcpStream {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        match std::net::TcpStream::connect(addr) {
            Ok(s) => return s,
            Err(_) if std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(20))
            }
            Err(e) => panic!("{e}"),
        }
    }
}

/// Send one raw HTTP/1.1 request once the server listens; returns the status.
fn raw_status(addr: &str, path: &str, body: usize) -> u16 {
    use std::io::{Read, Write};
    let mut stream = connect_when_ready(addr);
    let head = format!(
        "POST {path} HTTP/1.1\r\nhost: {addr}\r\ncontent-length: {body}\r\nconnection: close\r\n\r\n"
    );
    stream.write_all(head.as_bytes()).unwrap();
    // The server may answer 413 before reading the whole body.
    let _ = stream.write_all(&vec![b'a'; body]);
    let mut reply = String::new();
    let _ = stream.read_to_string(&mut reply);
    reply[9..12].parse().unwrap()
}

#[test]
fn body_limit_bounds_request_and_reply_bodies() {
    let src = r#"
import std.http
import std.web

async fn echo(req: http.Request) -> Result[http.Response, String] effects { Async } {
  if req.path == "/big" { return Ok(http.Response { status: 200, headers: [], body: (0..<(LIMIT + 1)).map(fn(i: Int) { 66 }).collect() }) }
  http.text(200, req.body.len().to_string())
}
async fn main() -> Result[Unit, String] effects { Async, Console, Network } {
  let server = (await Http.listen("ADDR"))?
  // The client refuses a body over the limit before connecting.
  let body = (0..<(LIMIT + 1)).map(fn(i: Int) { 65 }).collect()
  println((await web.request("ADDR", http.Request { method: "POST", path: "/", headers: [], body: body })).is_err())
  // The 413 is answered by the host and does not count as a request.
  println(await web.serve_async(server, echo, 2))
  await Http.close(server)
}
"#;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("policy.json");
    // Exactly the limit passes and one byte more is 413; a reply over the
    // limit cannot be sent, so the client gets a 500 and serving reports it.
    for (extra, limit) in [(json!({"body_limit":100000}), 100000), (json!({}), 65536)] {
        let addr = address();
        let mut grant = grants(&addr);
        grant
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        fs::write(&file, grant.to_string()).unwrap();
        let policy = Policy::load(file.to_str().unwrap()).unwrap();
        let program = src
            .replace("LIMIT", &limit.to_string())
            .replace("ADDR", &addr);
        let client = std::thread::spawn({
            let addr = addr.clone();
            move || {
                [
                    raw_status(&addr, "/", limit),
                    raw_status(&addr, "/", limit + 1),
                    raw_status(&addr, "/big", 0),
                ]
            }
        });
        let out = run(&program, &policy);
        assert_eq!(client.join().unwrap(), [200, 413, 500]);
        assert_eq!(
            out,
            format!("true\nErr(\"HTTP body exceeds {limit} bytes\")\n")
        );
    }
    for bad in [json!({"body_limit":0}), json!({"body_limit":1048577})] {
        fs::write(&file, bad.to_string()).unwrap();
        assert!(Policy::load(file.to_str().unwrap()).is_err(), "{bad}");
    }
}

#[test]
fn static_file_limit_serves_files_up_to_the_given_size() {
    let root = tempfile::tempdir().unwrap();
    fs::write(root.path().join("large.png"), vec![0; 65537]).unwrap();
    let config = root.path().join("policy.json");
    fs::write(
        &config,
        json!({"files":{"root":".","allow":["read"]}}).to_string(),
    )
    .unwrap();
    let policy = Policy::load(config.to_str().unwrap()).unwrap();
    let source = r#"import std.http
import std.web
async fn main() effects { Async, FileSystem, Console } {
  let req = http.request("GET", "/large.png")
  match await web.static_file(req) { Ok(r) => println(r.status), Err(e) => println(e) }
  match await web.static_file_limit(req, 100000) { Ok(r) => println((r.status, r.body.len())), Err(e) => println(e) }
  match await web.static_file_limit(req, 65536) { Ok(r) => println(r.status), Err(e) => println(e) }
  println((await web.static_file_limit(req, 0)).is_err())
}"#;
    assert_eq!(run(source, &policy), "413\n(200, 65537)\n413\ntrue\n");
}

#[test]
fn closing_a_nested_server_cancels_active_handlers_and_restores_the_caller() {
    let addr = address();
    let src = r#"
import std.http
import std.web

async fn slow(req: http.Request) -> Result[http.Response, String] effects { Async, Clock, Console } {
  println("started")
  defer { println("stopped") }
  (await Task.sleep(30000))?
  http.text(200, "too late")
}
async fn client() -> Result[Unit, String] effects { Async, Network } {
  let _ = await web.request("ADDR", http.request("GET", "/"))
  Ok(())
}
async fn close_after(server: HttpServer) -> Result[Unit, String] effects { Async, Network, Clock } {
  (await Task.sleep(500))?
  await Http.close(server)
}
async fn main() -> Result[Unit, String] effects { Async, Network, Clock, Console } {
  let server = (await Http.listen("ADDR"))?
  let opts = web.ServeOptions { count: 0, limit: 32, .. }
  let results = (await Task.timeout(5000, Task.join(web.serve_concurrent(server, slow, opts), client(), close_after(server))))?
  println(results)
  println(await web.serve_concurrent(server, slow, opts))
  Ok(())
}"#.replace("ADDR", &addr);
    let policy = serde_json::from_value(grants(&addr)).unwrap();
    assert_eq!(
        run(&src, &policy),
        "started\nstopped\n[Err(\"HTTP server closed\"), Ok(()), Ok(())]\nErr(\"HTTP server closed\")\n"
    );
}

#[test]
fn handler_worker_exhaustion_returns_an_error_without_a_vm_trap() {
    let addr = address();
    let src = r#"
import std.http
import std.web

async fn busy(req: http.Request) -> Result[http.Response, String] effects { Async, Clock } {
  let _ = await Task.join(Task.sleep(1), Task.sleep(1))
  http.text(200, "ok")
}
async fn client() -> Result[Unit, String] effects { Async, Network } {
  let _ = await web.request("ADDR", http.request("GET", "/"))
  Ok(())
}
async fn main() -> Result[Unit, String] effects { Async, Network, Clock, Console } {
  let server = (await Http.listen("ADDR"))?
  let opts = web.ServeOptions { count: 0, limit: 32, .. }
  let results = (await Task.timeout(5000, Task.join(web.serve_concurrent(server, busy, opts), client())))?
  println(results)
  await Http.close(server)
}"#.replace("ADDR", &addr);
    let policy = serde_json::from_value(grants(&addr)).unwrap();
    assert_eq!(
        run(&src, &policy),
        "[Err(\"join worker limit exceeded\"), Ok(())]\n"
    );
}

#[test]
fn malformed_request_then_json_and_html_on_one_connection() {
    use std::io::{Read, Write};
    let addr = address();
    let policy = serde_json::from_value(grants(&addr)).unwrap();
    let src = r#"
import std.http
import std.web
import std.html
struct Message { message: String, id: Int }
async fn handler(req: http.Request) -> Result[http.Response, String] effects { Async } {
  if req.path == "/json?q=1" {
    return http.json(200, Json.encode(Message { message: "式\n\"\\", id: -7 })?)
  }
  http.html(200, html.render("<b>{}</b>", ["<&'\">式"])?)
}
async fn main() -> Result[Unit, String] effects { Async, Console, Network } {
  let server = await Http.listen("ADDR")?
  println(await web.serve_async(server, handler, 2))
  await Http.close(server)
}"#
    .replace("ADDR", &addr);
    let client = std::thread::spawn(move || {
        let mut stream = connect_when_ready(&addr);
        stream
            .set_read_timeout(Some(std::time::Duration::from_secs(5)))
            .unwrap();
        stream
            .write_all(
                b"GET /bad HTTP/1.1\r\nHost: localhost\r\nX-Invalid: \xff\r\n\r\n\
            GET /json?q=1 HTTP/1.1\r\nHost: localhost\r\n\r\n\
            GET /html HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n",
            )
            .unwrap();
        let mut responses = String::new();
        stream.read_to_string(&mut responses).unwrap();
        responses
    });
    assert_eq!(run(&src, &policy), "Ok(())\n");
    let raw = client.join().unwrap();
    let replies: Vec<_> = raw.split("HTTP/1.1 ").skip(1).collect();
    assert_eq!(replies.len(), 3, "{raw}");
    assert!(replies[0].starts_with("400 "));
    for (reply, kind, expected) in [
        (
            replies[1],
            "application/json",
            r#"{"id":-7,"message":"式\n\"\\"}"#,
        ),
        (
            replies[2],
            "text/html; charset=utf-8",
            "<b>&lt;&amp;&#39;&quot;&gt;式</b>",
        ),
    ] {
        let (headers, body) = reply.split_once("\r\n\r\n").unwrap();
        assert!(headers.starts_with("200 "));
        assert!(
            headers
                .lines()
                .any(|h| h == format!("content-type: {kind}"))
        );
        assert_eq!(body, expected);
    }
}

#[test]
fn html_render_preserves_escaping_and_byte_limits_across_template_sizes() {
    // run_with exercises the Shiki implementation without the bundled
    // interpreter shortcut. The short and chunked paths must agree.
    run(
        r#"import std.html
fn main() {
  let special = "式{}<&>\"'&amp;"
  let escaped = "式{}&lt;&amp;&gt;&quot;&#39;&amp;amp;"
  assert html.render("<b>literal &</b>", []) == Ok("<b>literal &</b>")
  assert html.render("{}{}", ["雪", special]) == Ok("雪" + escaped)
  assert html.render("{}{}{}", ["雪", special, ""]) == Ok("雪" + escaped)
  let large = "é".repeat(65537)
  assert html.render("{}", [large, ""]) == Err("template argument count")
  assert html.render("{}{}", ["", large]) == Err("template argument too large")
  assert html.render("{}{}{}", ["", "", large]) == Err("template argument too large")
  let full = "<".repeat(131072)
  assert html.render("{}", [full]).unwrap().byte_len() == 524288
  assert html.render("{}!{}", [full, large]) == Err("template output too large")
  assert html.render("{}!{}{}", [full, large, ""]) == Err("template output too large")
}"#,
        &Policy::default(),
    );
}

#[test]
fn local_html_module_owns_render_even_with_the_standard_signature() {
    for (declaration, call, expected) in [
        (
            r#"pub fn render(template: String, values: Array[String]) -> Result[String, String] {
                Ok("shadowed:" + template)
            }"#,
            r#"html.render("{}", ["<"]).unwrap_or("error")"#,
            "shadowed:{}\n",
        ),
        (
            "pub fn render(n: Int) -> Int { n + 1 }",
            "html.render(41)",
            "42\n",
        ),
    ] {
        let entry =
            format!("import std.html\nfn main() effects {{ Console }} {{ println({call}) }}");
        let local = format!("module std.html\n{declaration}");
        let sources = [
            ("main.shiki".into(), entry.clone()),
            ("std/html.shiki".into(), local.clone()),
        ];
        let program = load(&entry, |path, id| {
            assert_eq!((path, id), ("std.html", 1));
            Ok(local.clone())
        })
        .unwrap();
        let checked = check(&program).unwrap();
        let mut out = Vec::new();
        checked
            .run_cli_with_sources(&mut out, &Policy::default(), &sources)
            .unwrap();
        assert_eq!(out, expected.as_bytes());
        out.clear();
        checked.run(&mut out).unwrap();
        assert_eq!(out, expected.as_bytes());
    }
}

/// ADR 0383. Without the last chunk an HTTP/1.1 body is visibly incomplete,
/// and nothing after the headers may pretend to be another response.
#[test]
fn a_streamed_response_is_complete_or_cut_off_on_the_wire() {
    use std::io::{Read, Write};
    let addr = address();
    let client = std::thread::spawn({
        let addr = addr.clone();
        move || {
            ["/whole", "/failed", "/early"].map(|path| {
                let mut stream = connect_when_ready(&addr);
                write!(stream, "GET {path} HTTP/1.1\r\nHost: {addr}\r\n\r\n").unwrap();
                if path == "/whole" {
                    // The connection stays open after a finished body.
                    write!(
                        stream,
                        "GET {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n"
                    )
                    .unwrap();
                }
                let mut reply = vec![];
                let _ = stream.read_to_end(&mut reply);
                String::from_utf8(reply).unwrap()
            })
        }
    });
    let out = run(
        &r#"
import std.http
import std.web
async fn handle(item: web.StreamIncoming) -> Result[Unit, String] effects { Async, Network } {
  if item.path == "/early" { return Err("secret") }
  let out = await web.respond_stream(item, 200, [], web.stream_options())?
  (await Io.write(out, "first"))?
  (await Io.flush(out))?
  (await Io.write(out, "second"))?
  if item.path == "/failed" { Err("secret") } else { await Io.close(out) }
}
async fn main() effects { Async, Console, Network } {
  let server = (await web.listen_stream("ADDR", web.stream_options())).unwrap()
  println(await web.serve_stream(server, handle, web.ServeOptions { count: 4, limit: 1, .. }))
  println(await Http.close(server))
}"#
        .replace("ADDR", &addr),
        &serde_json::from_value(json!({"listen": [addr]})).unwrap(),
    );
    assert_eq!(out, "Err(\"secret\")\nOk(())\n");
    let [whole, failed, early] = client.join().unwrap();
    assert_eq!(whole.matches("HTTP/1.1 200 OK").count(), 2, "{whole}");
    assert_eq!(whole.matches("\r\n0\r\n\r\n").count(), 2, "{whole}");
    assert!(failed.starts_with("HTTP/1.1 200 OK"), "{failed}");
    assert!(
        failed.contains("first") && failed.contains("second"),
        "{failed}"
    );
    assert_eq!(failed.matches("HTTP/1.1").count(), 1, "{failed}");
    assert!(!failed.contains("\r\n0\r\n"), "{failed}");
    assert!(early.starts_with("HTTP/1.1 500"), "{early}");
    for reply in [failed, early] {
        assert!(!reply.contains("secret"), "{reply}");
    }
}

/// A server that breaks off in the middle of a chunked body, or that sends
/// less than it announced, is no end of the stream.
#[test]
fn a_response_cut_off_by_its_server_is_an_error() {
    use std::io::{Read, Write};
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let server = std::thread::spawn(move || {
        for head in [
            "Transfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n",
            "Content-Length: 9\r\n\r\nabc",
        ] {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0; 1024];
            let _ = stream.read(&mut request).unwrap();
            write!(stream, "HTTP/1.1 200 OK\r\n{head}").unwrap();
        }
    });
    let out = run(
        &r#"
import std.http
import std.web
async fn main() -> Result[Unit, String] effects { Async, Console, Network } {
  for _ in 0..<2 {
    let reply = await web.request_stream("ADDR", http.get("/"), web.stream_options())?
    println(await Io.read_line(reply.body))
    println(await Io.read(reply.body, 10))
  }
  Ok(())
}"#
        .replace("ADDR", &addr),
        &serde_json::from_value(json!({"network": [addr]})).unwrap(),
    );
    server.join().unwrap();
    let lines = "Err(\"HTTP stream interrupted\")\nErr(\"stream closed\")\n";
    assert_eq!(out, lines.repeat(2));
}

#[test]
fn the_policy_bounds_streams() {
    for rules in [
        json!({"stream_limit": 0}),
        json!({"stream_limit": (1 << 30) + 1}),
        json!({"idle_timeout_ms": 0}),
        json!({"idle_timeout_ms": 600_001}),
    ] {
        assert!(
            serde_json::from_value::<Policy>(rules.clone()).is_err(),
            "{rules}"
        );
    }
    let addr = address();
    let out = run(
        &r#"
import std.web
async fn main() effects { Async, Console, Network } {
  println((await web.listen_stream("ADDR", web.stream_options())).is_ok())
  println((await web.listen_stream("ADDR", web.StreamOptions { limit: 1001, idle_ms: 0 })).err())
  println((await web.listen_stream("ADDR", web.StreamOptions { limit: 0, idle_ms: 51 })).err())
  println((await web.listen_stream("127.0.0.1:1", web.stream_options())).err())
}"#
        .replace("ADDR", &addr),
        &serde_json::from_value(
            json!({"listen": [addr], "stream_limit": 1000, "idle_timeout_ms": 50}),
        )
        .unwrap(),
    );
    assert_eq!(
        out,
        "true\nSome(\"expected an HTTP stream limit of 0..1000\")\n\
         Some(\"expected an HTTP idle timeout of 0..50\")\n\
         Some(\"permission denied: Http.stream_listen\")\n"
    );
}

// --- Issue #706 / ADR 0384: Configurable HTTP Client tests ---

#[test]
fn cookie_jar_domain_path_secure_and_expiry_rules() {
    let src = r#"
import std.http

fn main() effects { Console } {
  // HTTP-date parsing: IMF-fixdate, RFC 850, asctime, and invalid dates.
  assert http.parse_http_date("Sun, 06 Nov 1994 08:49:37 GMT") == Ok(784111777000)
  assert http.parse_http_date("Sunday, 06-Nov-94 08:49:37 GMT") == Ok(784111777000)
  assert http.parse_http_date("Sun Nov  6 08:49:37 1994") == Ok(784111777000)
  assert http.parse_http_date("not-a-date").is_err()
  assert http.parse_http_date("Sun, 31 Feb 2026 00:00:00 GMT").is_err()
  // Polish: invalid weekday names must be rejected.
  assert http.parse_http_date("Bogus, 06 Nov 1994 08:49:37 GMT").is_err()
  assert http.parse_http_date("Funday, 06-Nov-94 08:49:37 GMT").is_err()
  assert http.parse_http_date("Bog Nov  6 08:49:37 1994").is_err()

  let now = 1700000000000
  let mut jar = http.cookie_jar()

  // Host-only default and exact Domain (with optional leading dot) accepted.
  jar = jar.store_set_cookie("sid=abc; Path=/app", "api.example.com", "/app/login", true, now)
  jar = jar.store_set_cookie("exact=1; Domain=.api.example.com; Path=/", "api.example.com", "/", true, now)

  // Conservative no-PSL Domain rule: parent domain, public suffix, sibling rejected!
  jar = jar.store_set_cookie("parent=bad; Domain=example.com; Path=/", "api.example.com", "/", true, now)
  jar = jar.store_set_cookie("tld=bad; Domain=com; Path=/", "api.example.com", "/", true, now)
  jar = jar.store_set_cookie("other=bad; Domain=other.example.com; Path=/", "api.example.com", "/", true, now)

  // Secure cookie + __Secure- / __Host- prefix enforcement (B4).
  jar = jar.store_set_cookie("sec=yes; Path=/; Secure", "api.example.com", "/", true, now)
  // B4(a): Secure=1 must still be recognized as Secure per RFC 6265!
  jar = jar.store_set_cookie("sec_eq=1; Path=/; Secure=1; HttpOnly=yes", "api.example.com", "/", true, now)
  jar = jar.store_set_cookie("__Secure-bad=1; Path=/; Secure", "api.example.com", "/", false, now)
  jar = jar.store_set_cookie("__Host-ok=1; Path=/; Secure", "api.example.com", "/", true, now)
  jar = jar.store_set_cookie("__Host-bad=1; Domain=api.example.com; Path=/; Secure", "api.example.com", "/", true, now)
  // B4(b): __Host- without explicit Path=/ must be rejected even when default path is /.
  jar = jar.store_set_cookie("__Host-nopath=1; Secure", "api.example.com", "/login", true, now)

  // Path matching: /app matches /app and /app/x, NOT /apple; longest path first.
  assert jar.header_for("api.example.com", "/app/items", true, now) == Some("sid=abc; exact=1; sec=yes; sec_eq=1; __Host-ok=1")
  assert jar.header_for("api.example.com", "/apple", true, now) == Some("exact=1; sec=yes; sec_eq=1; __Host-ok=1")
  // Secure cookies (including Secure=1) omitted over plain http://.
  assert jar.header_for("api.example.com", "/app", false, now) == Some("sid=abc; exact=1")
  // Different host gets nothing.
  assert jar.header_for("other.example.com", "/app", true, now) == None

  // Max-Age precedence over Expires, expiry & deletion with Max-Age=0.
  jar = jar.store_set_cookie("temp=v1; Path=/; Expires=Sun, 06 Nov 1994 08:49:37 GMT; Max-Age=60", "api.example.com", "/", false, now)
  assert jar.header_for("api.example.com", "/", false, now + 30000) == Some("exact=1; temp=v1")
  assert jar.header_for("api.example.com", "/", false, now + 60000) == Some("exact=1")

  // Expires in future vs past.
  jar = jar.store_set_cookie("dated=ok; Path=/; Expires=Wed, 15 Nov 2023 00:00:00 GMT", "api.example.com", "/", false, now)
  assert jar.header_for("api.example.com", "/", false, now + 60000) == Some("exact=1; dated=ok")
  // Delete via Max-Age=0.
  jar = jar.store_set_cookie("exact=gone; Path=/; Max-Age=0", "api.example.com", "/", false, now + 60000)
  assert jar.header_for("api.example.com", "/", false, now + 60000) == Some("dated=ok")
  // Past Expires timestamp -> no cookies left.
  assert jar.header_for("api.example.com", "/", false, 1700006400001) == None

  println("cookie_jar_ok")
}
"#;
    assert_eq!(run(src, &Policy::default()), "cookie_jar_ok\n");
}

fn spawn_raw_http_server(
    handler: impl Fn(&str, &[(String, String)], &[u8]) -> Vec<u8> + Send + Sync + 'static,
) -> String {
    use std::io::{Read, Write};
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let handler = std::sync::Arc::new(handler);
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let handler = handler.clone();
            std::thread::spawn(move || {
                let mut stream = stream;
                let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(5)));
                let mut buf = Vec::new();
                let mut tmp = [0u8; 4096];
                let head_end = loop {
                    if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        break pos;
                    }
                    match stream.read(&mut tmp) {
                        Ok(0) | Err(_) => return,
                        Ok(n) => buf.extend_from_slice(&tmp[..n]),
                    }
                };
                let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
                let mut lines = head.split("\r\n");
                let request_line = lines.next().unwrap_or("").to_owned();
                let mut headers = Vec::new();
                let mut content_len = 0usize;
                for line in lines {
                    if let Some((k, v)) = line.split_once(':') {
                        let k_low = k.trim().to_ascii_lowercase();
                        let v_trim = v.trim().to_owned();
                        if k_low == "content-length" {
                            content_len = v_trim.parse().unwrap_or(0);
                        }
                        headers.push((k_low, v_trim));
                    }
                }
                let mut body = buf[head_end + 4..].to_vec();
                while body.len() < content_len {
                    match stream.read(&mut tmp) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => body.extend_from_slice(&tmp[..n]),
                    }
                }
                body.truncate(content_len);
                let reply = handler(&request_line, &headers, &body);
                let _ = stream.write_all(&reply);
                let _ = stream.flush();
            });
        }
    });
    addr
}

#[test]
fn http_client_redirects_security_and_semantics() {
    let addr_b = spawn_raw_http_server(|req_line, headers, body| {
        let mut parts = req_line.split_whitespace();
        let method = parts.next().unwrap_or("");
        let target = parts.next().unwrap_or("");
        let host = headers
            .iter()
            .find(|(k, _)| k == "host")
            .map(|(_, v)| v.as_str())
            .unwrap_or("none");
        let auth = headers
            .iter()
            .find(|(k, _)| k == "authorization")
            .map(|(_, v)| v.as_str())
            .unwrap_or("none");
        let pauth = headers
            .iter()
            .find(|(k, _)| k == "proxy-authorization")
            .map(|(_, v)| v.as_str())
            .unwrap_or("none");
        let cookie = headers
            .iter()
            .find(|(k, _)| k == "cookie")
            .map(|(_, v)| v.as_str())
            .unwrap_or("none");
        let ct = headers
            .iter()
            .find(|(k, _)| k == "content-type")
            .map(|(_, v)| v.as_str())
            .unwrap_or("none");
        let body_str = String::from_utf8_lossy(body);
        let payload = format!(
            "{method} {target} host={host} auth={auth} pauth={pauth} cookie={cookie} ct={ct} body={body_str}"
        );
        format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            payload.len(),
            payload
        )
        .into_bytes()
    });

    // Disallowed server: NEVER added to policy.network!
    let disallowed_hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let disallowed_hits_clone = disallowed_hits.clone();
    let addr_denied = spawn_raw_http_server(move |_, _, _| {
        disallowed_hits_clone.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\nNOPE".to_vec()
    });

    let addr_b_for_a = addr_b.clone();
    let addr_denied_for_a = addr_denied.clone();
    let port_b = addr_b.rsplit_once(':').unwrap().1.to_owned();
    let port_b_for_a = port_b.clone();
    let addr_a = spawn_raw_http_server(move |req_line, headers, body| {
        let mut parts = req_line.split_whitespace();
        let method = parts.next().unwrap_or("");
        let target = parts.next().unwrap_or("");
        let auth = headers
            .iter()
            .find(|(k, _)| k == "authorization")
            .map(|(_, v)| v.as_str())
            .unwrap_or("none");
        let cookie = headers
            .iter()
            .find(|(k, _)| k == "cookie")
            .map(|(_, v)| v.as_str())
            .unwrap_or("none");
        let ct = headers
            .iter()
            .find(|(k, _)| k == "content-type")
            .map(|(_, v)| v.as_str())
            .unwrap_or("none");
        let body_str = String::from_utf8_lossy(body);
        match target {
            "/r302-same" => b"HTTP/1.1 302 Found\r\nLocation: /done\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec(),
            "/r301-post" => b"HTTP/1.1 301 Moved Permanently\r\nLocation: /done\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec(),
            "/r303-post" => b"HTTP/1.1 303 See Other\r\nLocation: /prg\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec(),
            "/prg" if method == "POST" => b"HTTP/1.1 303 See Other\r\nLocation: /prg\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec(),
            "/r307-post" => b"HTTP/1.1 307 Temporary Redirect\r\nLocation: /done\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec(),
            "/r308-post" => b"HTTP/1.1 308 Permanent Redirect\r\nLocation: /done\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec(),
            "/cross" => format!(
                "HTTP/1.1 302 Found\r\nLocation: http://{addr_b_for_a}/land\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            ).into_bytes(),
            "/cross-dns" => format!(
                "HTTP/1.1 302 Found\r\nLocation: http://localhost:{port_b_for_a}/via-dns\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            ).into_bytes(),
            "/to-denied" => format!(
                "HTTP/1.1 302 Found\r\nLocation: http://{addr_denied_for_a}/secret\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            ).into_bytes(),
            "/to-denied-dns" => format!(
                "HTTP/1.1 302 Found\r\nLocation: http://denied.invalid:{port_b_for_a}/secret\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            ).into_bytes(),
            "/loop-a" => b"HTTP/1.1 302 Found\r\nLocation: /loop-b\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec(),
            "/loop-b" => b"HTTP/1.1 302 Found\r\nLocation: /loop-a\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec(),
            "/chain-1" => b"HTTP/1.1 302 Found\r\nLocation: /chain-2\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec(),
            "/chain-2" => b"HTTP/1.1 302 Found\r\nLocation: /chain-3\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec(),
            "/chain-3" => b"HTTP/1.1 302 Found\r\nLocation: /done\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec(),
            "/no-loc" => b"HTTP/1.1 302 Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec(),
            "/bad-scheme" => b"HTTP/1.1 302 Found\r\nLocation: file:///etc/passwd\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec(),
            "/space-loc" => b"HTTP/1.1 302 Found\r\nLocation: /a b\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec(),
            _ => {
                let payload = format!("{method} {target} auth={auth} cookie={cookie} ct={ct} body={body_str}");
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    payload.len(),
                    payload
                )
                .into_bytes()
            }
        }
    });

    let policy: Policy = serde_json::from_value(json!({
        "network": [&addr_a, &addr_b],
        "dns": ["localhost"]
    }))
    .unwrap();

    let src = r#"
import std.bytes
import std.http
import std.web

async fn main() -> Result[Unit, String] effects { Async, Console, Network } {
  // Existing web.request still does not follow redirects.
  let raw = await web.request("ADDR_A", http.get("/r302-same"))?
  assert raw.status == 302

  // Default ClientOptions has max_redirects = 0 (disabled).
  let c0 = web.client(web.client_options())?
  let r0 = await web.client_request_at(c0, "ADDR_A", http.get("/r302-same"), 0)?
  assert r0.response.status == 302 && r0.redirects == 0

  let c = web.client(web.ClientOptions { max_redirects: 5, .. })?

  // Same-origin redirect preserves Authorization & Cookie.
  let auth_req = http.get("/r302-same").with_header("authorization", "Bearer tok").with_header("cookie", "k=1")
  let r_same = await web.client_request_at(c, "ADDR_A", auth_req, 0)?
  assert r_same.response.status == 200 && r_same.redirects == 1
  assert bytes.from_utf8(r_same.response.body)? == "GET /done auth=Bearer tok cookie=k=1 ct=none body="

  // Cross-origin redirect MUST strip Authorization, Proxy-Authorization (mixed-case), and Cookie! (B3)
  let cross_req = http.get("/cross").with_header("authorization", "Bearer secret").with_header("PrOxY-AuThOrIzAtIoN", "Basic secret").with_header("cookie", "sid=secret")
  let r_cross = await web.client_request_at(c, "ADDR_A", cross_req, 0)?
  assert r_cross.response.status == 200 && r_cross.redirects == 1
  assert bytes.from_utf8(r_cross.response.body)? == "GET /land host=ADDR_B auth=none pauth=none cookie=none ct=none body="

  // B1: Direct HTTP to hostname preserves Host: localhost:<port> (not resolved numeric IP) & strips auth/pauth!
  let r_dns = await web.client_request_at(c, "ADDR_A", http.get("/cross-dns").with_header("authorization", "Bearer s").with_header("Proxy-Authorization", "Basic p"), 0)?
  assert r_dns.response.status == 200 && r_dns.redirects == 1
  assert bytes.from_utf8(r_dns.response.body)? == "GET /via-dns host=localhost:PORT_B auth=none pauth=none cookie=none ct=none body="

  // B1: Direct fetch to http://localhost:<port>/app preserves Host: localhost:<port>, and custom Host is respected.
  let r_vhost = await web.fetch_at(c, "http://localhost:PORT_B/app", http.get("/"), 0)?
  assert bytes.from_utf8(r_vhost.response.body)? == "GET /app host=localhost:PORT_B auth=none pauth=none cookie=none ct=none body="
  let r_custom_host = await web.fetch_at(c, "http://localhost:PORT_B/app", http.get("/").with_header("Host", "custom.local"), 0)?
  assert bytes.from_utf8(r_custom_host.response.body)? == "GET /app host=custom.local auth=none pauth=none cookie=none ct=none body="

  // 301 / 302 / 303 switch POST -> GET and drop body + Content-Type.
  let p301 = await web.client_request_at(c, "ADDR_A", http.post("/r301-post").with_text_body("hello")?, 0)?
  assert bytes.from_utf8(p301.response.body)? == "GET /done auth=none cookie=none ct=none body="
  let p302 = await web.client_request_at(c, "ADDR_A", http.post("/r302-same").with_text_body("hello")?, 0)?
  assert bytes.from_utf8(p302.response.body)? == "GET /done auth=none cookie=none ct=none body="
  let p303 = await web.client_request_at(c, "ADDR_A", http.post("/r303-post").with_text_body("hello")?, 0)?
  assert bytes.from_utf8(p303.response.body)? == "GET /prg auth=none cookie=none ct=none body="
  // PRG pattern: POST /prg -> 303 GET /prg succeeds (not falsely treated as a loop).
  let prg = await web.client_request_at(c, "ADDR_A", http.post("/prg").with_text_body("form")?, 0)?
  assert bytes.from_utf8(prg.response.body)? == "GET /prg auth=none cookie=none ct=none body="

  // 307 / 308 preserve POST method, body, and Content-Type.
  let p307 = await web.client_request_at(c, "ADDR_A", http.post("/r307-post").with_text_body("keep7")?, 0)?
  assert bytes.from_utf8(p307.response.body)? == "POST /done auth=none cookie=none ct=text/plain; charset=utf-8 body=keep7"
  let p308 = await web.client_request_at(c, "ADDR_A", http.post("/r308-post").with_text_body("keep8")?, 0)?
  assert bytes.from_utf8(p308.response.body)? == "POST /done auth=none cookie=none ct=text/plain; charset=utf-8 body=keep8"

  // Disallowed redirect targets (network and dns) MUST fail!
  let e_net = await web.client_request_at(c, "ADDR_A", http.get("/to-denied"), 0)
  assert e_net.is_err()
  let e_dns = await web.client_request_at(c, "ADDR_A", http.get("/to-denied-dns"), 0)
  assert e_dns.is_err()

  // Redirect loop detection -> Err.
  let e_loop = await web.client_request_at(c, "ADDR_A", http.get("/loop-a"), 0)
  assert e_loop == Err("redirect loop detected")

  // Exceeding max_redirects -> Err.
  let c2 = web.client(web.ClientOptions { max_redirects: 2, .. })?
  let e_max = await web.client_request_at(c2, "ADDR_A", http.get("/chain-1"), 0)
  assert e_max == Err("too many redirects")

  // Missing Location, disallowed scheme, and unescaped whitespace in Location (B7) -> Err.
  assert (await web.client_request_at(c, "ADDR_A", http.get("/no-loc"), 0)).is_err()
  assert (await web.client_request_at(c, "ADDR_A", http.get("/bad-scheme"), 0)).is_err()
  assert (await web.client_request_at(c, "ADDR_A", http.get("/space-loc"), 0)).is_err()
  assert (await web.fetch_at(c, "http://localhost:PORT_B/a b", http.get("/"), 0)).is_err()

  println("redirects_ok")
  Ok(())
}
"#
    .replace("ADDR_A", &addr_a)
    .replace("ADDR_B", &addr_b)
    .replace("PORT_B", &port_b);

    assert_eq!(run(&src, &policy), "redirects_ok\n");
    assert_eq!(disallowed_hits.load(std::sync::atomic::Ordering::SeqCst), 0);
}

#[test]
fn http_client_https_downgrade_and_secure_cookies() {
    let plain_addr = spawn_raw_http_server(|_, _, _| {
        b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nPLAIN".to_vec()
    });
    let tls_addr = address();
    let dir = tempfile::tempdir().unwrap();
    let cert = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
    fs::write(dir.path().join("cert.der"), cert.cert.der()).unwrap();
    fs::write(dir.path().join("key.der"), cert.signing_key.serialize_der()).unwrap();
    let rules = json!({
        "listen": [&tls_addr],
        "network": [&tls_addr, &plain_addr],
        "tls": [{"address": &tls_addr, "name": "localhost", "ca_der": cert.cert.der().as_ref()}],
        "tls_listen": [{"address": &tls_addr, "certificate": "cert.der", "key": "key.der"}]
    });
    let file = dir.path().join("policy.json");
    fs::write(&file, rules.to_string()).unwrap();
    let policy = Policy::load(file.to_str().unwrap()).unwrap();

    let src = r#"
import std.bytes
import std.http
import std.web

fn handle(req: http.Request) -> http.Response {
  if req.path == "/downgrade" {
    return http.with_header(http.empty(302), "location", "http://PLAIN_ADDR/secret")
  }
  if req.path == "/login" {
    let r = http.with_header(http.empty(302), "location", "/me")
    return http.with_header(r, "set-cookie", "s=topsecret; Path=/; Secure; HttpOnly")
  }
  if req.path == "/me" {
    let c = req.header("cookie").unwrap_or("none")
    return http.text(200, "me:" + c).unwrap_or(http.empty(500))
  }
  http.empty(404)
}

async fn server_task(s: HttpServer) -> Result[Unit, String] effects { Async, Network } {
  await web.serve(s, handle, 3)
}

async fn client_task() -> Result[Unit, String] effects { Async, Network } {
  let c = web.client(web.ClientOptions { max_redirects: 3, use_cookies: true, .. })?
  // 1. HTTPS -> HTTP downgrade MUST return Err even when plain_addr IS in policy.network!
  let down = await web.client_https_at(c, "localhost", "TLS_ADDR", http.get("/downgrade"), 1000)
  assert down == Err("refusing HTTPS to HTTP downgrade redirect")

  // 2. HTTPS same-origin relative redirect works WITHOUT policy.dns and sends Secure cookie!
  let ok = await web.client_https_at(c, "localhost", "TLS_ADDR", http.get("/login"), 1000)?
  assert ok.response.status == 200 && ok.redirects == 1
  assert bytes.from_utf8(ok.response.body)? == "me:s=topsecret"

  // 3. The Secure cookie stored in the jar is NEVER sent over plain http://!
  assert ok.client.cookies.header_for("localhost", "/me", false, 1000) == None
  assert ok.client.cookies.header_for("localhost", "/me", true, 1000) == Some("s=topsecret")
  Ok(())
}

async fn main() -> Result[Unit, String] effects { Async, Console, Network } {
  let s = await Https.listen("TLS_ADDR")?
  let pair = await Task.join(server_task(s), client_task())
  assert pair[0].is_ok() && pair[1].is_ok()
  await Http.close(s)?
  println("https_client_ok")
  Ok(())
}
"#
    .replace("TLS_ADDR", &tls_addr)
    .replace("PLAIN_ADDR", &plain_addr);

    assert_eq!(run(&src, &policy), "https_client_ok\n");
}

#[test]
fn http_client_auto_decompress_and_bomb_limit() {
    use flate2::{Compression, write::GzEncoder};
    use std::io::Write;

    let gzip = |input: &[u8]| {
        let mut enc = GzEncoder::new(Vec::new(), Compression::default());
        enc.write_all(input).unwrap();
        enc.finish().unwrap()
    };
    let hello_gz = gzip(b"hello compressed world");
    // 64 KiB of zeroes compresses to ~90 bytes!
    let bomb_gz = gzip(&vec![b'A'; 65536]);
    assert!(bomb_gz.len() < 256);

    let addr = spawn_raw_http_server(move |req_line, headers, _| {
        let target = req_line.split_whitespace().nth(1).unwrap_or("");
        let ae = headers
            .iter()
            .find(|(k, _)| k == "accept-encoding")
            .map(|(_, v)| v.as_str())
            .unwrap_or("none");
        let (status, extra_hdrs, body): (&str, String, Vec<u8>) = match target {
            "/gz" => (
                "200 OK",
                format!("Content-Encoding: gzip\r\nX-Seen-AE: {ae}\r\n"),
                hello_gz.clone(),
            ),
            "/bomb" => (
                "200 OK",
                "Content-Encoding: gzip\r\n".into(),
                bomb_gz.clone(),
            ),
            "/corrupt" => (
                "200 OK",
                "Content-Encoding: gzip\r\n".into(),
                vec![0x1f, 0x8b, 0x00, 0xff, 0xee],
            ),
            "/head-gz" => ("200 OK", "Content-Encoding: gzip\r\n".into(), Vec::new()),
            _ => (
                "200 OK",
                format!("X-Seen-AE: {ae}\r\n"),
                b"0123456789".to_vec(),
            ),
        };
        let mut resp = format!(
            "HTTP/1.1 {status}\r\n{extra_hdrs}Content-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        )
        .into_bytes();
        resp.extend_from_slice(&body);
        resp
    });

    let policy: Policy = serde_json::from_value(json!({ "network": [&addr] })).unwrap();
    let src = r#"
import std.bytes
import std.http
import std.web

async fn main() -> Result[Unit, String] effects { Async, Console, Network } {
  // auto_decompress = false leaves gzip body untouched and sends no Accept-Encoding.
  let raw_c = web.client(web.client_options())?
  let r_raw = await web.client_request_at(raw_c, "ADDR", http.get("/gz"), 0)?
  assert r_raw.response.header("x-seen-ae") == Some("none")
  assert r_raw.response.header("content-encoding") == Some("gzip")
  assert r_raw.response.body[0] == 31 && r_raw.response.body[1] == 139

  // auto_decompress = true sends Accept-Encoding: gzip and decodes response.
  let c = web.client(web.ClientOptions { auto_decompress: true, max_response_bytes: 512, .. })?
  let r_gz = await web.client_request_at(c, "ADDR", http.get("/gz"), 0)?
  assert r_gz.response.header("x-seen-ae") == Some("gzip")
  assert r_gz.response.header("content-encoding") == None
  assert bytes.from_utf8(r_gz.response.body)? == "hello compressed world"

  // Caller-provided Accept-Encoding is preserved.
  let r_id = await web.client_request_at(c, "ADDR", http.get("/plain").with_header("accept-encoding", "identity"), 0)?
  assert r_id.response.header("x-seen-ae") == Some("identity")

  // Small compressed bomb (~90 bytes) expanding to 64 KiB fails cleanly at max_response_bytes (512)!
  let r_bomb = await web.client_request_at(c, "ADDR", http.get("/bomb"), 0)
  assert r_bomb == Err("decompressed data exceeds limit")

  // Corrupt gzip fails cleanly.
  assert (await web.client_request_at(c, "ADDR", http.get("/corrupt"), 0)).is_err()

  // HEAD response with Content-Encoding: gzip and empty body succeeds and preserves metadata headers.
  let r_head = await web.client_request_at(c, "ADDR", http.request("HEAD", "/head-gz"), 0)?
  assert r_head.response.status == 200 && r_head.response.body.is_empty()
  assert r_head.response.header("content-encoding") == Some("gzip")
  assert r_head.response.header("content-length") == Some("0")

  // Uncompressed response larger than max_response_bytes fails.
  let tiny = web.client(web.ClientOptions { max_response_bytes: 5, .. })?
  assert (await web.client_request_at(tiny, "ADDR", http.get("/plain"), 0)).is_err()

  println("decompress_ok")
  Ok(())
}
"#
    .replace("ADDR", &addr);

    assert_eq!(run(&src, &policy), "decompress_ok\n");
}

#[test]
fn http_client_proxy_policy_and_env_isolation() {
    use flate2::{Compression, write::GzEncoder};
    use std::io::Write;

    let mut enc = GzEncoder::new(Vec::new(), Compression::default());
    enc.write_all(b"proxied-gzip").unwrap();
    let gz_body = enc.finish().unwrap();

    // Explicit proxy server (granted in policy.network).
    let target_ok_addr = address();
    let target_ok_port = target_ok_addr.rsplit_once(':').unwrap().1.to_owned();
    let target_hop2_addr = address();
    let target_hop2_port = target_hop2_addr.rsplit_once(':').unwrap().1.to_owned();
    let target_denied_addr = address();
    let target_denied_port = target_denied_addr.rsplit_once(':').unwrap().1.to_owned();
    let target_hop2_port_c = target_hop2_port.clone();
    let target_denied_port_c = target_denied_port.clone();
    let target_denied_addr_c = target_denied_addr.clone();
    let unpermitted_proxy_forwards = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let unpermitted_forwards_c = unpermitted_proxy_forwards.clone();
    let proxy_addr = spawn_raw_http_server(move |req_line, headers, body| {
        let mut parts = req_line.split_whitespace();
        let method = parts.next().unwrap_or("");
        let target = parts.next().unwrap_or("");
        let host = headers
            .iter()
            .find(|(k, _)| k == "host")
            .map(|(_, v)| v.as_str())
            .unwrap_or("none");
        let cookie = headers
            .iter()
            .find(|(k, _)| k == "cookie")
            .map(|(_, v)| v.as_str())
            .unwrap_or("none");
        if target.contains(&format!(":{target_denied_port_c}/"))
            || target.contains("denied.invalid")
        {
            unpermitted_forwards_c.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
        if target.ends_with("/chunked") {
            let chunk = format!("{method} {target} host={host} cookie={cookie}");
            return format!(
                "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nSet-Cookie: px=1; Path=/\r\nConnection: close\r\n\r\n{:x}\r\n{}\r\n0\r\n\r\n",
                chunk.len(),
                chunk
            )
            .into_bytes();
        }
        if target.ends_with("/gz") {
            let mut resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                gz_body.len()
            )
            .into_bytes();
            resp.extend_from_slice(&gz_body);
            return resp;
        }
        if target.ends_with("/redir-ok") {
            return format!(
                "HTTP/1.1 302 Found\r\nLocation: http://localhost:{target_hop2_port_c}/landed\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            )
            .into_bytes();
        }
        if target.ends_with("/redir-denied-port") {
            return format!(
                "HTTP/1.1 302 Found\r\nLocation: http://localhost:{target_denied_port_c}/secret\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            )
            .into_bytes();
        }
        if target.ends_with("/redir-denied-dns") {
            return format!(
                "HTTP/1.1 302 Found\r\nLocation: http://denied.invalid:{target_hop2_port_c}/secret\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            )
            .into_bytes();
        }
        if target.ends_with("/redir-ip") {
            return format!(
                "HTTP/1.1 302 Found\r\nLocation: http://{target_denied_addr_c}/secret\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            )
            .into_bytes();
        }
        if target.ends_with("/redir-space") {
            return b"HTTP/1.1 302 Found\r\nLocation: /a b\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec();
        }
        if target.ends_with("/not-modified") {
            return b"HTTP/1.1 304 Not Modified\r\nContent-Length: 123\r\nContent-Encoding: gzip\r\nConnection: close\r\n\r\n".to_vec();
        }
        if target.ends_with("/head-bad-cl") {
            return b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nContent-Length: 10\r\nConnection: close\r\n\r\n".to_vec();
        }
        if target.ends_with("/te-gzip-chunked") {
            return b"HTTP/1.1 200 OK\r\nTransfer-Encoding: gzip, chunked\r\nConnection: close\r\n\r\n5\r\nhello\r\n0\r\n\r\n".to_vec();
        }
        if target.ends_with("/te-double-chunked") {
            return b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked, chunked\r\nConnection: close\r\n\r\n5\r\nhello\r\n0\r\n\r\n".to_vec();
        }
        if target.ends_with("/smuggle") {
            return b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nContent-Length: 5\r\nConnection: close\r\n\r\n5\r\nhello\r\n0\r\n\r\n".to_vec();
        }
        let body_str = String::from_utf8_lossy(body);
        let payload = format!("{method} {target} host={host} body={body_str}");
        format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            payload.len(),
            payload
        )
        .into_bytes()
    });

    // Unlisted proxy server: NEVER added to policy.network!
    let blocked_hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let blocked_hits_clone = blocked_hits.clone();
    let blocked_proxy = spawn_raw_http_server(move |_, _, _| {
        blocked_hits_clone.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\nNOPE".to_vec()
    });

    // Direct server for verifying HTTP_PROXY / HTTPS_PROXY env vars are ignored.
    let direct_addr = spawn_raw_http_server(|_, _, _| {
        b"HTTP/1.1 200 OK\r\nContent-Length: 6\r\nConnection: close\r\n\r\nDIRECT".to_vec()
    });

    // Policy grants proxy_addr, direct_addr, target_ok_addr, target_hop2_addr + dns:["localhost"]
    // — NOT blocked_proxy and NOT target_denied_addr!
    let policy: Policy = serde_json::from_value(json!({
        "network": [&proxy_addr, &direct_addr, &target_ok_addr, &target_hop2_addr],
        "dns": ["localhost"]
    }))
    .unwrap();

    let src = r#"
import std.bytes
import std.http
import std.web

async fn main() -> Result[Unit, String] effects { Async, Console, Network } {
  // Invalid proxy URLs rejected upfront.
  assert web.client(web.ClientOptions { proxy: Some("https://127.0.0.1:8080"), .. }).is_err()
  assert web.client(web.ClientOptions { proxy: Some("http://127.0.0.1"), .. }).is_err()
  assert web.client(web.ClientOptions { proxy: Some("http://u:p@127.0.0.1:8080"), .. }).is_err()

  // Allowed proxy + allowed destination: sends absolute-form HTTP/1.1 request, handles chunked + cookies + gzip.
  let c = web.client(web.ClientOptions {
    max_redirects: 3,
    proxy: Some("http://PROXY_ADDR"),
    use_cookies: true,
    auto_decompress: true,
    ..
  })?
  let r1 = await web.fetch_at(c, "http://localhost:PORT_OK/chunked", http.get("/"), 1000)?
  assert r1.response.status == 200
  assert bytes.from_utf8(r1.response.body)? == "GET http://localhost:PORT_OK/chunked host=localhost:PORT_OK cookie=none"

  // Second request through proxy carries the cookie stored for localhost!
  let r2 = await web.fetch_at(r1.client, "http://localhost:PORT_OK/chunked", http.get("/"), 1000)?
  assert bytes.from_utf8(r2.response.body)? == "GET http://localhost:PORT_OK/chunked host=localhost:PORT_OK cookie=px=1"

  // POST body through proxy + gzip response through proxy.
  let r3 = await web.fetch_at(r2.client, "http://localhost:PORT_OK/echo", http.post("/").with_text_body("abc")?, 1000)?
  assert bytes.from_utf8(r3.response.body)? == "POST http://localhost:PORT_OK/echo host=localhost:PORT_OK body=abc"
  let r4 = await web.fetch_at(r3.client, "http://localhost:PORT_OK/gz", http.get("/"), 1000)?
  assert bytes.from_utf8(r4.response.body)? == "proxied-gzip"

  // B2: Proxied redirect to policy-authorized target succeeds; unpermitted targets ALWAYS return Err!
  let r_redir_ok = await web.fetch_at(r4.client, "http://localhost:PORT_OK/redir-ok", http.get("/"), 1000)?
  assert r_redir_ok.response.status == 200 && r_redir_ok.redirects == 1
  assert bytes.from_utf8(r_redir_ok.response.body)? == "GET http://localhost:PORT_HOP2/landed host=localhost:PORT_HOP2 body="
  assert (await web.fetch_at(r4.client, "http://localhost:PORT_OK/redir-denied-port", http.get("/"), 1000)).is_err()
  assert (await web.fetch_at(r4.client, "http://localhost:PORT_OK/redir-denied-dns", http.get("/"), 1000)).is_err()
  assert (await web.fetch_at(r4.client, "http://localhost:PORT_OK/redir-ip", http.get("/"), 1000)).is_err()
  assert (await web.fetch_at(r4.client, "http://127.0.0.1:PORT_OK/echo", http.get("/"), 1000)).is_err()

  // B6: Framing validation — 304 + Content-Length: 123 accepted (preserving headers);
  // HEAD with conflicting CL, TE: gzip, chunked, TE: chunked, chunked, and TE+CL rejected!
  let r304 = await web.fetch_at(r4.client, "http://localhost:PORT_OK/not-modified", http.get("/"), 1000)?
  assert r304.response.status == 304 && r304.response.body.is_empty()
  assert r304.response.header("content-length") == Some("123")
  assert r304.response.header("content-encoding") == Some("gzip")
  assert (await web.fetch_at(r4.client, "http://localhost:PORT_OK/head-bad-cl", http.request("HEAD", "/"), 1000)).is_err()
  assert (await web.fetch_at(r4.client, "http://localhost:PORT_OK/te-gzip-chunked", http.get("/"), 1000)).is_err()
  assert (await web.fetch_at(r4.client, "http://localhost:PORT_OK/te-double-chunked", http.get("/"), 1000)).is_err()
  assert (await web.fetch_at(r4.client, "http://localhost:PORT_OK/smuggle", http.get("/"), 1000)).is_err()

  // B7: Unescaped whitespace in proxied URL and proxied redirect Location rejected!
  assert (await web.fetch_at(r4.client, "http://localhost:PORT_OK/a b", http.get("/"), 1000)).is_err()
  assert (await web.fetch_at(r4.client, "http://localhost:PORT_OK/redir-space", http.get("/"), 1000)).is_err()

  // HTTPS via plaintext HTTP proxy rejected (no plaintext fallback).
  let r_https = await web.fetch_at(r4.client, "https://localhost:443/x", http.get("/"), 1000)
  assert r_https == Err("HTTPS via HTTP proxy (CONNECT tunnel) is not supported")

  // Blocked proxy (not in policy.network) fails with permission denied!
  let c_blocked = web.client(web.ClientOptions { proxy: Some("http://BLOCKED_PROXY"), .. })?
  let r_blocked = await web.fetch_at(c_blocked, "http://localhost:PORT_OK/x", http.get("/"), 1000)
  assert r_blocked == Err("permission denied: Tcp.connect")

  // Without explicit proxy, direct request ignores HTTP_PROXY / HTTPS_PROXY env vars!
  let c_direct = web.client(web.client_options())?
  let r_direct = await web.client_request_at(c_direct, "DIRECT_ADDR", http.get("/"), 1000)?
  assert bytes.from_utf8(r_direct.response.body)? == "DIRECT"

  println("proxy_ok")
  Ok(())
}
"#
    .replace("PROXY_ADDR", &proxy_addr)
    .replace("BLOCKED_PROXY", &blocked_proxy)
    .replace("DIRECT_ADDR", &direct_addr)
    .replace("PORT_OK", &target_ok_port)
    .replace("PORT_HOP2", &target_hop2_port);

    assert_eq!(run(&src, &policy), "proxy_ok\n");
    assert_eq!(blocked_hits.load(std::sync::atomic::Ordering::SeqCst), 0);
    assert_eq!(
        unpermitted_proxy_forwards.load(std::sync::atomic::Ordering::SeqCst),
        0
    );
}

#[test]
fn http_client_clock_refresh_and_cookie_header_cap() {
    let addr = spawn_raw_http_server(|req_line, headers, _| {
        let target = req_line.split_whitespace().nth(1).unwrap_or("");
        let cookie = headers
            .iter()
            .find(|(k, _)| k == "cookie")
            .map(|(_, v)| v.as_str())
            .unwrap_or("none");
        match target {
            "/start" => b"HTTP/1.1 302 Found\r\nLocation: /delay\r\nSet-Cookie: short=alive; Path=/; Max-Age=1\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec(),
            "/delay" => {
                // Verify cookie was sent while still fresh, then sleep past Max-Age=1!
                assert_eq!(cookie, "short=alive");
                std::thread::sleep(std::time::Duration::from_millis(1150));
                b"HTTP/1.1 302 Found\r\nLocation: /after\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec()
            }
            "/after" => {
                let payload = format!("after:{cookie}");
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
                    payload.len()
                )
                .into_bytes()
            }
            _ => b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_vec(),
        }
    });

    let policy: Policy = serde_json::from_value(json!({
        "clock": true,
        "network": [&addr]
    }))
    .unwrap();

    let src = r#"
import std.bytes
import std.http
import std.web

async fn main() -> Result[Unit, String] effects { Async, Clock, Console, Network } {
  // B5: Clock-aware fetch refreshes Clock.now_millis() on every hop across a delayed redirect.
  let c = web.client(web.ClientOptions { max_redirects: 5, use_cookies: true, .. })?
  let r = await web.client_request(c, "ADDR", http.get("/start"))?
  assert r.response.status == 200 && r.redirects == 2
  assert bytes.from_utf8(r.response.body)? == "after:none"

  // B8: Combined manual (8190 bytes) + jar ("; a=1") Cookie header exceeding 8192 bytes returns Err!
  let mut jar = http.cookie_jar()
  jar = jar.store_set_cookie("a=1; Path=/", "127.0.0.1", "/", false, 1000)
  let c_cap = web.client_with_cookies(web.ClientOptions { use_cookies: true, .. }, jar)?
  let big_val = "x".repeat(8188)
  let manual_8190 = "m=" + big_val
  assert manual_8190.byte_len() == 8190
  let over = await web.client_request_at(c_cap, "ADDR", http.get("/ok").with_header("cookie", manual_8190), 1000)
  assert over == Err("Cookie header exceeds 8192 bytes")

  println("clock_and_cap_ok")
  Ok(())
}
"#
    .replace("ADDR", &addr);

    assert_eq!(run(&src, &policy), "clock_and_cap_ok\n");
}

#[test]
fn http_client_hostname_enforces_body_limit_and_receive_limit() {
    let addr = spawn_raw_http_server(|req_line, headers, body| {
        let target = req_line.split_whitespace().nth(1).unwrap_or("");
        let host = headers
            .iter()
            .find(|(k, _)| k == "host")
            .map(|(_, v)| v.as_str())
            .unwrap_or("none");
        if target == "/big" {
            let big = "R".repeat(2048);
            return format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{big}",
                big.len()
            )
            .into_bytes();
        }
        let payload = format!("host={host} len={}", body.len());
        format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
            payload.len()
        )
        .into_bytes()
    });
    let port = addr.rsplit_once(':').unwrap().1.to_owned();
    let policy: Policy = serde_json::from_value(json!({
        "network": [&addr],
        "dns": ["localhost"],
        "body_limit": 1024,
        "receive_limit": 1024
    }))
    .unwrap();

    let src = r#"
import std.bytes
import std.http
import std.web

async fn main() -> Result[Unit, String] effects { Async, Console, Network } {
  let c = web.client(web.client_options())?

  // Small POST to hostname succeeds and preserves Host: localhost:<port>.
  let small = "a".repeat(512)
  let r_ok = await web.fetch_at(c, "http://localhost:PORT/echo", http.post("/").with_text_body(small)?, 0)?
  assert bytes.from_utf8(r_ok.response.body)? == "host=localhost:PORT len=512"

  // 2048-byte POST exceeds policy body_limit (1024) on BOTH hostname and numeric IP identically!
  let big_body = "b".repeat(2048)
  let e_host_post = await web.fetch_at(c, "http://localhost:PORT/echo", http.post("/").with_text_body(big_body)?, 0)
  let e_ip_post = await web.fetch_at(c, "http://ADDR/echo", http.post("/").with_text_body(big_body)?, 0)
  assert e_host_post.is_err() && e_host_post == e_ip_post

  // 2048-byte response exceeds policy receive_limit (1024) on BOTH hostname and numeric IP identically!
  let e_host_recv = await web.fetch_at(c, "http://localhost:PORT/big", http.get("/"), 0)
  let e_ip_recv = await web.fetch_at(c, "http://ADDR/big", http.get("/"), 0)
  assert e_host_recv.is_err() && e_host_recv == e_ip_recv

  // Duplicate and invalid Host headers are rejected.
  let dup = http.get("/echo").with_header("Host", "a.local").with_header("host", "b.local")
  assert (await web.fetch_at(c, "http://localhost:PORT/echo", dup, 0)).is_err()
  let bad = http.get("/echo").with_header("Host", "bad host")
  assert (await web.fetch_at(c, "http://localhost:PORT/echo", bad, 0)).is_err()

  println("limits_ok")
  Ok(())
}
"#
    .replace("ADDR", &addr)
    .replace("PORT", &port);

    assert_eq!(run(&src, &policy), "limits_ok\n");
}

// ---- ADR 0392: HTTP server extensions (#763) ------------------------------

#[test]
fn same_port_http_and_websocket_upgrade_plain_and_tls() {
    use std::io::{Read, Write};

    // 1. Plain HTTP + WebSocket coexistence, extra headers, invalid upgrades,
    //    and non-websocket Upgrade rejection (405).
    let addr = address();
    let policy: Policy = serde_json::from_value(grants(&addr)).unwrap();

    // Send raw malformed upgrade requests + a non-ws Upgrade: h2c in parallel
    // with the Shiki client after the server binds.
    let raw_addr = addr.clone();
    let raw_peer = std::thread::spawn(move || {
        // Wait for server to bind.
        let connect_with_retry = || {
            for _ in 0..100 {
                if let Ok(s) = std::net::TcpStream::connect(&raw_addr) {
                    let _ = s.set_read_timeout(Some(std::time::Duration::from_secs(5)));
                    return s;
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            panic!("server never bound");
        };
        let send_raw = |req: &str| -> String {
            let mut s = connect_with_retry();
            s.write_all(req.as_bytes()).unwrap();
            let mut buf = [0u8; 512];
            let n = s.read(&mut buf).unwrap_or(0);
            String::from_utf8_lossy(&buf[..n]).into_owned()
        };
        // Non-websocket upgrade must still be rejected with 405 by transport.
        let r_h2c = send_raw(
            "GET /hello HTTP/1.1\r\nHost: localhost\r\nConnection: Upgrade\r\nUpgrade: h2c\r\n\r\n",
        );
        // Missing Sec-WebSocket-Key -> handler tries upgrade, gets Err, sends 400.
        let r_bad_key = send_raw(
            "GET /ws HTTP/1.1\r\nHost: localhost\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\n\r\n",
        );
        // Wrong Sec-WebSocket-Version: 12 -> handler tries upgrade, gets Err, sends 426.
        let r_bad_ver = send_raw(
            "GET /ws HTTP/1.1\r\nHost: localhost\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 12\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n",
        );
        (r_h2c, r_bad_key, r_bad_ver)
    });

    let src = r#"
import std.bytes
import std.http
import std.web

async fn accept_one(server: HttpServer) -> Result[web.Incoming, String] effects { Async, Network } {
  loop {
    match await web.accept(server)? {
      Some(item) => return Ok(item),
      None => (),
    }
  }
}

async fn server_loop(server: HttpServer) -> Result[Unit, String] effects { Async, Network } {
  // Handle 5 requests total: 2 raw invalid upgrades + 1 HTTP GET + 1 /not-ws + 1 /ws upgrade.
  for _ in 0..<5 {
    let item = await accept_one(server)?
    if item.request.path == "/ws" {
      assert item.is_websocket_upgrade()
      // Reserved header injection must be rejected without closing the exchange.
      assert (await web.upgrade_websocket_with_headers(item, [("sec-websocket-accept", "evil")])).is_err()
      assert (await web.upgrade_websocket_with_headers(item, [("connection", "close")])).is_err()
      match await web.upgrade_websocket_with_headers(item, [("x-ws-route", "echo")]) {
        Ok(ws) => {
          let txt = (await WebSocket.recv_text(ws))?.unwrap_or("")
          (await WebSocket.send_text(ws, "echo:" + txt))?
          let bin = (await WebSocket.recv_binary(ws))?.unwrap_or([])
          (await WebSocket.send_binary(ws, bin.reverse()))?
          (await WebSocket.close(ws))?
        },
        Err(msg) => {
          let code = if msg.contains("Version") { 426 } else { 400 }
          (await web.respond(item, http.text(code, msg)?))?
        },
      }
    } else if item.request.path == "/hello" {
      assert !item.is_websocket_upgrade()
      // Upgrading a normal HTTP request must fail and keep exchange answerable.
      assert (await web.upgrade_websocket(item)).is_err()
      (await web.respond(item, http.text(200, "http-ok")?))?
    } else {
      (await web.respond(item, http.empty(404)))?
    }
  }
  Ok(())
}

async fn client_task() -> Result[Unit, String] effects { Async, Network, Console } {
  // Ordinary HTTP route on same port.
  let r1 = (await web.request("ADDR", http.get("/hello")))?
  assert r1.status == 200 && bytes.from_utf8(r1.body)? == "http-ok"

  // WebSocket attempt on non-WS route gets 404 (handshake fails cleanly).
  assert (await WebSocket.connect("ADDR", "/not-ws")).is_err()

  // WebSocket upgrade on /ws succeeds with bidirectional text & binary echo.
  let ws = (await WebSocket.connect("ADDR", "/ws"))?
  (await WebSocket.send_text(ws, "hello-ws"))?
  let reply_txt = (await WebSocket.recv_text(ws))?
  assert reply_txt == Some("echo:hello-ws")
  (await WebSocket.send_binary(ws, [1, 2, 3, 4]))?
  let reply_bin = (await WebSocket.recv_binary(ws))?
  assert reply_bin == Some([4, 3, 2, 1])
  (await WebSocket.close(ws))?
  println("plain_ok")
  Ok(())
}

async fn main() -> Result[Unit, String] effects { Async, Network, Console } {
  let server = (await Http.listen("ADDR"))?
  defer { let _ = await Http.close(server) }
  let res = await Task.join(server_loop(server), client_task())
  res[0]?
  res[1]?
  Ok(())
}
"#
    .replace("ADDR", &addr);
    assert_eq!(run(&src, &policy), "plain_ok\n");
    let (r_h2c, r_bad_key, r_bad_ver) = raw_peer.join().unwrap();
    assert!(r_h2c.starts_with("HTTP/1.1 405 "), "r_h2c={r_h2c:?}");
    assert!(
        r_bad_key.starts_with("HTTP/1.1 400 "),
        "r_bad_key={r_bad_key:?}"
    );
    assert!(
        r_bad_ver.starts_with("HTTP/1.1 426 "),
        "r_bad_ver={r_bad_ver:?}"
    );

    // 2. TLS Https.listen: HTTP/2 request cleanly rejects upgrade_websocket,
    //    while wss:// (HTTP/1.1 ALPN) upgrades on the same port and serve_stream works!
    let tls_addr = address();
    let dir = tempfile::tempdir().unwrap();
    let cert = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
    fs::write(dir.path().join("cert.der"), cert.cert.der()).unwrap();
    fs::write(dir.path().join("key.der"), cert.signing_key.serialize_der()).unwrap();
    let tls_policy_file = dir.path().join("policy.json");
    fs::write(
        &tls_policy_file,
        json!({
            "listen": [&tls_addr],
            "network": [&tls_addr],
            "tls": [{"address": &tls_addr, "name": "localhost", "ca_der": cert.cert.der().as_ref()}],
            "tls_listen": [{"address": &tls_addr, "certificate": "cert.der", "key": "key.der"}]
        })
        .to_string(),
    )
    .unwrap();
    let tls_policy = Policy::load(tls_policy_file.to_str().unwrap()).unwrap();

    let tls_src = r#"
import std.bytes
import std.http
import std.web

async fn stream_handler(item: web.StreamIncoming) -> Result[Unit, String] effects { Async, Network } {
  if item.path == "/h2-try-ws" {
    let err = await web.upgrade_stream_websocket(item)
    assert err.is_err()
    let msg = err.err().unwrap_or("")
    assert msg.contains("HTTP/1.1")
    return await web.respond_whole(item, http.text(426, msg)?)
  }
  if item.path == "/ws" && item.is_websocket_upgrade() {
    let ws = (await web.upgrade_stream_websocket(item))?
    let msg = (await WebSocket.recv_text(ws))?.unwrap_or("")
    (await WebSocket.send_text(ws, "tls:" + msg))?
    return await WebSocket.close(ws)
  }
  await web.respond_whole(item, http.text(200, "h2-ok")?)
}

async fn tls_client() -> Result[Unit, String] effects { Async, Network, Console } {
  let h2 = (await Http2.connect("localhost", "ADDR"))?
  assert (await Http.protocol(h2))? == "HTTP/2"
  let r_try = (await web.send(h2, http.get("/h2-try-ws")))?
  assert r_try.status == 426
  // HTTP/2 connection stays healthy after clean upgrade refusal.
  let r_ok = (await web.send(h2, http.get("/hello")))?
  assert r_ok.status == 200 && bytes.from_utf8(r_ok.body)? == "h2-ok"
  (await Http.disconnect(h2))?

  // Same TLS port accepts wss:// upgrade over HTTP/1.1 ALPN!
  let ws = (await WebSocket.connect_tls("localhost", "ADDR", "/ws"))?
  (await WebSocket.send_text(ws, "secure"))?
  assert (await WebSocket.recv_text(ws))? == Some("tls:secure")
  (await WebSocket.close(ws))?
  println("tls_ok")
  Ok(())
}

async fn main() -> Result[Unit, String] effects { Async, Network, Console } {
  let server = (await web.listen_stream_tls("ADDR", web.stream_options()))?
  defer { let _ = await Http.close(server) }
  let res = await Task.join(
    web.serve_stream(server, stream_handler, web.ServeOptions { count: 3, limit: 4, .. }),
    tls_client(),
  )
  res[0]?
  res[1]?
  Ok(())
}
"#
    .replace("ADDR", &tls_addr);
    assert_eq!(run(&tls_src, &tls_policy), "tls_ok\n");
}

#[test]
fn public_accept_reports_the_tcp_peer_even_after_request_only_serving() {
    use std::io::{Read, Write};
    let addr = address();
    let policy = serde_json::from_value(grants(&addr)).unwrap();
    let src = r#"
import std.http
import std.web

async fn handler(req: http.Request) -> Result[http.Response, String] effects { Async } {
  if req.path == "/fail" { return Err("failed") }
  assert req.path == "/next"
  assert http.header_values(req.headers, "X-Test") == ["one", "two"]
  Ok(http.empty(204))
}
async fn main() -> Result[Unit, String] effects { Async, Console, Network } {
  let server = await Http.listen("ADDR")?
  assert (await web.serve_async(server, handler, 1)) == Err("failed")
  await web.serve_concurrent(server, handler, web.ServeOptions { count: 1, .. })?
  let item = (await web.accept(server)?).ok_or("no peer")?
  assert item.request.path == "/peer"
  println(item.remote_addr)
  await web.respond(item, http.empty(204))?
  await Http.close(server)
}"#
    .replace("ADDR", &addr);
    let client = std::thread::spawn(move || {
        let mut socket = connect_when_ready(&addr);
        let peer = socket.local_addr().unwrap();
        socket
            .set_read_timeout(Some(std::time::Duration::from_secs(5)))
            .unwrap();
        socket.write_all(
            b"GET /fail HTTP/1.1\r\nHost: test\r\n\r\n\
              GET /next HTTP/1.1\r\nHost: test\r\nX-Test: one\r\nX-Test: two\r\n\r\n\
              GET /peer HTTP/1.1\r\nHost: test\r\nX-Forwarded-For: 192.0.2.1\r\nConnection: close\r\n\r\n",
        ).unwrap();
        let mut replies = String::new();
        socket.read_to_string(&mut replies).unwrap();
        let statuses: Vec<_> = replies
            .lines()
            .filter_map(|s| s.strip_prefix("HTTP/1.1 "))
            .map(|s| &s[..3])
            .collect();
        assert_eq!(statuses, ["500", "204", "204"]);
        peer
    });
    let output = run(&src, &policy);
    assert_eq!(output, format!("{}\n", client.join().unwrap()));
}

#[test]
fn remote_addr_on_incoming_and_stream_incoming_preserves_pure_request() {
    let addr = address();
    let policy: Policy = serde_json::from_value(grants(&addr)).unwrap();
    let src = r#"
import std.bytes
import std.http
import std.web

async fn accept_one(server: HttpServer) -> Result[web.Incoming, String] effects { Async, Network } {
  loop {
    match await web.accept(server)? {
      Some(item) => return Ok(item),
      None => (),
    }
  }
}

async fn accept_stream_one(server: HttpServer) -> Result[web.StreamIncoming, String] effects { Async, Network } {
  loop {
    match await web.accept_stream(server)? {
      Some(item) => return Ok(item),
      None => (),
    }
  }
}

async fn serve_peer_once(server: HttpServer) -> Result[String, String] effects { Async, Network } {
  let item = await accept_one(server)?
  let via_fn = await web.remote_addr(item.exchange)?
  assert item.remote_addr == via_fn
  assert item.remote_addr.starts_with("127.0.0.1:")
  (await web.respond(item, http.text(200, item.remote_addr)?))?
  Ok(item.remote_addr)
}

async fn fetch_body(path: String) -> Result[String, String] effects { Async, Network } {
  let r = (await web.request("ADDR", http.get(path)))?
  bytes.from_utf8(r.body)
}

async fn serve_stream_peer_once(server: HttpServer) -> Result[String, String] effects { Async, Network } {
  let item = await accept_stream_one(server)?
  assert item.remote_addr.starts_with("127.0.0.1:")
  (await web.respond_whole(item, http.text(200, item.remote_addr)?))?
  Ok(item.remote_addr)
}

async fn main() -> Result[Unit, String] effects { Async, Network, Console } {
  // Pure http.Request construction remains untouched.
  let pure = http.Request { method: "GET", path: "/pure", headers: [], body: [] }
  assert pure.method == "GET" && pure.path == "/pure"

  let server = (await Http.listen("ADDR"))?
  defer { let _ = await Http.close(server) }

  let pair1 = await Task.join(serve_peer_once(server), fetch_body("/one"))
  let p1 = pair1[0]?
  let b1 = pair1[1]?
  assert p1 == b1

  let pair2 = await Task.join(serve_stream_peer_once(server), fetch_body("/two"))
  let p2 = pair2[0]?
  let b2 = pair2[1]?
  assert p2 == b2
  println("remote_addr_ok")
  Ok(())
}
"#
    .replace("ADDR", &addr);
    assert_eq!(run(&src, &policy), "remote_addr_ok\n");
}

#[test]
fn configurable_limits_policy_caps_and_boundaries() {
    // 1. Policy fail-closed validation.
    for bad in [
        json!({"http_max_connections": 0}),
        json!({"http_max_connections": 1025}),
        json!({"http_max_h2_streams": 0}),
        json!({"http_max_h2_streams": 257}),
        json!({"http_max_handlers": 0}),
        json!({"http_max_handlers": 257}),
        json!({"http_response_timeout_ms": 0}),
        json!({"http_response_timeout_ms": 600_001}),
    ] {
        assert!(
            serde_json::from_value::<Policy>(bad.clone()).is_err(),
            "{bad}"
        );
    }

    // 2. ServeOptions fail-closed validation against policy caps + max_connections boundary.
    let addr = address();
    let policy: Policy = serde_json::from_value(json!({
        "listen": [&addr],
        "network": [&addr],
        "clock": true,
        "http_max_connections": 4,
        "http_max_h2_streams": 4,
        "http_max_handlers": 4,
        "http_response_timeout_ms": 2000
    }))
    .unwrap();

    let src = r#"
import std.bytes
import std.http
import std.web

async fn ok_handler(req: http.Request) -> Result[http.Response, String] effects { Async } {
  http.text(200, "ok:" + req.path)
}

async fn third_client(answered: Atomic[Int]) -> Result[Int, String] effects { Async, Network } {
  let status = (await web.request("ADDR", http.get("/3")))?.status
  await Atomic.store(answered, 1)?
  Ok(status)
}

// The waiting client stays connected: one that gave up could still be accepted
// later, and its lost answer would count as a failed request.
async fn free_a_slot(client: HttpClient, answered: Atomic[Int]) -> Result[Int, String] effects { Async, Clock, Network } {
  (await Task.sleep(300))?
  let early = (await Atomic.load(answered))?
  (await Http.disconnect(client))?
  Ok(early)
}

async fn conn_limit_client() -> Result[Unit, String] effects { Async, Clock, Network } {
  let c1 = (await Http.connect("ADDR"))?
  assert (await web.send(c1, http.get("/1")))?.status == 200
  let c2 = (await Http.connect("ADDR"))?
  assert (await web.send(c2, http.get("/2")))?.status == 200
  // A 3rd connection is not served while c1 and c2 stay open, and is once
  // c1 disconnects.
  let answered = (await Atomic.new(0))?
  let third = await Task.join(third_client(answered), free_a_slot(c1, answered))
  assert third[0]? == 200
  assert third[1]? == 0
  (await Http.disconnect(c2))?
  Ok(())
}

async fn main() -> Result[Unit, String] effects { Async, Clock, Network, Console } {
  let server = (await Http.listen("ADDR"))?
  defer { let _ = await Http.close(server) }

  // Zero, negative, and over-policy-cap options are rejected fail-closed.
  assert (await web.configure_server(server, web.ServeOptions { limit: 0, .. })).is_err()
  assert (await web.configure_server(server, web.ServeOptions { limit: 5, .. })).is_err()
  assert (await web.configure_server(server, web.ServeOptions { limit: 2, max_connections: Some(0), .. })).is_err()
  assert (await web.configure_server(server, web.ServeOptions { limit: 2, max_connections: Some(-1), .. })).is_err()
  assert (await web.configure_server(server, web.ServeOptions { limit: 2, max_connections: Some(5), .. })).is_err()
  assert (await web.configure_server(server, web.ServeOptions { limit: 2, max_h2_streams: Some(0), .. })).is_err()
  assert (await web.configure_server(server, web.ServeOptions { limit: 2, max_h2_streams: Some(5), .. })).is_err()
  assert (await web.configure_server(server, web.ServeOptions { limit: 2, response_timeout_ms: Some(0), .. })).is_err()
  assert (await web.configure_server(server, web.ServeOptions { limit: 2, response_timeout_ms: Some(2001), .. })).is_err()

  // Enforce max_connections = 2: 2 held keep-alive clients block a 3rd until one disconnects.
  let opts = web.ServeOptions { count: 3, limit: 2, max_connections: Some(2), .. }
  let res = await Task.join(web.serve_concurrent(server, ok_handler, opts), conn_limit_client())
  res[0]?
  res[1]?
  println("conn_limit_ok")
  Ok(())
}
"#
    .replace("ADDR", &addr);
    assert_eq!(run(&src, &policy), "conn_limit_ok\n");

    // 3. Raising http_max_handlers to non-power-of-two 40 genuinely runs > 32
    //    concurrent handlers in parallel (verifying binary splitting keeps all 40 lanes).
    let addr_hi = address();
    let policy_hi: Policy = serde_json::from_value(json!({
        "listen": [&addr_hi],
        "clock": true,
        "http_max_connections": 64,
        "http_max_handlers": 40
    }))
    .unwrap();
    let burst_addr = addr_hi.clone();
    let burst_clients = std::thread::spawn(move || {
        use std::io::{Read, Write};
        // Wait for server to bind.
        loop {
            if std::net::TcpStream::connect(&burst_addr).is_ok() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
        let mut handles = Vec::new();
        for i in 0..40 {
            let target = burst_addr.clone();
            handles.push(std::thread::spawn(move || {
                let mut s = std::net::TcpStream::connect(&target).unwrap();
                let _ = s.set_read_timeout(Some(std::time::Duration::from_secs(10)));
                let req = format!(
                    "GET /hold/{i} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n"
                );
                s.write_all(req.as_bytes()).unwrap();
                let mut resp = String::new();
                let _ = s.read_to_string(&mut resp);
                resp.starts_with("HTTP/1.1 200 OK")
            }));
        }
        handles.into_iter().all(|h| h.join().unwrap())
    });
    let src_hi = r#"
import std.http
import std.web

async fn check_worker_limits(server: HttpServer) -> Result[(Int, Int, Int), String] effects { Async, Network } {
  let top = (await Http.worker_limit(server))?
  let nested = await Task.join(Http.worker_limit(server), Http.worker_limit(server))
  Ok((top, nested[0]?, nested[1]?))
}

async fn main() -> Result[Unit, String] effects { Async, Clock, Network, Console } {
  let active = (await Atomic.new(0))?
  let peak = (await Atomic.new(0))?
  let hold = async fn(req: http.Request) -> Result[http.Response, String] effects { Async, Clock } {
    let cur = (await Atomic.fetch_add(active, 1))? + 1
    let mut prev = (await Atomic.load(peak))?
    while cur > prev {
      let _ = await Atomic.compare_exchange(peak, prev, cur)?
      prev = (await Atomic.load(peak))?
    }
    let mut waited = 0
    while (await Atomic.load(peak))? < 36 && waited < 3000 {
      (await Task.sleep(20))?
      waited += 20
    }
    let _ = await Atomic.fetch_add(active, -1)?
    http.text(200, "hi")
  }
  let server = (await web.listen_with("ADDR", web.ServeOptions { count: 40, limit: 40, max_connections: Some(64), .. }))?
  defer { let _ = await Http.close(server) }
  // Http.worker_limit inside Http.while_open must report 40 (not rounded 64)
  // and 20 inside a nested 2-way Task.join, matching Native Core.
  assert (await Http.worker_limit(server))? == 40
  let (inside, left, right) = (await Http.while_open(server, check_worker_limits(server)))??
  assert inside == 40 && left == 20 && right == 20
  (await web.serve_concurrent(server, hold, web.ServeOptions { count: 40, limit: 40, max_connections: Some(64), .. }))?
  let max_seen = (await Atomic.load(peak))?
  assert max_seen >= 36
  println("handlers_40_ok")
  Ok(())
}
"#
    .replace("ADDR", &addr_hi);
    assert_eq!(run(&src_hi, &policy_hi), "handlers_40_ok\n");
    assert!(burst_clients.join().unwrap());

    // 3b. listen_with enforces max_connections from the very first connection
    //     without any startup race, and invalid listen_with fails before binding.
    let addr_lw = address();
    let policy_lw: Policy = serde_json::from_value(json!({
        "listen": [&addr_lw],
        "network": [&addr_lw],
        "clock": true,
        "http_max_connections": 4
    }))
    .unwrap();
    let src_lw = r#"
import std.http
import std.web

async fn accept_two_no_reconfig(server: HttpServer) -> Result[Unit, String] effects { Async, Network } {
  loop {
    match await web.accept(server)? {
      Some(item) => {
        let done = item.request.path == "/after-disconnect"
        let _ = await web.respond(item, http.text(200, "ok")?)
        if done {
          return Ok(())
        }
      },
      None => (),
    }
  }
}

async fn first_conn_limit_client() -> Result[Unit, String] effects { Async, Clock, Network } {
  let c1 = (await Http.connect("ADDR"))?
  assert (await web.send(c1, http.get("/1")))?.status == 200
  // max_connections=1 enforced immediately on the first connection without configure_server!
  assert (await Task.timeout(250, web.request("ADDR", http.get("/blocked")))).is_err()
  (await Http.disconnect(c1))?
  assert (await web.request("ADDR", http.get("/after-disconnect")))?.status == 200
  Ok(())
}

async fn main() -> Result[Unit, String] effects { Async, Clock, Network, Console } {
  // Invalid options fail before binding so the address stays free.
  assert (await web.listen_with("ADDR", web.ServeOptions { limit: 1, max_connections: Some(99), .. })).is_err()
  let server = (await web.listen_with("ADDR", web.ServeOptions { limit: 1, max_connections: Some(1), .. }))?
  defer { let _ = await Http.close(server) }
  let res = await Task.join(accept_two_no_reconfig(server), first_conn_limit_client())
  res[0]?
  res[1]?
  println("listen_with_no_race_ok")
  Ok(())
}
"#
    .replace("ADDR", &addr_lw);
    assert_eq!(run(&src_lw, &policy_lw), "listen_with_no_race_ok\n");

    // 4. Configurable HTTP/2 max_h2_streams = 2 caps concurrent streams on one H2 connection.
    let h2_addr = address();
    let dir = tempfile::tempdir().unwrap();
    let cert = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
    fs::write(dir.path().join("cert.der"), cert.cert.der()).unwrap();
    fs::write(dir.path().join("key.der"), cert.signing_key.serialize_der()).unwrap();
    let h2_policy_file = dir.path().join("policy.json");
    fs::write(
        &h2_policy_file,
        json!({
            "listen": [&h2_addr],
            "network": [&h2_addr],
            "clock": true,
            "http_max_h2_streams": 4,
            "tls": [{"address": &h2_addr, "name": "localhost", "ca_der": cert.cert.der().as_ref()}],
            "tls_listen": [{"address": &h2_addr, "certificate": "cert.der", "key": "key.der"}]
        })
        .to_string(),
    )
    .unwrap();
    let h2_policy = Policy::load(h2_policy_file.to_str().unwrap()).unwrap();
    let h2_src = r#"
import std.http
import std.web

async fn h2_burst_client() -> Result[Unit, String] effects { Async, Network } {
  let c = (await Http2.connect("localhost", "ADDR"))?
  // The first answer brings the server's settings. A burst sent before them
  // could open more streams than the server allows and have some refused.
  assert (await web.send(c, http.get("/0")))?.status == 200
  let all = await Task.join(
    web.send(c, http.get("/1")),
    web.send(c, http.get("/2")),
    web.send(c, http.get("/3")),
    web.send(c, http.get("/4")),
  )
  for r in all {
    assert r?.status == 200
  }
  (await Http.disconnect(c))?
  Ok(())
}

async fn main() -> Result[Unit, String] effects { Async, Clock, Network, Console } {
  let server = (await web.listen_tls_with("ADDR", web.ServeOptions { limit: 4, max_h2_streams: Some(2), .. }))?
  defer { let _ = await Http.close(server) }
  let active = (await Atomic.new(0))?
  let peak = (await Atomic.new(0))?
  let handler = async fn(req: http.Request) -> Result[http.Response, String] effects { Async, Clock } {
    let cur = (await Atomic.fetch_add(active, 1))? + 1
    let mut prev = (await Atomic.load(peak))?
    while cur > prev {
      let _ = await Atomic.compare_exchange(peak, prev, cur)?
      prev = (await Atomic.load(peak))?
    }
    (await Task.sleep(150))?
    let _ = await Atomic.fetch_add(active, -1)?
    http.text(200, "ok")
  }
  let res = await Task.join(
    web.serve_concurrent(server, handler, web.ServeOptions { count: 5, limit: 4, max_h2_streams: Some(2), .. }),
    h2_burst_client(),
  )
  res[0]?
  res[1]?
  let max_seen = (await Atomic.load(peak))?
  assert max_seen <= 2
  println("h2_streams_ok")
  Ok(())
}
"#
    .replace("ADDR", &h2_addr);
    assert_eq!(run(&h2_src, &h2_policy), "h2_streams_ok\n");
}

#[test]
fn configurable_response_timeout_short_and_extended() {
    use std::io::{Read, Write};

    // 1. Short response_timeout_ms (200 ms) triggers 504 on slow handler while fast handler succeeds.
    let addr = address();
    let policy: Policy = serde_json::from_value(json!({
        "listen": [&addr],
        "network": [&addr],
        "clock": true
    }))
    .unwrap();
    let src = r#"
import std.bytes
import std.http
import std.web

async fn handler(req: http.Request) -> Result[http.Response, String] effects { Async, Clock } {
  if req.path == "/slow" {
    (await Task.sleep(600))?
  }
  http.text(200, "done:" + req.path)
}

async fn short_timeout_client() -> Result[Unit, String] effects { Async, Network } {
  let r_fast = (await web.request("ADDR", http.get("/fast")))?
  assert r_fast.status == 200 && bytes.from_utf8(r_fast.body)? == "done:/fast"
  let r_slow = (await web.request("ADDR", http.get("/slow")))?
  assert r_slow.status == 504
  Ok(())
}

async fn main() -> Result[Unit, String] effects { Async, Clock, Network, Console } {
  let server = (await web.listen_with("ADDR", web.ServeOptions { limit: 2, response_timeout_ms: Some(200), .. }))?
  defer { let _ = await Http.close(server) }
  let res = await Task.join(
    web.serve_concurrent(server, handler, web.ServeOptions { count: 2, limit: 2, response_timeout_ms: Some(200), .. }),
    short_timeout_client(),
  )
  // Slow handler failed to deliver after 504 -> serve_concurrent returns Err("HTTP exchange closed").
  assert res[0].is_err()
  res[1]?
  println("short_timeout_ok")
  Ok(())
}
"#
    .replace("ADDR", &addr);
    assert_eq!(run(&src, &policy), "short_timeout_ok\n");

    // 2. Extended http_response_timeout_ms (3000 ms) > timeout_ms (400 ms):
    //    a handler sleeping 800 ms still succeeds with 200 OK!
    let ext_addr = address();
    let ext_policy: Policy = serde_json::from_value(json!({
        "listen": [&ext_addr],
        "clock": true,
        "timeout_ms": 400,
        "http_response_timeout_ms": 3000
    }))
    .unwrap();
    let raw_addr = ext_addr.clone();
    let raw_client = std::thread::spawn(move || {
        let mut s = loop {
            if let Ok(s) = std::net::TcpStream::connect(&raw_addr) {
                break s;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        };
        let _ = s.set_read_timeout(Some(std::time::Duration::from_secs(5)));
        s.write_all(b"GET /extended HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
            .unwrap();
        let mut out = String::new();
        let _ = s.read_to_string(&mut out);
        out
    });
    let ext_src = r#"
import std.http
import std.web

async fn slow_ok(req: http.Request) -> Result[http.Response, String] effects { Async, Clock } {
  (await Task.sleep(800))?
  http.text(200, "extended-ok")
}

async fn main() -> Result[Unit, String] effects { Async, Clock, Network, Console } {
  let server = (await Http.listen("ADDR"))?
  defer { let _ = await Http.close(server) }
  await web.serve_concurrent(server, slow_ok, web.ServeOptions { count: 1, limit: 1, response_timeout_ms: Some(2500), .. })?
  println("extended_timeout_ok")
  Ok(())
}
"#
    .replace("ADDR", &ext_addr);
    assert_eq!(run(&ext_src, &ext_policy), "extended_timeout_ok\n");
    let raw_resp = raw_client.join().unwrap();
    assert!(raw_resp.starts_with("HTTP/1.1 200 OK"), "{raw_resp:?}");
    assert!(raw_resp.ends_with("extended-ok"), "{raw_resp:?}");

    // 3. Queue dwell time before `accept` must NOT trigger `response_timeout_ms` (504),
    //    while delaying AFTER `accept` beyond `response_timeout_ms` MUST return 504.
    let q_addr = address();
    let q_policy: Policy = serde_json::from_value(json!({
        "listen": [&q_addr],
        "network": [&q_addr],
        "clock": true
    }))
    .unwrap();
    let q_src = r#"
import std.bytes
import std.http
import std.web

async fn accept_one(server: HttpServer) -> Result[web.Incoming, String] effects { Async, Network } {
  loop {
    match await web.accept(server)? {
      Some(item) => return Ok(item),
      None => (),
    }
  }
}

async fn queued_then_slow_server(server: HttpServer) -> Result[Unit, String] effects { Async, Clock, Network } {
  // Wait 500ms (> 250ms response_timeout_ms) BEFORE accepting the 1st request,
  // then respond immediately after accepting -> must succeed with 200!
  (await Task.sleep(500))?
  let first = await accept_one(server)?
  (await web.respond(first, http.text(200, "after-queue")?))?

  // Accept 2nd request immediately, then sleep 500ms (> 250ms) -> must time out with 504!
  let second = await accept_one(server)?
  (await Task.sleep(500))?
  assert (await web.respond(second, http.text(200, "too-late")?)).is_err()
  Ok(())
}

async fn queued_then_slow_client() -> Result[Unit, String] effects { Async, Network } {
  let r1 = (await web.request("ADDR", http.get("/queued")))?
  assert r1.status == 200 && bytes.from_utf8(r1.body)? == "after-queue"
  let r2 = (await web.request("ADDR", http.get("/after-accept")))?
  assert r2.status == 504
  Ok(())
}

async fn main() -> Result[Unit, String] effects { Async, Clock, Network, Console } {
  let server = (await web.listen_with("ADDR", web.ServeOptions { limit: 1, response_timeout_ms: Some(250), .. }))?
  defer { let _ = await Http.close(server) }
  let res = await Task.join(queued_then_slow_server(server), queued_then_slow_client())
  res[0]?
  res[1]?
  println("queue_vs_accept_timeout_ok")
  Ok(())
}
"#
    .replace("ADDR", &q_addr);
    assert_eq!(run(&q_src, &q_policy), "queue_vs_accept_timeout_ok\n");
}
