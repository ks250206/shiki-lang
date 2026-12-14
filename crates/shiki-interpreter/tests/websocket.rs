use serde_json::json;
use shiki_interpreter::{Policy, check};
use shiki_syntax::parse;
use std::{
    fs,
    net::{SocketAddr, TcpListener, TcpStream},
    thread,
    time::{Duration, Instant},
};
use tokio_tungstenite::tungstenite::{self, Message};

const SERVER: &str = include_str!("../../../examples/websocket/server.shiki");
const CLIENT: &str = include_str!("../../../examples/websocket/client.shiki");

fn run(source: &str, policy: &Policy) -> Result<String, String> {
    let program = parse(source).unwrap();
    let checked = check(&program).unwrap();
    let mut out = vec![];
    checked.run_with(&mut out, policy).map_err(|d| d.message)?;
    Ok(String::from_utf8(out).unwrap())
}

fn grant(value: serde_json::Value) -> Policy {
    serde_json::from_value(value).unwrap()
}

fn free_addr() -> SocketAddr {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
}

fn pair(
    addr: SocketAddr,
    server: Policy,
    client: Policy,
    tls: Option<&str>,
) -> (Result<String, String>, Result<String, String>) {
    let mut server_code = SERVER.replace("127.0.0.1:9086", &addr.to_string());
    let mut client_code = CLIENT.replace("127.0.0.1:9086", &addr.to_string());
    if let Some(name) = tls {
        server_code = server_code.replace("WebSocket.accept(", "WebSocket.accept_tls(");
        client_code = client_code.replace(
            "WebSocket.connect(",
            &format!("WebSocket.connect_tls(\"{name}\", "),
        );
    }
    let worker = thread::spawn(move || run(&server_code, &server));
    let deadline = Instant::now() + Duration::from_secs(3);
    let output = loop {
        match run(&client_code, &client) {
            Err(message)
                if !message.contains("certificate")
                    && Instant::now() < deadline
                    && !worker.is_finished() =>
            {
                thread::sleep(Duration::from_millis(10));
            }
            result => break result,
        }
    };
    (worker.join().unwrap(), output)
}

fn check_pair_results((server, output): (Result<String, String>, Result<String, String>)) {
    assert_eq!(server.unwrap(), "Some(\"Hello\")\nSome([0, 255])\n");
    assert_eq!(
        output.unwrap(),
        "Some(\"こんにちは\")\nSome((\"binary\", [255, 0]))\nNone\n"
    );
}

#[test]
fn durable_plain_pair_and_peer_close() {
    let addr = free_addr();
    let grants =
        |p: &str| serde_json::from_str(&p.replace("127.0.0.1:9086", &addr.to_string())).unwrap();
    check_pair_results(pair(
        addr,
        grants(include_str!("../../../examples/websocket/server.json")),
        grants(include_str!("../../../examples/websocket/client.json")),
        None,
    ));
}

#[test]
fn durable_tls_pair_with_independent_server_and_client_permissions() {
    let rcgen::CertifiedKey { cert, signing_key } =
        rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
    let root = tempfile::tempdir().unwrap();
    fs::write(root.path().join("chain.der"), cert.der().as_ref()).unwrap();
    fs::write(root.path().join("server.pk8"), signing_key.serialize_der()).unwrap();
    let file = root.path().join("policy.json");
    let connect = |name: &str| {
        let addr = free_addr();
        let policy = json!({
            "listen":[addr],
            "tls_listen":[{"address":addr,"certificate":"chain.der","key":"server.pk8"}]
        });
        fs::write(&file, policy.to_string()).unwrap();
        let server = Policy::load(file.to_str().unwrap()).unwrap();
        let client = grant(json!({
            "network":[addr],
            "tls":[{"address":addr,"name":name,"ca_der":cert.der().as_ref()}]
        }));
        pair(addr, server, client, Some(name))
    };
    // The grant and CA are valid but the certificate has the wrong name.
    let (server, client) = connect("invalid.example");
    assert!(server.is_err());
    assert!(client.unwrap_err().contains("certificate"));
    check_pair_results(connect("localhost"));
}

fn client(
    body: &str,
    action: impl FnOnce(tungstenite::WebSocket<TcpStream>) + Send + 'static,
) -> String {
    client_with_helpers("", body, action)
}

fn client_with_helpers(
    helpers: &str,
    body: &str,
    action: impl FnOnce(tungstenite::WebSocket<TcpStream>) + Send + 'static,
) -> String {
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = server.local_addr().unwrap();
    let worker = thread::spawn(move || {
        let stream = server.accept().unwrap().0;
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        action(tungstenite::accept(stream).unwrap());
    });
    let source = format!(
        r#"{helpers}
    async fn main() -> Result[Unit,String] effects {{ Async, Network, Console, Clock }} {{
      let s = (await WebSocket.connect("{addr}", "/chat?room=1"))?
      {body}
      Ok(())
    }}"#
    );
    let result = run(&source, &grant(json!({"network":[addr]}))).unwrap();
    worker.join().unwrap();
    result
}

#[test]
fn ping_mixed_messages_invalid_payload_and_close_alias() {
    let out = client(
        r#"
      let alias = s
      println((await WebSocket.send_binary(s, [256])).is_err())
      println((await WebSocket.send_binary(s, [-1])).is_err())
      println(await WebSocket.recv(s))
      println(await WebSocket.recv_text(s))
      println(await WebSocket.recv_binary(s))
      (await WebSocket.close(alias))?
      (await WebSocket.close(s))?
      println(await WebSocket.send_text(s, "after close"))
    "#,
        |mut ws| {
            ws.send(Message::Ping(vec![9].into())).unwrap();
            assert_eq!(ws.read().unwrap(), Message::Pong(vec![9].into()));
            ws.send(Message::text("é")).unwrap();
            ws.send(Message::binary(vec![0])).unwrap();
            ws.send(Message::binary(vec![1, 2])).unwrap();
            assert!(matches!(ws.read().unwrap(), Message::Close(_)));
        },
    );
    assert_eq!(
        out,
        "true\ntrue\nOk(Some((\"text\", [195, 169])))\nErr(\"unexpected WebSocket message type\")\nOk(Some([1, 2]))\nErr(\"WebSocket closed\")\n"
    );
}

// A peer dropped during I/O sees EOF or an OS-specific connection reset.
// A timed-out read, by contrast, would mean the socket was left open.
fn disconnected(message: tungstenite::Result<Message>) -> bool {
    use std::io::ErrorKind;
    match message {
        Err(tungstenite::Error::Protocol(_)) | Ok(Message::Close(_)) => true,
        Err(tungstenite::Error::Io(e)) => matches!(
            e.kind(),
            ErrorKind::ConnectionReset | ErrorKind::ConnectionAborted | ErrorKind::UnexpectedEof
        ),
        _ => false,
    }
}

#[test]
fn timeout_releases_connection_and_listener() {
    let out = client(
        r#"
      println(await Task.timeout(50, WebSocket.recv(s)))
      println(await WebSocket.recv(s))
    "#,
        |mut ws| {
            assert!(disconnected(ws.read()));
        },
    );
    assert_eq!(out, "Err(\"timeout\")\nErr(\"WebSocket closed\")\n");

    let addr = free_addr();
    let source = format!(
        r#"async fn main() effects {{ Async, Network, Console }} {{
      println(await Task.timeout(40, WebSocket.accept("{addr}", "/chat")))
    }}"#
    );
    assert_eq!(
        run(&source, &grant(json!({"listen":[addr]}))).unwrap(),
        "Err(\"timeout\")\n"
    );
    TcpListener::bind(addr).unwrap();
}

#[test]
fn reject_oversize_before_sending_and_on_receiving() {
    let body = format!(
        r#"
      println(await WebSocket.send_text(s, "{}"))
      (await WebSocket.send_text(s, "ok"))?
      println((await WebSocket.recv(s)).is_err())
      println(await WebSocket.recv(s))
    "#,
        "x".repeat(65537)
    );
    let out = client(&body, |mut ws| {
        assert_eq!(ws.read().unwrap(), Message::text("ok"));
        ws.send(Message::binary(vec![1; 65537])).unwrap();
    });
    assert_eq!(
        out,
        "Err(\"WebSocket text exceeds 64 KiB\")\ntrue\nErr(\"WebSocket closed\")\n"
    );
}

#[test]
fn checks_effects_types_addresses_path_and_grants() {
    for code in [
        CLIENT.replace("Network,", ""),
        CLIENT.replace("send_text(socket,", "send_text(0,"),
        CLIENT.replace("[0, 255]", "[true]"),
    ] {
        assert!(check(&parse(&code).unwrap()).is_err());
    }
    let source = r#"async fn main() effects { Async, Network, Console } {
      println(await WebSocket.connect("127.0.0.1:4567", "/"))
      println(await WebSocket.accept("127.0.0.1:4568", "/"))
      println(await WebSocket.accept("0.0.0.0:4567", "/"))
      println(await WebSocket.accept_tls("127.0.0.1:4567", "/"))
      println(await WebSocket.connect_tls("localhost", "127.0.0.1:4568", "/"))
      println(await WebSocket.connect("127.0.0.1:4568", "//elsewhere"))
    }"#;
    let policy = grant(json!({
        "listen":["127.0.0.1:4567","0.0.0.0:4567"],
        "network":["127.0.0.1:4568"],
        "tls":[{"address":"127.0.0.1:4568","name":"wrong.test"}]
    }));
    let output = run(source, &policy).unwrap();
    assert_eq!(output.matches("permission denied").count(), 5, "{output}");
    assert!(output.ends_with("Err(\"invalid WebSocket path\")\n"));
}

#[test]
fn reject_mismatched_query_before_upgrade() {
    let addr = free_addr();
    let server = SERVER.replace("127.0.0.1:9086", &addr.to_string());
    let worker = thread::spawn(move || run(&server, &grant(json!({"listen":[addr]}))));
    let deadline = Instant::now() + Duration::from_secs(3);
    let socket = loop {
        match TcpStream::connect(addr) {
            Ok(socket) => break socket,
            Err(e)
                if e.kind() == std::io::ErrorKind::ConnectionRefused
                    && Instant::now() < deadline =>
            {
                thread::sleep(Duration::from_millis(10));
            }
            Err(e) => panic!("{e}"),
        }
    };
    socket
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    let result = tungstenite::client(format!("ws://{addr}/chat?room=2"), socket);
    assert!(
        matches!(result, Err(tungstenite::HandshakeError::Failure(tungstenite::Error::Http(reply))) if reply.status() == 404)
    );
    assert!(worker.join().unwrap().is_err());
}

#[test]
fn closing_an_alias_interrupts_a_worker() {
    let out = client_with_helpers(
        r#"
        async fn waiting(s: WebSocket) -> Result[Unit,String] effects { Async, Network } {
            let _ = (await WebSocket.recv(s))?
            Ok(())
        }
        async fn stop(s: WebSocket) -> Result[Unit,String] effects { Async, Network, Clock } {
            (await Task.sleep(20))?
            await WebSocket.close(s)
        }
        "#,
        "println(await Task.join(waiting(s),stop(s)))",
        |mut ws| {
            assert!(disconnected(ws.read()));
        },
    );
    assert_eq!(out, "[Err(\"WebSocket closed\"), Ok(())]\n");
}

#[test]
fn connection_quota_releases_on_close_and_last_drop() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let worker = thread::spawn(move || {
        let mut peers = Vec::new();
        for _ in 0..33 {
            let stream = listener.accept().unwrap().0;
            stream
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            peers.push(tungstenite::accept(stream).unwrap());
        }
        assert!(matches!(peers[0].read(), Ok(Message::Close(_))));
        // All other guest handles go out of scope without explicit close.
        for peer in &mut peers[1..] {
            assert!(disconnected(peer.read()));
        }
    });
    let connect = format!(r#"await WebSocket.connect("{addr}", "/")"#);
    let mut code =
        "async fn main() -> Result[Unit,String] effects { Async, Network, Console } {\n".to_owned();
    for i in 0..32 {
        code += &format!("let socket{i} = ({connect})?\n");
    }
    code += &format!(
        "println({connect})\n(await WebSocket.close(socket0))?\nlet again = ({connect})?\nOk(())\n}}"
    );
    let policy = grant(json!({"network":[addr]}));
    assert_eq!(
        run(&code, &policy).unwrap(),
        "Err(\"WebSocket connection limit exceeded\")\n"
    );
    worker.join().unwrap();
}

#[test]
fn two_receivers_cannot_consume_the_same_message_stream() {
    // The first receiver blocks, the other immediately returns an error.
    // Selecting that result must cancel the blocked operation.
    let out = client(
        "println(await Task.select(WebSocket.recv(s), WebSocket.recv(s)))",
        |mut ws| assert!(disconnected(ws.read())),
    );
    assert!(out.ends_with(", Err(\"WebSocket busy\"))\n"), "{out}");
}
