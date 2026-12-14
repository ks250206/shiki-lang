#![cfg(not(target_family = "wasm"))]

use serde_json::{Value, json};
use shiki_interpreter::{Policy, check};
use shiki_syntax::{load, parse};
use std::net::{SocketAddr, UdpSocket};

const EXAMPLE: &str = include_str!("../../../examples/http3.shiki");

fn request(addr: SocketAddr) -> String {
    EXAMPLE.replace("127.0.0.1:4433", &addr.to_string())
}

fn policy(addr: SocketAddr) -> Value {
    json!({
        "network": [addr],
        "http3": [addr],
        "tls": [{"address": addr, "name": "sensor.test"}]
    })
}

fn run(source: &str, grants: Value) -> String {
    let program = load(source, |_, _| Err(std::io::ErrorKind::NotFound.into())).unwrap();
    let checked = check(&program).unwrap();
    let policy: Policy = serde_json::from_value(grants).unwrap();
    let mut out = Vec::new();
    checked.run_with(&mut out, &policy).unwrap();
    String::from_utf8(out).unwrap()
}

fn assert_quiet(socket: &UdpSocket) {
    socket.set_nonblocking(true).unwrap();
    assert_eq!(
        socket.recv_from(&mut [0; 1500]).unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

#[test]
fn requires_async_and_network_including_under_timeout() {
    for dropped in ["Async", "Network"] {
        let src = EXAMPLE.replace(&format!("{dropped}, "), "");
        for test in [
            src.clone(),
            src.replace("await Http3.request", "await Task.timeout(5, Http3.request")
                .replace("255])", "255]))"),
        ] {
            let error = parse(&test)
                .and_then(|program| check(&program).map(|_| ()))
                .unwrap_err();
            assert_eq!(error.code, "SHK-E001");
        }
    }
    for invalid in [
        EXAMPLE.replace("[0, 128, 255]", r#""text""#),
        EXAMPLE.replace(r#"("x-sample", "first")"#, "1"),
    ] {
        assert!(check(&parse(&invalid).unwrap()).is_err());
    }
}

#[test]
fn host_namespace_does_not_shadow_local_values() {
    let source = r#"
        struct Client { value: Int }
        impl Client { fn request(self: Self) -> Int { self.value } }
        fn main() effects { Console } {
            let Http3 = Client { value: 42 }
            println(Http3.request())
        }"#;
    assert_eq!(run(source, json!({})), "42\n");
}

#[test]
fn every_grant_must_match_before_udp_io() {
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    let addr = socket.local_addr().unwrap();
    let source = request(addr);
    let full = policy(addr);
    let denied = "Err(\"permission denied: Http3.request\")\n";
    assert_eq!(run(&source, json!({})), denied);
    for key in ["network", "tls", "http3"] {
        let mut grants = full.clone();
        grants.as_object_mut().unwrap().remove(key);
        assert_eq!(run(&source, grants), denied);
    }
    for field in ["/http3/0", "/network/0", "/tls/0/address", "/tls/0/name"] {
        let mut grants = full.clone();
        *grants.pointer_mut(field).unwrap() = if field.ends_with("name") {
            json!("example.test")
        } else {
            json!("127.0.0.1:0")
        };
        assert_eq!(run(&source, grants), denied);
    }
    #[cfg(not(feature = "http3"))]
    assert_eq!(
        run(&source, full),
        "Err(\"Http3.request requires the http3 build feature\")\n"
    );
    assert_quiet(&socket);
}

#[cfg(feature = "http3")]
mod enabled {
    use super::*;
    use hyper::{
        Response,
        body::{Buf, Bytes},
    };
    use quinn::crypto::rustls::QuicServerConfig;
    use std::{
        sync::Arc,
        thread,
        time::{Duration, Instant},
    };
    use tokio_rustls::rustls::{self, pki_types::PrivatePkcs8KeyDer};

    #[test]
    fn invalid_inputs_fail_before_udp_io() {
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        let addr = socket.local_addr().unwrap();
        for (from, to) in [
            ("POST", "CONNECT"),
            ("/samples?n=2", "https://other.test/"),
            ("x-sample", "Host"),
            ("x-sample", "Connection"),
            ("255]", "256]"),
            (
                "[0, 128, 255]",
                "(0..<65537).map(fn(i:Int) { 0 }).collect()",
            ),
        ] {
            let out = run(&request(addr).replace(from, to), policy(addr));
            assert!(out.starts_with("Err("), "{out}");
        }
        assert_quiet(&socket);
    }

    #[test]
    fn configured_body_limit_applies_before_quic_connection() {
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        let addr = socket.local_addr().unwrap();
        let mut grants = policy(addr);
        grants["body_limit"] = json!(2);
        assert_eq!(
            run(&request(addr), grants),
            "Err(\"HTTP body exceeds 2 bytes\")\n"
        );
        assert_quiet(&socket);
    }

    #[test]
    fn timeout_releases_local_udp_port() {
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        let addr = socket.local_addr().unwrap();
        let src = request(addr)
            .replace(
                "await Http3.request",
                "await Task.timeout(200, Http3.request",
            )
            .replace("255])", "255]))");
        let start = Instant::now();
        assert_eq!(run(&src, policy(addr)), "Err(\"timeout\")\n");
        assert!(start.elapsed() < Duration::from_secs(3));
        socket
            .set_read_timeout(Some(Duration::from_secs(1)))
            .unwrap();
        let (_, client) = socket.recv_from(&mut [0; 1500]).unwrap();
        UdpSocket::bind(client).expect("cancelled call must release the QUIC socket");
    }

    // A real HTTP/3 server, on an ephemeral loopback port, with a fresh
    // certificate. The Shiki host under test uses its own Tokio runtime.
    fn server(name: &str, protocol: &[u8]) -> (tokio::runtime::Runtime, quinn::Endpoint, Value) {
        let rcgen::CertifiedKey { cert, signing_key } =
            rcgen::generate_simple_self_signed(vec![name.into()]).unwrap();
        let mut tls = rustls::ServerConfig::builder_with_provider(
            rustls::crypto::aws_lc_rs::default_provider().into(),
        )
        .with_protocol_versions(&[&rustls::version::TLS13])
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![cert.der().clone()],
            PrivatePkcs8KeyDer::from(signing_key.serialize_der()).into(),
        )
        .unwrap();
        tls.alpn_protocols = vec![protocol.to_vec()];
        let config =
            quinn::ServerConfig::with_crypto(Arc::new(QuicServerConfig::try_from(tls).unwrap()));
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let endpoint = {
            let _guard = runtime.enter();
            quinn::Endpoint::server(config, "127.0.0.1:0".parse().unwrap()).unwrap()
        };
        let mut grants = policy(endpoint.local_addr().unwrap());
        grants["tls"][0]["ca_der"] = json!(cert.der().as_ref());
        (runtime, endpoint, grants)
    }

    #[test]
    fn validates_trust_chain_name_and_protocol_before_http_data() {
        for (name, protocol, trust) in [
            ("sensor.test", "h3", false),
            ("other.test", "h3", true),
            ("sensor.test", "h2", true),
        ] {
            let (runtime, endpoint, mut grants) = server(name, protocol.as_bytes());
            let addr = endpoint.local_addr().unwrap();
            if !trust {
                grants["tls"][0]["ca_der"] = Value::Null;
            }
            let (stop, done) = tokio::sync::oneshot::channel();
            let peer = thread::spawn(move || {
                runtime.block_on(async {
                    tokio::select! {
                        _ = done => (),
                        _ = async {
                            let incoming = endpoint.accept().await.unwrap();
                            if let Ok(conn) = incoming.await {
                                assert!(conn.accept_bi().await.is_err());
                            }
                            std::future::pending::<()>().await
                        } => unreachable!(),
                    }
                })
            });
            let out = run(&request(addr), grants);
            stop.send(()).unwrap();
            peer.join().unwrap();
            assert!(out.starts_with("Err(") && !out.contains("timeout"), "{out}");
        }
    }

    fn round_trip(response: Response<Vec<u8>>) -> String {
        with_peer(EXAMPLE, response)
    }

    fn with_peer(source: &str, response: Response<Vec<u8>>) -> String {
        let (runtime, endpoint, grants) = server("sensor.test", b"h3");
        let addr = endpoint.local_addr().unwrap();
        let peer = thread::spawn(move || {
            runtime.block_on(async {
                tokio::time::timeout(Duration::from_secs(5), async {
                    let conn = endpoint.accept().await.unwrap().await.unwrap();
                    let mut server =
                        h3::server::Connection::new(h3_quinn::Connection::new(conn.clone()))
                            .await
                            .unwrap();
                    let resolver = server.accept().await.unwrap().unwrap();
                    let (req, mut stream) = resolver.resolve_request().await.unwrap();
                    assert_eq!(req.method(), "POST");
                    assert_eq!(
                        req.uri().to_string(),
                        format!("https://sensor.test:{}/samples?n=2", addr.port())
                    );
                    let headers: Vec<_> = req.headers().get_all("x-sample").iter().collect();
                    assert_eq!(headers, ["first", "second"]);
                    let mut input = vec![];
                    while let Some(mut chunk) = stream.recv_data().await.unwrap() {
                        input.extend_from_slice(&chunk.copy_to_bytes(chunk.remaining()));
                    }
                    assert_eq!(input, [0, 128, 255]);
                    let (parts, body) = response.into_parts();
                    stream
                        .send_response(Response::from_parts(parts, ()))
                        .await
                        .unwrap();
                    stream.send_data(Bytes::from(body)).await.unwrap();
                    stream.finish().await.unwrap();
                    conn.closed().await;
                })
                .await
                .unwrap();
            })
        });
        let output = run(&source.replace("127.0.0.1:4433", &addr.to_string()), grants);
        peer.join().unwrap();
        output
    }

    #[test]
    fn authenticated_request_keeps_error_status_repeated_fields_and_raw_bytes() {
        let response = Response::builder()
            .status(404)
            .header("x-tag", "first")
            .header("x-tag", "second")
            .body(vec![255, 0])
            .unwrap();
        assert_eq!(
            round_trip(response),
            "Ok((404, [(\"x-tag\", \"first\"), (\"x-tag\", \"second\")], [255, 0]))\n"
        );
    }

    #[test]
    fn web_adapter_uses_shared_request_and_response_types() {
        let source = r#"
import std.http
import std.web

async fn main() -> Result[Unit, String] effects { Async, Network, Console } {
  let req = http.Request { method: "POST", path: "/samples?n=2",
    headers: [("x-sample", "first"), ("x-sample", "second")], body: [0, 128, 255] }
  let reply = (await web.http3("sensor.test", "127.0.0.1:4433", req))?
  assert reply.status == 201 && reply.body.len() == 65536
  assert http.header_values(reply.headers, "X-ID") == ["42"]
  println(reply.status)
  Ok(())
}"#;
        let reply = Response::builder()
            .status(201)
            .header("x-id", "42")
            .header("content-length", "65536")
            .body(vec![1; 65536])
            .unwrap();
        assert_eq!(with_peer(source, reply), "201\n");
    }

    #[test]
    fn rejects_invalid_status_body_headers_and_length() {
        let status = Response::builder().status(600).body(vec![1]).unwrap();
        assert_eq!(
            round_trip(status),
            "Err(\"invalid HTTP response status or body\")\n"
        );
        let forbidden = Response::builder().status(204).body(vec![1]).unwrap();
        assert_eq!(
            round_trip(forbidden),
            "Err(\"invalid HTTP response status or body\")\n"
        );
        let mut many = Response::new(vec![1]);
        for _ in 0..101 {
            many.headers_mut()
                .append("x-tag", "sample".parse().unwrap());
        }
        assert_eq!(round_trip(many), "Err(\"oversized HTTP headers\")\n");
        let bad = Response::builder()
            .header("content-length", "8")
            .body(vec![1])
            .unwrap();
        assert_eq!(round_trip(bad), "Err(\"invalid HTTP/3 content-length\")\n");
        assert_eq!(
            round_trip(Response::new(vec![1; 65537])),
            "Err(\"HTTP/3 body exceeds 64 KiB\")\n"
        );
    }
}
