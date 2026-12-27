//! ADR 0337. The compiler, the standalone component and the server run
//! without either Rust tool. Run once with the seed and once with Stage 2.
#![cfg(not(target_family = "wasm"))]
#[path = "wasip2/https.rs"]
mod https;
#[path = "wasip2/support.rs"]
mod support;

use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, UdpSocket},
    process::{Child, Stdio},
    thread,
    time::{Duration, Instant},
};
use support::{Guest, guests, success};
use ureq::http::Request;

const ECHO: &str = r#"import std.http
pub fn handle(req: http.Request, scheme: String, authority: String) -> http.Response {
  if req.path == "/missing" { return http.empty(404) }
  if req.method == "GET" { return http.text(200, req.path).unwrap_or(http.empty(500)) }
  let token = req.header("X-Token").unwrap_or("absent")
  http.Response { status: 201, headers: [("x-method", req.method), ("x-path", req.path), ("x-token", token), ("x-scheme", scheme), ("x-authority", authority)], body: req.body }
}"#;

const LIMIT: Duration = Duration::from_secs(20);

struct Server {
    child: Child,
    address: String,
    agent: ureq::Agent,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Guest {
    fn component(&self, policy: bool, proxy: bool) {
        let mut cmd = self.cli("build");
        if policy {
            cmd.args(["--policy", "grants.json"]);
        }
        success(cmd.args(["-o", "guest.wasm"]).output().unwrap());
        let bytes = fs::read(self.dir.path().join("guest.wasm")).unwrap();
        wasmparser::Validator::new_with_features(wasmparser::WasmFeatures::all())
            .validate_all(&bytes)
            .unwrap();
        let wit_component::DecodedWasm::Component(r, w) = wit_component::decode(&bytes).unwrap()
        else {
            panic!("missing component")
        };
        let world = &r.worlds[w];
        assert_eq!(world.exports.len(), 1);
        let export = r.name_world_key(world.exports.keys().next().unwrap());
        assert_eq!(
            export,
            if proxy {
                "wasi:http/incoming-handler@0.2.0"
            } else {
                "wasi:cli/run@0.2.0"
            }
        );
        for item in world.imports.keys() {
            let name = r.name_world_key(item);
            assert!(
                name.starts_with("wasi:") && name.ends_with("@0.2.0"),
                "{name}"
            );
            if proxy {
                assert!(
                    !name.starts_with("wasi:filesystem/")
                        && !name.starts_with("wasi:cli/stdin")
                        && !name.starts_with("wasi:cli/exit")
                        && !name.starts_with("wasi:cli/environment"),
                    "{name}"
                );
            }
        }
    }

    fn serve(&self, policy: bool) -> Server {
        self.serve_with(policy, &["-S", "cli=n"])
    }

    fn serve_with(&self, policy: bool, flags: &[&str]) -> Server {
        self.component(policy, true);
        let mut cmd = self.command("wasmtime");
        // Port zero lets the host allocate the port without a bind race.
        // Reuse one instance with limits far below the cumulative traffic.
        cmd.args([
            "serve",
            "--addr",
            "127.0.0.1:0",
            "--max-instance-reuse-count",
            "4096",
            "-W",
            "max-memory-size=8388608",
            "-S",
            "max-resources=64,max-component-handles=64",
        ]);
        let child = cmd
            .args(flags)
            .arg("guest.wasm")
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut server = Server {
            child,
            address: String::new(),
            agent: ureq::Agent::config_builder()
                .proxy(None)
                .timeout_global(Some(LIMIT))
                .http_status_as_error(false)
                .allow_non_standard_methods(true)
                .build()
                .into(),
        };
        let mut log = BufReader::new(server.child.stderr.take().unwrap());
        let mut line = String::new();
        loop {
            if log.read_line(&mut line).unwrap() == 0 {
                panic!("wasmtime serve failed: {line}");
            }
            if let Some((_, url)) = line.split_once("Serving HTTP on http://") {
                server.address = url.trim().trim_end_matches('/').into();
                break;
            }
        }
        thread::spawn(move || {
            for line in log.lines().map_while(Result::ok) {
                eprintln!("{line}");
            }
        });
        server
    }
}

impl Server {
    fn request(
        &self,
        method: &str,
        path: &str,
        body: &[u8],
        status: u16,
    ) -> (ureq::http::HeaderMap, Vec<u8>) {
        let req = Request::builder()
            .method(method)
            .uri(format!("http://{}{path}", self.address))
            .header("x-token", "xyz")
            .body(body)
            .unwrap();
        let mut res = self.agent.run(req).unwrap();
        assert_eq!(res.status().as_u16(), status, "{method} {path}");
        let data = res.body_mut().read_to_vec().unwrap();
        (res.into_parts().0.headers, data)
    }
}

#[test]
fn only_a_public_handler_without_main_selects_the_proxy() {
    for g in guests() {
        g.source(&format!("{ECHO}\nfn main() {{}}"));
        g.component(false, false);
        for invalid in [
            "fn handle(req: http.Request) -> http.Response { http.empty(204) }",
            "pub fn handle() -> http.Response { http.empty(204) }",
            "pub fn handle(req: http.Request) -> String { req.path }",
        ] {
            g.source(&format!("import std.http\n{invalid}"));
            let out = g.cli("build").arg("--format=json").output().unwrap();
            assert!(!out.status.success(), "{out:?}");
            let d: serde_json::Value = serde_json::from_slice(&out.stderr).unwrap();
            assert_eq!(d["code"], "SHK-B001", "{out:?}");
            assert_eq!(d["line"], 2, "{d}");
            assert_eq!(d["column"], invalid.find("handle").unwrap() + 1, "{d}");
            assert_eq!(
                d["message"],
                "expected pub fn handle(req: http.Request) -> http.Response or pub async fn handle(req: web.StreamIncoming) -> Unit (optional scheme and authority strings, optional Result with String error)",
                "{d}"
            );
        }
    }
}

#[test]
fn proxy_can_respond_after_catching_a_network_codec_error() {
    for g in guests() {
        g.source(r#"import std.http
pub async fn handle(req: http.Request) -> http.Response effects { Async, Network } {
  match await Http.post("127.0.0.1:18080", "/", [], [256]) {
    Err(message) if message == "network operation failed: Http.post" => http.Response { status: 502, headers: [], body: [79, 75] },
    _ => http.empty(500),
  }
}"#);
        let server = g.serve(false);
        for _ in 0..2 {
            assert_eq!(server.request("GET", "/", &[], 502).1, b"OK");
        }
    }
}

#[test]
fn proxy_entry_is_distinct_from_dynamic_handle() {
    for g in guests().filter(|g| !g.seed) {
        g.source(r#"import std.http
trait Handler { async fn handle(self: Self, ctx: String) -> String effects { Async } }
struct Hello {}
impl Handler for Hello { async fn handle(self: Self, ctx: String) -> String effects { Async } { ctx } }
pub async fn handle(_req: http.Request, _scheme: String, _authority: String) -> Result[http.Response, String] effects { Async } {
  let h: dyn Handler = Hello {}
  http.text(200, await h.handle("hello"))
}
"#);
        let server = g.serve(false);
        assert_eq!(server.request("GET", "/", &[], 200).1, b"hello");
    }
}

#[test]
fn proxy_awaits_dynamic_middleware_and_handler() {
    for g in guests().filter(|g| !g.seed) {
        g.source(
            r#"import std.http
trait Handler {
  async fn respond(self: Self, path: String) -> String effects { Async, Clock }
}
struct Echo {}
struct Prefix { next: dyn Handler + Send + Sync }
struct Router { endpoint: dyn Handler + Send + Sync }
impl Handler for Echo {
  async fn respond(self: Self, path: String) -> String effects { Async, Clock } {
    let _ = await Task.sleep(1)
    path
  }
}
impl Handler for Prefix {
  async fn respond(self: Self, path: String) -> String effects { Async, Clock } {
    "route " + await self.next.respond(path)
  }
}
pub async fn handle(req: http.Request) -> http.Response effects { Async, Clock } {
  let router = Router { endpoint: Prefix { next: Echo {} } }
  let body = await router.endpoint.respond(req.path)
  http.text(200, body).unwrap_or(http.empty(500))
}
"#,
        );
        let server = g.serve(false);
        for path in ["/one", "/two"] {
            assert_eq!(
                server.request("GET", path, &[], 200).1,
                format!("route {path}").as_bytes()
            );
        }
    }
}

#[test]
fn proxy_clock_and_random_follow_the_embedded_policy() {
    for g in guests() {
        g.source(r#"import std.http
pub async fn handle(req: http.Request) -> http.Response effects { Async, Clock, Random } {
  let clock = (await Clock.now_millis()).unwrap_or(0) > 0
  let random = (await Random.bytes(4)).unwrap_or([]).len() == 4
  http.Response { status: 200, headers: [], body: [if clock { 1 } else { 0 }, if random { 1 } else { 0 }] }
}"#);
        for (policy, expected) in [
            (None, [1, 1]),
            (Some("{}"), [0, 0]),
            (Some(r#"{"clock":true}"#), [1, 0]),
            (Some(r#"{"random":true,"clock":false}"#), [0, 1]),
            (
                Some(r#"{"clock":true,"random":true,"read_root":".","environment":["VISIBLE"]}"#),
                [1, 1],
            ),
        ] {
            if let Some(json) = policy {
                g.file("grants.json", json);
            }
            let server = g.serve(policy.is_some());
            assert_eq!(
                server.request("GET", "/", &[], 200).1,
                expected,
                "{policy:?}"
            );
        }
    }
}

#[test]
fn proxy_rejects_command_only_operations() {
    for g in guests() {
        for (effect, call) in [
            ("FileSystem", r#"Fs.read_text("x")"#),
            ("Environment", r#"Env.get("VISIBLE")"#),
            ("Console", "Cli.args()"),
            ("Console", "Cli.stdin()"),
            ("Console", "Cli.exit(1)"),
            ("Process", "Process.exit(1)"),
        ] {
            g.source(&format!(
                r#"import std.http
pub async fn handle(req: http.Request) -> http.Response effects {{ Async, {effect} }} {{
  let _ = await {call}
  http.empty(204)
}}"#
            ));
            let out = g.cli("build").arg("--format=json").output().unwrap();
            assert!(!out.status.success(), "{call}: {out:?}");
            let d: serde_json::Value = serde_json::from_slice(&out.stderr).unwrap();
            assert_eq!(d["code"], "SHK-B001", "{call}: {out:?}");
            assert!(!g.dir.path().join("main.wasm").exists());
        }
    }
}

#[test]
fn incoming_requests_reuse_bounded_memory_and_handles() {
    for g in guests() {
        g.source(ECHO);
        let server = g.serve(false);
        assert_eq!(
            server.request("GET", "/hello?q=1", &[], 200).1,
            b"/hello?q=1"
        );
        assert!(server.request("GET", "/missing", &[], 404).1.is_empty());
        let mut payload = "雪".repeat(30000).into_bytes();
        payload.extend([0, 255, 128]);
        let (headers, data) = server.request("POST", "/echo?a=b", &payload, 201);
        assert_eq!(data, payload);
        assert_eq!(headers["transfer-encoding"], "chunked");
        assert_eq!(headers["x-scheme"], "http");
        assert_eq!(headers["x-authority"], server.address);
        assert_eq!(headers["x-method"], "POST");
        assert_eq!(headers["x-path"], "/echo?a=b");
        assert_eq!(headers["x-token"], "xyz");
        for method in ["PUT", "DELETE", "PATCH", "HEAD", "OPTIONS", "PROPFIND"] {
            assert_eq!(server.request(method, "/", &[], 201).0["x-method"], method);
        }
        let block = vec![17; 4096];
        for _ in 0..2048 {
            assert_eq!(server.request("POST", "/again", &block, 201).1, block);
        }
    }
}

#[test]
fn outgoing_commands_and_proxy_enforce_the_embedded_allowlist() {
    for g in guests() {
        g.source(ECHO);
        let upstream = g.serve(false);
        let addr = &upstream.address;
        g.file("grants.json", &format!(r#"{{"network":["{addr}"]}}"#));
        g.source(&format!(
            r#"async fn main() -> Result[Unit, String] effects {{ Network, Async, Console }} {{
  println(await Http.get("{addr}", "/hello")?)
  let (code, headers, body) = await Http.post("{addr}", "/post", [("x-token", "yes")], [0, 255])?
  println(code)
  println(body)
  for item in headers {{ if item.0 == "x-token" {{ println(item.1) }} }}
  println(await Http.get("127.0.0.1:1", "/"))
  println(await Http.post("127.0.0.1:1", "/", [], []))
  Ok(())
}}"#
        ));
        let expected = b"/hello\n201\n[0, 255]\nyes\nErr(\"permission denied: Http.get\")\nErr(\"permission denied: Http.post\")\n";
        let run = success(
            g.cli("run")
                .args(["--policy", "grants.json", "--timeout-ms", "10000"])
                .output()
                .unwrap(),
        );
        assert_eq!(run.stdout, expected);
        g.component(true, false);
        let standalone = || {
            g.standalone(&["-S", "http,inherit-network"])
                .output()
                .unwrap()
        };
        // Changing the host's file cannot broaden an already built guest.
        g.file("grants.json", r#"{"network":["127.0.0.1:1"]}"#);
        assert_eq!(success(standalone()).stdout, expected);
        g.component(true, false);
        for denied in [
            standalone(),
            g.cli("run")
                .args(["--policy", "grants.json"])
                .output()
                .unwrap(),
        ] {
            assert_eq!(denied.status.code(), Some(1), "{denied:?}");
            assert!(
                String::from_utf8_lossy(&denied.stderr).contains("permission denied: Http.get"),
                "{denied:?}"
            );
        }
        g.source(&format!(r#"import std.http
pub async fn handle(req: http.Request) -> Result[http.Response, String] effects {{ Async, Network }} {{
  let (status, headers, data) = await Http.request("{addr}", req.method, req.path, [("x-token", "relay")], req.body)?
  Ok(http.Response {{ status: status, headers: [("x-proxy", "yes")], body: data }})
}}"#));
        let denied = g.serve(true);
        assert!(denied.request("POST", "/echo", b"x", 500).1.is_empty());
        drop(denied);
        g.file("grants.json", &format!(r#"{{"http":["{addr}"]}}"#));
        let relay = g.serve(true);
        let bytes = vec![0xff; 65539];
        let (headers, data) = relay.request("POST", "/echo", &bytes, 201);
        assert_eq!(data, bytes);
        assert_eq!(headers["x-proxy"], "yes");
        assert_eq!(
            relay.request("GET", "/nested?q=1", &[], 200).1,
            b"/nested?q=1"
        );
    }
}

#[test]
fn tcp_exchange_sends_only_string_payload() {
    for g in guests() {
        let tcp = TcpListener::bind("127.0.0.1:0").unwrap();
        let remote = tcp.local_addr().unwrap();
        g.file(
            "grants.json",
            &serde_json::json!({"network": [remote]}).to_string(),
        );
        // A reachable substring enables the private ASCII prefix in optimized
        // guests. The second payload is computed from the peer's response.
        g.source(&format!(
            r#"async fn main() -> Result[Unit, String] effects {{ Async, Network }} {{
  let reply = await Tcp.exchange("{remote}", "ping")?
  let text = reply.substring(1, 5).unwrap() + "雪"
  let _ = await Tcp.exchange("{remote}", text)?
  let _ = await Tcp.exchange("{remote}", "")?
  Ok(())
}}"#
        ));
        g.component(true, false);
        let server = thread::spawn(move || {
            let mut requests = Vec::new();
            for connection in tcp.incoming().take(3) {
                let mut stream = connection.unwrap();
                stream.set_read_timeout(Some(LIMIT)).unwrap();
                let mut bytes = Vec::new();
                stream.read_to_end(&mut bytes).unwrap();
                requests.push(bytes);
                stream.write_all(b"!pong").unwrap();
            }
            requests
        });
        success(
            g.standalone(&["-W", "timeout=10000ms", "-S", "inherit-network"])
                .output()
                .unwrap(),
        );
        assert_eq!(
            server.join().unwrap(),
            [b"ping".as_slice(), "pong雪".as_bytes(), b""]
        );
    }
}

#[test]
fn numeric_tcp_filtered_dns_and_scoped_udp() {
    for g in guests() {
        let tcp = TcpListener::bind("127.0.0.1:0").unwrap();
        let udp = UdpSocket::bind("127.0.0.1:0").unwrap();
        let remote = tcp.local_addr().unwrap();
        let port = remote.port();
        let peer = udp.local_addr().unwrap();
        let grants = serde_json::json!({
            "network": [remote],
            "dns": ["localhost"],
            "udp": [{"bind": "127.0.0.1:0", "peers": [peer]}],
        });
        g.file("grants.json", &grants.to_string());
        g.source(&format!(
            r#"async fn main() -> Result[Unit, String] effects {{ Async, Network, Console }} {{
  println(await Dns.resolve("localhost", {port})?)
  println(await Dns.resolve("denied.invalid", {port}))
  println(await Tcp.exchange("{remote}", "hello 雪")?)
  println(await Tcp.exchange("127.0.0.1:1", "blocked"))
  let socket = await Udp.bind("127.0.0.1:0")?
  println(await Udp.send_to(socket, "127.0.0.1:1", [42]))
  await Udp.send_to(socket, "{peer}", [0, 255, 128])?
  println(await Udp.recv_from(socket)?)
  await Udp.close(socket)?
  Ok(())
}}"#
        ));
        g.component(true, false);
        tcp.set_nonblocking(true).unwrap();
        udp.set_read_timeout(Some(LIMIT)).unwrap();
        const REQUESTS: usize = 32;
        let server = thread::spawn(move || {
            let outsider = UdpSocket::bind("127.0.0.1:0").unwrap();
            for _ in 0..(2 + REQUESTS) {
                let deadline = Instant::now() + Duration::from_secs(180);
                let mut stream = loop {
                    match tcp.accept() {
                        Ok((stream, _)) => break stream,
                        Err(e)
                            if e.kind() == std::io::ErrorKind::WouldBlock
                                && Instant::now() < deadline =>
                        {
                            thread::sleep(Duration::from_millis(5))
                        }
                        Err(e) => panic!("{e}"),
                    }
                };
                stream.set_nonblocking(false).unwrap();
                stream.set_read_timeout(Some(LIMIT)).unwrap();
                let mut bytes = vec![];
                stream.read_to_end(&mut bytes).unwrap();
                stream.write_all(&bytes).unwrap();
                drop(stream);
                let mut buf = [0; 128];
                let (n, addr) = udp.recv_from(&mut buf).unwrap();
                outsider.send_to(b"discard me", addr).unwrap();
                udp.send_to(&buf[..n], addr).unwrap();
            }
        });
        let standalone = || {
            g.standalone(&[
                "-W",
                "timeout=10000ms",
                "-S",
                "inherit-network,allow-ip-name-lookup",
            ])
            .output()
            .unwrap()
        };
        let expected = format!(
            "[\"{remote}\"]\nErr(\"permission denied: Dns.resolve\")\nhello 雪\nErr(\"permission denied: Tcp.exchange\")\nErr(\"permission denied: Udp.send_to\")\n(\"{peer}\", [0, 255, 128])\n"
        );
        for out in [
            standalone(),
            g.cli("run")
                .args(["--policy", "grants.json", "--timeout-ms", "10000"])
                .output()
                .unwrap(),
        ] {
            assert_eq!(success(out).stdout, expected.as_bytes());
        }
        g.component(false, false);
        let denied = standalone();
        assert_eq!(denied.status.code(), Some(1));
        assert!(String::from_utf8_lossy(&denied.stderr).contains("permission denied: Dns.resolve"));

        // Leave the binding open deliberately. The handler must release it
        // on each return, even when Wasmtime reuses the entire instance.
        g.source(&format!(r#"import std.http
pub async fn handle(req: http.Request) -> Result[http.Response, String] effects {{ Network, Async }} {{
  let addresses = await Dns.resolve("localhost", {port})?
  let text = await Tcp.exchange(addresses[0], req.path)?
  let socket = await Udp.bind("127.0.0.1:0")?
  await Udp.send_to(socket, "{peer}", req.body)?
  let (sender, data) = await Udp.recv_from(socket)?
  Ok(http.Response {{ status: 200, headers: [("x-tcp", text), ("x-udp", sender)], body: data }})
}}"#));
        let proxy = g.serve_with(true, &["-S", "cli,inherit-network,allow-ip-name-lookup"]);
        for _ in 0..REQUESTS {
            let (headers, data) = proxy.request("POST", "/tcp", &[0, 255, 128], 200);
            assert_eq!(headers["x-tcp"], "/tcp");
            assert_eq!(headers["x-udp"], peer.to_string());
            assert_eq!(data, [0, 255, 128]);
        }
        server.join().unwrap();
    }
}

#[test]
fn missing_network_effect_and_invalid_grants_are_rejected() {
    for g in guests() {
        g.source(
            r#"async fn main() effects { Async } { let _ = await Http.get("127.0.0.1:1", "/") }"#,
        );
        let out = g.cli("build").output().unwrap();
        assert!(!out.status.success());
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("Network"),
            "{out:?}"
        );
        g.source("fn main() {}");
        for policy in [
            r#"{"http":["*.invalid:80"]}"#,
            r#"{"network":["127.0.0.1:0"]}"#,
            r#"{"receive_limit":0}"#,
            r#"{"max_bytes":524289}"#,
            r#"{"max_connections":33}"#,
            r#"{"timeout_ms":600001}"#,
            r#"{"udp":[{"bind":"127.0.0.1:0","peers":[]}]}"#,
        ] {
            g.file("grants.json", policy);
            let out = g
                .cli("build")
                .args(["--policy", "grants.json", "--format=json"])
                .output()
                .unwrap();
            assert!(!out.status.success());
            assert!(
                String::from_utf8_lossy(&out.stderr).contains("SHK-I005"),
                "{out:?}"
            );
        }
    }
}
