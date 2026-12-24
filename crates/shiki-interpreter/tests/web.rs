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
    web.serve_concurrent(server, handler, web.ServeOptions { count: 4, limit: 2 }),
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
    web.serve_concurrent(server, handler, web.ServeOptions { count: 3, limit: 4 }),
    get("/slow", 0, order), get("/fast", 150, order), get("/fail", 300, order)))
  // Six 200 ms requests with two handlers take at least three rounds.
  println(await Task.join(web.serve_concurrent(server, handler, web.ServeOptions { count: 6, limit: 2 }), wait_all()))
  println(web.serve_options().limit)
  println((await web.serve_concurrent(server, handler, web.ServeOptions { count: 1, limit: 33 })).is_err())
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
  let opts = web.ServeOptions { count: 0, limit: 32 }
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
  let opts = web.ServeOptions { count: 0, limit: 32 }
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
  println(await web.serve_stream(server, handle, web.ServeOptions { count: 4, limit: 1 }))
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
