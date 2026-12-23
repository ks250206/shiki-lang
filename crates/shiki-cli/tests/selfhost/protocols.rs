//! `Http3`, `EventStore`, `Smtp`, `Serial`, `Rpc`, `WebRtc` and `Ai`, and the
//! standard modules over them, against local peers. `Http2` shares the test
//! of `Http`.
use super::*;
use hyper::{
    Response,
    body::{Buf, Bytes},
};
use std::{
    io::{BufRead, BufReader},
    sync::{Arc, Mutex},
};

#[path = "../../../shiki-interpreter/tests/support/instruments.rs"]
mod instruments;
#[path = "../../../shiki-interpreter/tests/support/smtp.rs"]
mod smtp;

/// What the mail policy names. Every program gets them.
pub const CREDENTIALS: [(&str, &str); 2] = [
    ("SHIKI_TEST_USER", "user@example.com"),
    ("SHIKI_TEST_PASSWORD", smtp::SECRET),
];

fn free_udp<const N: usize>() -> [String; N] {
    [(); N]
        .map(|()| UdpSocket::bind("127.0.0.1:0").unwrap())
        .map(|s| s.local_addr().unwrap().to_string())
}

#[test]
fn no_protocol_is_reached_without_a_grant() {
    let (seen, connections) = std::sync::mpsc::channel();
    let at = serve(move |mut s| {
        let _ = seen.send(());
        if request(&s).is_some() {
            let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}");
        }
    });
    let case = Case::new(fixture!("ungranted"), &json!({}));
    let out = case.compare(&[&at], || {});
    assert_eq!(out.matches("permission denied").count(), 27, "{out}");
    assert!(out.ends_with("Some(\"permission denied: EventStore.keys\")\n"));

    // The address alone opens only the operations that need no more.
    let policy = |grants: Value| fs::write(case.path("policy.json"), grants.to_string()).unwrap();
    policy(json!({"network": [at]}));
    let out = case.compare(&[&at], || {});
    assert_eq!(out.matches("permission denied").count(), 24, "{out}");
    assert_eq!(
        out.matches("invalid or failed JSON-RPC response").count(),
        3,
        "{out}"
    );
    while connections.try_recv().is_ok() {}

    // The other grants without the address, or for something else.
    let service = json!({"address": at, "model": "m"});
    policy(json!({
        "ai": service, "ai_embed": service, "ai_rerank": service, "ai_stream": service,
        "ai_tools": {"address": at, "model": "m", "tools": []},
        "http3": [at], "tls": [{"address": at, "name": "localhost"}],
        "smtp": [{"address": at, "name": "mail.test", "security": "none"}],
        "serial_ports": ["/dev/other"], "webrtc": [["127.0.0.1:10", "127.0.0.1:9"]],
    }));
    let out = case.compare(&[&at], || {});
    assert_eq!(out.matches("permission denied").count(), 27, "{out}");
    assert!(connections.try_recv().is_err());
    // Another file than the policy names is not created.
    assert!(!case.path("events.db").exists());
}

#[test]
fn an_invalid_protocol_policy_stops_the_program() {
    let case = Case::new(fixture!("ungranted"), &json!({}));
    case.build("app", None);
    let at = "127.0.0.1:1";
    for policy in [
        json!({"http3": ["localhost:1"]}),
        json!({"webrtc": [[at]]}),
        json!({"smtp": [{"address": at, "name": "mail.test"}]}),
        json!({"smtp": [{"address": at, "name": "mail.test", "security": "none", "password": "x"}]}),
        json!({"serial_ports": "/dev/tty"}),
        json!({"event_store": 1}),
        json!({"ai": {"address": at}}),
        json!({"ai_embed": {"address": at, "model": "m", "other": 1}}),
        json!({"ai_tools": {"address": at, "model": "m", "tools": [{"name": "f", "arguments": [
            {"name": "x", "type": "Int", "allowed": null}]}]}}),
    ] {
        fs::write(case.path("policy.json"), policy.to_string()).unwrap();
        let o = finish(spawn(case.native("app", 2, &[at])));
        assert_eq!(o.status.code(), Some(2), "{policy}: {o:?}");
        assert!(o.stdout.is_empty(), "{policy}: {o:?}");
        assert!(text(&o.stderr).contains("error"), "{policy}: {o:?}");
    }
}

#[test]
fn event_stores_match_the_interpreter() {
    let case = Case::new(fixture!("events"), &json!({"event_store": "events.db"}));
    let out = case.compare(&[], || {
        for name in ["events.db", "events.db-wal", "events.db-shm"] {
            let _ = fs::remove_file(case.path(name));
        }
    });
    assert!(
        out.starts_with("Ok((1, 1))\nErr(\"version conflict: expected 0, found 1\")\n"),
        "{out}"
    );
    assert!(out.contains("Ok(Some((2, \"{\\\"n\\\":2}\")))\n"), "{out}");
}

/// The path, whether the client accepts events, and the body.
fn request(stream: &TcpStream) -> Option<(String, bool, Value)> {
    let mut reader = BufReader::new(stream);
    let (mut first, mut length, mut events) = (String::new(), 0, false);
    reader.read_line(&mut first).ok()?;
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).ok()?;
        let line = line.trim().to_lowercase();
        if line.is_empty() {
            break;
        }
        if let Some(n) = line.strip_prefix("content-length: ") {
            length = n.parse().ok()?;
        }
        events |= line == "accept: text/event-stream";
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body).ok()?;
    let path = first.split(' ').nth(1)?.to_owned();
    Some((path, events, serde_json::from_slice(&body).ok()?))
}

fn event(delta: Value, reason: Value) -> String {
    let value = json!({"choices": [{"index": 0, "delta": delta, "finish_reason": reason}]});
    format!("data: {value}\r\n\r\n")
}

/// Text in pieces: all of it, or the first piece and then nothing.
fn tokens(mut s: TcpStream, prompt: &str) -> std::io::Result<()> {
    let head =
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n";
    s.write_all(head.as_bytes())?;
    let mut send = |data: &[u8]| -> std::io::Result<()> {
        write!(s, "{:x}\r\n", data.len())?;
        s.write_all(data)?;
        s.write_all(b"\r\n")
    };
    send(b": heartbeat\r\n\r\n")?;
    send(event(json!({"role": "assistant"}), Value::Null).as_bytes())?;
    // A character in two chunks.
    let first = event(json!({"content": "式"}), Value::Null);
    let split = first.find('式').unwrap() + 1;
    send(&first.as_bytes()[..split])?;
    send(&first.as_bytes()[split..])?;
    match prompt {
        "half" => {
            let _ = s.read(&mut [0]);
            return Ok(());
        }
        "broken" => send(b"data: {\"secret\":1}\r\n\r\n")?,
        _ => {
            send(event(json!({"content": "で"}), Value::Null).as_bytes())?;
            send(event(json!({"content": "す"}), Value::Null).as_bytes())?;
            send(event(json!({}), json!("stop")).as_bytes())?;
            send(b"data: [DONE]\n\n")?;
        }
    }
    s.write_all(b"0\r\n\r\n")
}

/// A model and a JSON-RPC server. It logs what it was asked.
fn answer(mut s: TcpStream, log: &Mutex<Vec<(String, Value)>>) {
    let Some((path, events, body)) = request(&s) else {
        return;
    };
    log.lock().unwrap().push((path.clone(), body.clone()));
    let prompt = |body: &Value| {
        let last = body["messages"].as_array().unwrap().last().unwrap();
        let content = &last["content"];
        content.as_str().map_or_else(
            || content[0]["text"].as_str().unwrap().to_owned(),
            str::to_owned,
        )
    };
    let vector = |text: &Value| json!([text.as_str().unwrap().len(), -1.5, 0]);
    let done = |reason: &str, message: Value| {
        json!({"choices": [{"finish_reason": reason, "message": message}]}).to_string()
    };
    let reply = match path.as_str() {
        "/v1/embeddings" => {
            let input = match &body["input"] {
                Value::Array(items) => items.clone(),
                one => vec![one.clone()],
            };
            let data: Vec<_> = input
                .iter()
                .enumerate()
                .map(|(i, text)| json!({"index": i, "embedding": vector(text)}))
                .collect();
            json!({"data": data}).to_string()
        }
        "/v1/rerank" => json!({"results": [
            {"index": 1, "relevance_score": 0.9}, {"index": 2, "relevance_score": 0.5},
            {"index": 0, "relevance_score": 0.1}]})
        .to_string(),
        "/v1/chat/completions" if events => {
            let _ = tokens(s, &prompt(&body));
            return;
        }
        "/v1/chat/completions" if body.get("tools").is_some() => done(
            "tool_calls",
            json!({"role": "assistant", "content": null, "tool_calls": [{
                "type": "function", "id": "1",
                "function": {"name": "forecast", "arguments": prompt(&body)}}]}),
        ),
        "/v1/chat/completions" => done(
            "stop",
            json!({"content": format!("{{\"value\":{}}}", prompt(&body))}),
        ),
        _ => {
            let params = &body["params"];
            let number = |v: &Value| v.as_i64().unwrap();
            let reply = |result: Value| json!({"jsonrpc": "2.0", "id": 1, "result": result});
            match body["method"].as_str().unwrap() {
                "sum" => {
                    let sum: i64 = params.as_array().unwrap().iter().map(number).sum();
                    reply(json!(sum))
                }
                "double" => reply(
                    params
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|v| number(v) * 2)
                        .collect(),
                ),
                "text" => reply(json!("42")),
                "fault" => {
                    json!({"jsonrpc": "2.0", "id": 1, "error": {"code": -1, "message": "no"}})
                }
                "other id" => json!({"jsonrpc": "2.0", "id": 2, "result": 1}),
                "silent" => {
                    let _ = s.read(&mut [0]);
                    return;
                }
                _ => reply(params.clone()),
            }
            .to_string()
        }
    };
    let _ = write!(
        s,
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{reply}",
        reply.len()
    );
}

#[test]
fn models_and_remote_procedures_match_the_interpreter() {
    let log = Arc::new(Mutex::new(vec![]));
    let at = serve({
        let log = log.clone();
        move |s| answer(s, &log)
    });
    let service = json!({"address": at, "model": "m"});
    let case = Case::new(
        fixture!("services"),
        &json!({
            "clock": true, "network": [at],
            "ai": service, "ai_embed": service, "ai_rerank": service, "ai_stream": service,
            "ai_tools": {"address": at, "model": "m", "tools": [{"name": "forecast", "arguments": [
                {"name": "station", "type": "String", "allowed": ["Osaka"]},
                {"name": "days", "type": "Int", "allowed": [1, 2]},
            ]}]},
        }),
    );
    let runs = std::cell::RefCell::new(vec![]);
    let note = || {
        let asked = std::mem::take(&mut *log.lock().unwrap());
        runs.borrow_mut().push(asked);
    };
    let out = case.compare(&[&at], note);
    note();
    for line in [
        "Ok(42)\n",
        "Ok([2, -4, 6])\n",
        "Err(\"expected RPC Int result\")\n",
        "Err(\"timeout\")\n",
        "Ok(Ready((true, 'é')))\n",
        "Ok([(1, 0.9), (2, 0.5), (0, 0.1)])\n",
        "Ok([\"式\", \"で\", \"す\"])\n",
    ] {
        assert!(out.contains(line), "{line}: {out}");
    }
    // Every request, with the schema of its type, is the interpreter's.
    let runs = runs.into_inner();
    assert!(runs[0].is_empty() && runs[1].len() > 30);
    for run in &runs[2..] {
        for (native, expected) in run.iter().zip(&runs[1]) {
            assert_eq!(native, expected);
        }
        assert_eq!(run.len(), runs[1].len());
    }
}

/// A server that greets each client as `mock` says, for clients that trust
/// its certificate.
fn mail_server(mock: smtp::Mock, log: smtp::Log) -> (String, Vec<u8>) {
    let cert = rcgen::generate_simple_self_signed(vec!["mail.test".into()]).unwrap();
    let (config, listener) = (
        smtp::tls_config(&cert),
        TcpListener::bind("127.0.0.1:0").unwrap(),
    );
    let at = listener.local_addr().unwrap().to_string();
    std::thread::spawn(move || {
        loop {
            smtp::serve(&listener, mock, config.clone(), log.clone());
        }
    });
    (at, cert.cert.der().to_vec())
}

#[test]
fn mail_matches_the_interpreter() {
    use base64::prelude::*;
    let ok = smtp::Mock {
        auth_ok: true,
        reject_rcpt: true,
        ..Default::default()
    };
    let start = smtp::Mock {
        starttls: true,
        ..ok
    };
    let tls = smtp::Mock {
        implicit_tls: true,
        ..ok
    };
    let refused = smtp::Mock {
        auth_ok: false,
        echo_auth: true,
        ..tls
    };
    let silent = serve(|mut s| {
        let _ = s.read(&mut [0]);
    });
    let log = smtp::Log::default();
    let mut servers = vec![];
    for (mock, security) in [
        (ok, "none"),
        (start, "starttls"),
        (tls, "tls"),
        (refused, "tls"),
        // It does not offer what the policy demands.
        (ok, "starttls"),
    ] {
        let (at, ca) = mail_server(mock, log.clone());
        let mut server = json!({"address": at, "name": "mail.test", "security": security});
        if security != "none" {
            server["ca_der"] = json!(ca);
            server["username_env"] = json!("SHIKI_TEST_USER");
            server["password_env"] = json!("SHIKI_TEST_PASSWORD");
        }
        servers.push(server);
    }
    // A certificate the policy does not name.
    let (at, _) = mail_server(tls, log.clone());
    let mut other = servers[2].clone();
    other["address"] = json!(at);
    servers.push(other);
    servers.push(json!({"address": silent, "name": "mail.test", "security": "none"}));
    let at: Vec<_> = servers
        .iter()
        .map(|s| s["address"].as_str().unwrap().to_owned())
        .collect();
    let case = Case::new(
        fixture!("mail"),
        &json!({"clock": true, "timeout_ms": 300, "network": at, "smtp": servers}),
    );
    let runs = std::cell::RefCell::new(vec![]);
    let note = || {
        std::thread::sleep(Duration::from_millis(50));
        runs.borrow_mut()
            .push(std::mem::take(&mut *log.lock().unwrap()));
    };
    let args: Vec<_> = at.iter().map(String::as_str).collect();
    let out = case.compare(&args, note);
    note();
    assert_eq!(
        out.matches("Ok(Ok(\"250 2.0.0 Ok: queued as MOCK1\"))\n")
            .count(),
        3,
        "{out}"
    );
    assert!(
        out.contains("Ok(Err(\"SMTP authentication failed (535)\"))\n"),
        "{out}"
    );
    assert!(
        out.ends_with("Err(\"permission denied: Smtp.send\")\n"),
        "{out}"
    );
    let runs = runs.into_inner();
    let secret = BASE64_STANDARD.encode(format!("\0user@example.com\0{}", smtp::SECRET));
    assert!(runs[1].contains(&format!("AUTH PLAIN {secret}")));
    assert!(!out.contains(smtp::SECRET) && !out.contains(&secret));
    for run in &runs[2..] {
        assert_eq!(masked(run), masked(&runs[1]));
    }
}

/// Message identifiers and dates differ between two runs.
fn masked(log: &[String]) -> Vec<String> {
    let line = |l: &str| {
        let fixed = !l.starts_with("Message-ID:") && !l.starts_with("Date:");
        fixed.then(|| l.to_owned())
    };
    log.iter()
        .map(|entry| {
            entry
                .lines()
                .filter_map(line)
                .collect::<Vec<_>>()
                .join("\n")
        })
        .collect()
}

#[test]
fn instruments_match_the_interpreter() {
    let at = [
        serve(instruments::scpi),
        serve(instruments::modbus),
        serve(instruments::mqtt),
        serve(instruments::opcua),
    ];
    let case = Case::new(
        fixture!("instruments"),
        &json!({"network": at, "serial_ports": ["/dev/shiki-absent"]}),
    );
    let out = case.compare(&at.each_ref().map(String::as_str), || {});
    for line in [
        "Rigol Technologies DS1054Z\n",
        "[1234, 2345, 3456, 40]\n",
        "lab/a 3.30V\n",
        "true\nSome(\"permission denied: Serial.open_with\")\ntrue\n",
    ] {
        assert!(out.contains(line), "{line}: {out}");
    }
}

/// A pseudo-terminal: the instrument's side and the device of the program.
#[cfg(target_os = "linux")]
fn terminal() -> (fs::File, String) {
    use std::{ffi::CStr, os::fd::FromRawFd};
    // SAFETY: the descriptor is new and the file becomes its only owner. The
    // name is copied before another call could change it.
    unsafe {
        let fd = libc::posix_openpt(libc::O_RDWR | libc::O_NOCTTY);
        assert!(fd >= 0 && libc::grantpt(fd) == 0 && libc::unlockpt(fd) == 0);
        let name = CStr::from_ptr(libc::ptsname(fd)).to_str().unwrap();
        (fs::File::from_raw_fd(fd), name.to_owned())
    }
}

// A pseudo-terminal of macOS has no baud rate to set.
#[cfg(target_os = "linux")]
#[test]
fn a_serial_device_matches_the_interpreter() {
    fn crc(frame: &[u8]) -> [u8; 2] {
        let step = |c: u16, _| if c & 1 == 1 { c >> 1 ^ 0xa001 } else { c >> 1 };
        let byte = |c: u16, b: &u8| (0..8).fold(c ^ u16::from(*b), step);
        frame.iter().fold(0xffff, byte).to_le_bytes()
    }
    let (mut device, name) = terminal();
    // Kept open, so that the terminal survives between two programs.
    let _open = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&name)
        .unwrap();
    std::thread::spawn(move || {
        let frame = |bytes: &[u8]| [bytes, &crc(bytes)].concat();
        let request = frame(&[1, 3, 0, 0, 0, 2]);
        let mut seen = vec![];
        let mut byte = [0];
        while device.read_exact(&mut byte).is_ok() {
            seen.push(byte[0]);
            let reply = if seen == b"*IDN?\n" {
                b"ACME,S1,0,1\n".to_vec()
            } else if seen == request {
                frame(&[1, 3, 4, 4, 210, 0, 42])
            } else if seen == b"quiet\n" {
                vec![]
            } else {
                continue;
            };
            seen.clear();
            device.write_all(&reply).unwrap();
        }
    });
    let case = Case::new(
        fixture!("device"),
        &json!({"serial_ports": [name], "timeout_ms": 200, "receive_limit": 64}),
    );
    let out = case.compare(&[&name], || {});
    assert!(
        out.starts_with(
            "ACME,S1,0,1\n[3, 4, 4, 210, 0, 42]\nErr(\"timeout\")\nErr(\"serial timeout\")\n"
        ),
        "{out}"
    );
    assert!(
        out.contains("Err(\"permission denied: Serial.open\")\n"),
        "{out}"
    );
}

/// An HTTP/3 server that sends each request back.
fn http3_server() -> (String, Vec<u8>) {
    let cert = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
    let mut tls = (*smtp::tls_config(&cert)).clone();
    tls.alpn_protocols = vec![b"h3".to_vec()];
    let crypto = quinn::crypto::rustls::QuicServerConfig::try_from(tls).unwrap();
    let config = quinn::ServerConfig::with_crypto(Arc::new(crypto));
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let endpoint = {
        let _guard = runtime.enter();
        quinn::Endpoint::server(config, "127.0.0.1:0".parse().unwrap()).unwrap()
    };
    let at = endpoint.local_addr().unwrap().to_string();
    let answer = async |incoming: quinn::Incoming| -> Result<(), Box<dyn std::error::Error>> {
        let conn = incoming.await?;
        let mut server =
            h3::server::Connection::new(h3_quinn::Connection::new(conn.clone())).await?;
        let Some(resolver) = server.accept().await? else {
            return Ok(());
        };
        let (req, mut stream) = resolver.resolve_request().await?;
        let mut body = vec![];
        while let Some(mut chunk) = stream.recv_data().await? {
            body.extend_from_slice(&chunk.copy_to_bytes(chunk.remaining()));
        }
        let mut reply = Response::builder()
            .status(if req.method() == "POST" { 404 } else { 200 })
            .header("x-path", req.uri().path_and_query().unwrap().as_str());
        for value in req.headers().get_all("x-sample") {
            reply = reply.header("x-sample", value);
        }
        stream.send_response(reply.body(())?).await?;
        stream.send_data(Bytes::from(body)).await?;
        stream.finish().await?;
        conn.closed().await;
        Ok(())
    };
    std::thread::spawn(move || {
        runtime.block_on(async {
            while let Some(incoming) = endpoint.accept().await {
                let _ = answer(incoming).await;
            }
        });
    });
    (at, cert.cert.der().to_vec())
}

const QUIC: &str = "\
Ok((404, [(\"x-path\", \"/samples?n=2\"), (\"x-sample\", \"first\"), (\"x-sample\", \"second\")], [0, 128, 255]))
200 0
Err(\"permission denied: Http3.request\")
Err(\"unsupported HTTP method\")
Err(\"expected bytes in 0..255\")
Err(\"timeout\")
Ok([\"温度 23.5\", \"測定終了\"])
Ok([[0, 128, 255], [42]])
Err(\"WebRTC expects bytes in 0..255\")
Err(\"WebRTC messages must not be empty\")
Some(\"permission denied: WebRtc.loopback\")
Err(\"timeout\")
Ok([\"again\"])
";

/// The interpreter has these two as build features: without them the program
/// is held against what it is known to print.
#[test]
fn http3_and_data_channels_exchange_what_they_were_given() {
    let (at, ca) = http3_server();
    let quiet = UdpSocket::bind("127.0.0.1:0").unwrap();
    let silent = quiet.local_addr().unwrap().to_string();
    let [a, b] = free_udp();
    let grant = |at: &str| json!({"address": at, "name": "localhost", "ca_der": ca});
    let case = Case::new(
        fixture!("quic"),
        &json!({
            "clock": true, "network": [at, silent], "http3": [at, silent],
            "tls": [grant(&at), grant(&silent)], "webrtc": [[a, b]],
        }),
    );
    let args = [&at, &silent, &a, &b].map(String::as_str);
    case.expect(&args, || {}, QUIC, Some(0));
    if cfg!(all(feature = "http3", feature = "webrtc")) {
        assert_eq!(text(&case.interpreter(&args).stdout), QUIC);
    }
    // The program released both addresses.
    let _pair = [&a, &b].map(|at| UdpSocket::bind(at).unwrap());
}

#[test]
fn inference_has_the_bits_of_the_interpreter() {
    let case = Case::new(fixture!("inference"), &json!({}));
    let out = case.compare(&[], || {});
    assert!(
        out.ends_with(
            "Some(\"invalid top-k sampling input\")\nOk(())\nErr(\"permission denied: Ai.embed\")\n"
        ),
        "{out}"
    );
}

/// The forms that stay with the interpreter name themselves and their place.
#[test]
fn what_has_no_native_form_is_rejected_where_it_stands() {
    const GET: &str = "fn get(a: String, p: String) -> Result[String, String] { Ok(a + p) }\n";
    const DB: &str = "fn fake(op: String, name: String, statement: String, params: Array[Option[String]]) -> Result[(Int, Array[String], Array[Array[Option[String]]]), String] { Err(\"no\") }\n";
    const REPLY: &str = "fn reply(a: String, m: String, p: String, h: Array[(String, String)], b: Array[Int]) -> Result[(Int, Array[(String, String)], Array[Int]), String] { Ok((200, h, b)) }\n";
    const ONCE: &str = "fn answer(m: String, p: String, b: String) -> String { b }\n";
    for (helper, call, name) in [
        (
            GET,
            "Http.handle(Http.get(\"a\", \"/b\"), get)",
            "async operation Http.handle",
        ),
        (
            REPLY,
            "Http.handle_request(Http.request(\"a\", \"GET\", \"/\", [], []), reply)",
            "async operation Http.handle_request",
        ),
        (
            DB,
            "Db.handle(Db.execute(\"a\", \"b\", ()), fake)",
            "async operation Db.handle",
        ),
        (
            ONCE,
            "Http.serve_once(\"127.0.0.1:1\", answer)",
            "async operation Http.serve_once",
        ),
    ] {
        let source = format!(
            "{helper}async fn main() effects {{ Async, Console, Database, Network }} {{\n  println(await {call})\n}}\n"
        );
        rejected(&source, "main.shiki:3:11: error[SHK-B001]", name);
    }
    for call in [
        "query(\"a=1\")",
        "encode(\"a b\")",
        "cookie(\"a=1\", \"a\")",
    ] {
        let name = format!("call WebFormat.{}", call.split('(').next().unwrap());
        let source =
            format!("fn main() effects {{ Console }} {{\n  println(WebFormat.{call})\n}}\n");
        rejected(&source, "main.shiki:2:11: error[SHK-B001]", &name);
    }
}

fn rejected(source: &str, place: &str, name: &str) {
    let case = Case::new(source, &json!({}));
    let o = finish(spawn({
        let mut cmd = Command::new(compiler());
        cmd.current_dir(&case.dir)
            .args(["build", "main.shiki", "--target", "native"])
            .args(["--pipeline", "core", "-o", "app"]);
        cmd
    }));
    let error = text(&o.stderr);
    assert!(!o.status.success() && !case.path("app").exists());
    assert!(error.starts_with(place) && error.contains(name), "{error}");
}
