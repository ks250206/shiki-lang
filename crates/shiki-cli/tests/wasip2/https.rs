//! ADR 0459. The same guest exercises the command and incoming-handler worlds.
use super::{Guest, guests, success};
use std::{
    fs,
    io::Read,
    path::PathBuf,
    process::{Command, Stdio},
};

fn host() -> PathBuf {
    std::env::var_os("SHIKI_HTTPS_TEST_HOST")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            let exe = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../shiki-wasip2-https-test-host/target/debug")
                .join(format!(
                    "shiki-wasip2-https-test-host{}",
                    std::env::consts::EXE_SUFFIX
                ));
            assert!(
                exe.is_file(),
                "build the standalone shiki-wasip2-https-test-host or set SHIKI_HTTPS_TEST_HOST"
            );
            exe
        })
}

fn program(g: &Guest, proxy: bool, body: &str) {
    let entry = if proxy {
        r#"pub async fn handle(req: http.Request) -> Result[http.Response, String] effects { Async, Network, Clock } {
          await exercise()?
          Ok(http.empty(200))
        }"#
    } else {
        "async fn main() -> Result[Unit, String] effects { Async, Network, Clock } { await exercise() }"
    };
    g.source(&format!("{body}\n{entry}"));
}

fn run(g: &Guest, proxy: bool, trust: &str) -> (String, String) {
    g.component(true, proxy);
    let component = fs::read(g.dir.path().join("guest.wasm")).unwrap();
    assert!(!component.windows(13).any(|w| w == b"wasi:sockets/"));
    let out = success(
        Command::new(host())
            .current_dir(&g.dir)
            .args([if proxy { "http" } else { "cli" }, "guest.wasm", trust])
            .output()
            .unwrap(),
    );
    (
        String::from_utf8(out.stdout).unwrap(),
        String::from_utf8(out.stderr).unwrap(),
    )
}

#[test]
fn hostname_client_tls_plain_redirect_cookie_and_gzip() {
    for g in guests() {
        g.file("grants.json",r#"{"https_hosts":["API.test","api.test:8443","xn--bcher-kva.test","other.test"],"http":["Plain.Example.org:80","Plain.Example.org:8080"],"network":["127.0.0.1:80"]}"#);
        for proxy in [false, true] {
            program(&g, proxy, include_str!("https.shiki"));
            let (calls, server) = run(&g, proxy, "trusted");
            // No hidden retries, failed validations, or cross-origin second requests.
            let expected = [
                ("https", "api.test", "/a"),
                ("https", "api.test", "/b"),
                ("https", "api.test:8443", "/c"),
                ("https", "xn--bcher-kva.test", "/d"),
                ("https", "api.test", "/post?a=1"),
                ("https", "api.test", "/cross"),
                ("https", "api.test", "/missing"),
                ("https", "api.test", "/again"),
                ("https", "api.test", "/fresh"),
                ("https", "other.test", "/san"),
                ("https", "api.test", "/same"),
                ("https", "api.test", "/cookie"),
                ("https", "api.test", "/cross"),
                ("https", "api.test", "/port"),
                ("https", "api.test", "/down"),
                ("https", "api.test", "/loop"),
                ("http", "plain.example.org", "/"),
                ("http", "plain.example.org", "/"),
                ("http", "plain.example.org:8080", "/"),
                ("http", "127.0.0.1:80", "/numeric"),
                ("http", "127.0.0.1:80", "/fixed"),
                ("https", "api.test", "/gzip"),
                ("https", "api.test", "/gzip"),
            ];
            assert_eq!(
                calls.lines().collect::<Vec<_>>(),
                expected.map(|(scheme, host, path)| format!("hook {scheme} {host} {path}"))
            );
            let wire = expected
                .into_iter()
                .filter(|(_, _, p)| *p != "/san")
                .map(|(_, host, path)| {
                    let method = if path.starts_with("/post") {
                        "POST"
                    } else {
                        "GET"
                    };
                    format!("wire {host} {method} {path}")
                })
                .collect::<Vec<_>>();
            assert_eq!(
                server
                    .lines()
                    .filter(|s| s.starts_with("wire "))
                    .collect::<Vec<_>>(),
                wire
            );
            assert!(server.contains("certificate rejected:"), "{server}");
        }
    }
}

#[test]
fn denied_names_never_reach_host_and_untrusted_ca_fails() {
    for g in guests() {
        for proxy in [false, true] {
            program(
                &g,
                proxy,
                r#"import std.http
async fn exercise() -> Result[Unit, String] effects {Async, Network} {
  let a = "https://api.test"
  if (await Http.get(a, "/")) != Err("permission denied: Http.get") { return Err("get") }
  if (await Http.connect(a)).is_ok() { return Err("connect") }
  Ok(())
}"#,
            );
            for grants in [
                "{}",
                r#"{"https_hosts":[]}"#,
                r#"{"http":["api.test:443"],"https_hosts":["api.test:8443"]}"#,
            ] {
                g.file("grants.json", grants);
                let (calls, server) = run(&g, proxy, "trusted");
                assert!(calls.is_empty() && server.is_empty(), "{calls} {server}");
            }
            g.file("grants.json", r#"{"https_hosts":["api.test"]}"#);
            program(
                &g,
                proxy,
                r#"import std.http
async fn exercise() -> Result[Unit, String] effects {Async, Network} {
  if (await Http.get("https://api.test", "/")) != Err("network operation failed: Http.get") { return Err("unexpected trust") }
  Ok(())
}"#,
            );
            let (calls, server) = run(&g, proxy, "untrusted");
            assert_eq!(calls, "hook https api.test /\n");
            assert!(
                server.contains("certificate rejected:") && !server.contains("wire "),
                "{server}"
            );
        }
    }
}

#[test]
fn stock_wasmtime_reaches_tls_but_does_not_trust_test_ca() {
    for g in guests() {
        let mut child = Command::new(host())
            .arg("server")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut port = [0; 2];
        child
            .stdout
            .as_mut()
            .unwrap()
            .read_exact(&mut port)
            .unwrap();
        let authority = format!("localhost:{}", u16::from_be_bytes(port));
        g.file(
            "grants.json",
            &format!(r#"{{"https_hosts":["{authority}"]}}"#),
        );
        for proxy in [false, true] {
            program(
                &g,
                proxy,
                &format!(
                    r#"import std.http
async fn exercise() -> Result[Unit, String] effects {{Async, Network}} {{
  if (await Http.get("https://{authority}", "/")) != Err("network operation failed: Http.get") {{ return Err("TLS") }}
  Ok(())
}}"#
                ),
            );
            if proxy {
                g.serve(true).request("GET", "/", b"", 200);
            } else {
                g.component(true, false);
                success(g.standalone(&["-S", "http"]).output().unwrap());
            }
        }
        child.kill().unwrap();
        let output = child.wait_with_output().unwrap();
        let log = String::from_utf8(output.stderr).unwrap();
        assert_eq!(log.matches("TLS rejected:").count(), 2, "{log}");
        assert!(!log.contains("wire "), "{log}");
    }
}

fn positioned_errors(target: &str, cases: &[(&str, usize, &str)]) {
    for g in guests() {
        for &(call, column, reason) in cases {
            g.source(&format!("import std.http\nimport std.web\nasync fn main() -> Result[Unit,String] effects {{Async, Network, Clock}} {{\n  let _ = await {call}?\n  Ok(())\n}}"));
            let out = g
                .command(env!("CARGO_BIN_EXE_shiki"))
                .args(["build", "main.shiki", "--target", target, "-o", "no.wasm"])
                .output()
                .unwrap();
            let err = String::from_utf8_lossy(&out.stderr);
            let location = format!("main.shiki:4:{column}: error[SHK-B001]:");
            assert!(
                !out.status.success()
                    && err
                        .lines()
                        .any(|line| line.contains(&location) && line.contains(reason)),
                "{call}: {out:?}"
            );
            assert!(!g.dir.path().join("no.wasm").exists());
        }
    }
}

#[test]
fn pinned_calls_are_positioned_build_errors() {
    positioned_errors(
        "wasip2",
        &[
            (
                r#"Https.request("api.test","127.0.0.1:443","GET","/",[],[])"#,
                17,
                "cannot pin",
            ),
            (
                r#"web.https("api.test","127.0.0.1:443",http.get("/"))"#,
                11,
                "cannot pin",
            ),
            (
                r#"web.client_https_at(web.client(web.client_options())?, "api.test", "127.0.0.1:443", http.get("/"),0)"#,
                11,
                "cannot pin",
            ),
        ],
    );
}

#[test]
fn preview1_network_calls_require_preview2_at_the_call_site() {
    let reason = "(requires --target wasip2)";
    positioned_errors(
        "wasm",
        &[
            (r#"Http.connect("https://api.test")"#, 11, reason),
            (
                r#"web.request("https://api.test", http.get("/"))"#,
                11,
                reason,
            ),
            (
                r#"web.fetch(web.client(web.client_options())?, "https://api.test/", http.get("/"))"#,
                11,
                reason,
            ),
            (
                r#"web.fetch_at(web.client(web.client_options())?, "https://api.test/", http.get("/"),0)"#,
                11,
                reason,
            ),
            (
                r#"web.client_request(web.client(web.client_options())?, "127.0.0.1:80", http.get("/"))"#,
                11,
                reason,
            ),
            (
                r#"web.client_request_at(web.client(web.client_options())?, "127.0.0.1:80", http.get("/"),0)"#,
                11,
                reason,
            ),
        ],
    );
}

#[test]
fn unsupported_web_servers_and_http3_report_the_call_site() {
    let reason = "use a WASI HTTP handle entry point";
    positioned_errors(
        "wasip2",
        &[
            (
                r#"web.http3("api.test","127.0.0.1:443",http.get("/"))"#,
                11,
                "HTTP/3 is not available",
            ),
            (
                r#"web.listen_with("127.0.0.1:80",web.serve_options())"#,
                11,
                reason,
            ),
            (
                r#"web.listen_tls_with("127.0.0.1:80",web.serve_options())"#,
                11,
                reason,
            ),
        ],
    );
}

#[test]
fn unsupported_web_streams_report_the_call_site() {
    let reason = "streaming HTTP is not available";
    positioned_errors(
        "wasm",
        &[
            (
                r#"web.request_stream("api.test:80",http.get("/"),web.stream_options())"#,
                11,
                reason,
            ),
            (
                r#"web.listen_stream("127.0.0.1:80",web.stream_options())"#,
                11,
                reason,
            ),
            (
                r#"web.listen_stream_tls("127.0.0.1:80",web.stream_options())"#,
                11,
                reason,
            ),
        ],
    );
    positioned_errors(
        "wasip2",
        &[
            (
                r#"web.listen_stream("127.0.0.1:80",web.stream_options())"#,
                11,
                reason,
            ),
            (
                r#"web.listen_stream_tls("127.0.0.1:80",web.stream_options())"#,
                11,
                reason,
            ),
        ],
    );
}

#[test]
fn https_policy_rejects_ambiguous_authorities_before_emitting_a_component() {
    for g in guests() {
        g.source("fn main() -> Unit { () }");
        let mut policies = vec![
            r#"{"https_hosts":null}"#.to_string(),
            r#"{"https_hosts":[{"host":"api.test","pin":"bad"}]}"#.to_string(),
            r#"{"https_hosts":["api.test","Api.test:443"]}"#.to_string(),
            r#"{"https_hosts":["api.test"],"ca_der":"bad"}"#.to_string(),
            r#"{"https_hosts":["api.test"],"https_hosts":[]}"#.to_string(),
        ];
        for bad in [
            "",
            " API.test",
            "*.test",
            "http://api.test",
            "api.test/",
            "user@localhost",
            "a..test",
            "-a.test",
            "a-.test",
            "test.",
            "例.test",
            "127.0.0.1",
            "127.1",
            "2130706433",
            "0177.0.0.1",
            "0xfF",
            "test.0x",
            "[::1]",
            "api.test:",
            "api.test:+443",
            "api.test:0",
            "api.test:0443",
            "api.test:65536",
            &"a".repeat(64),
            &format!("{}a", "ab.".repeat(85)),
        ] {
            policies.push(serde_json::json!({"https_hosts":[bad]}).to_string());
        }
        for policy in policies {
            g.file("grants.json", &policy);
            let out = g
                .cli("build")
                .args(["--policy", "grants.json", "-o", "no.wasm"])
                .output()
                .unwrap();
            assert!(
                !out.status.success() && String::from_utf8_lossy(&out.stderr).contains("SHK-I005"),
                "{policy}: {out:?}"
            );
            assert!(!g.dir.path().join("no.wasm").exists());
        }
    }
}

fn both_worlds(body: &str, check: impl Fn(&str, &str)) {
    for g in guests() {
        g.file(
            "grants.json",
            r#"{"https_hosts":["api.test"],"clock":true}"#,
        );
        for proxy in [false, true] {
            program(&g, proxy, body);
            let (calls, server) = run(&g, proxy, "trusted");
            check(&calls, &server);
        }
    }
}

#[test]
fn redirects_rewrite_or_preserve_posts_and_stop_before_invalid_hops() {
    both_worlds(
        r#"import std.http
import std.web
async fn exercise() -> Result[Unit, String] effects {Async, Network} {
  let a = "https://api.test"
  let c = web.client(web.ClientOptions { max_redirects: 1, .. })?
  let post = http.Request { method: "POST", path: "/", headers: [("content-type","application/octet-stream")], body: [0,255] }
  for code in ["301","302","303","307","308"] {
    let got = await web.fetch_at(c, a + "/r" + code, post, 0)?
    if got.redirects != 1 || got.response.status != 200 { return Err(code) }
  }
  for pair in [("/no-location","redirect response missing Location header"),
               ("/two-locations","redirect response has multiple Location headers"),
               ("/limit","too many redirects")] {
    let (path, expected) = pair
    match await web.fetch_at(c, a + path, http.get("/"), 0) {
      Err(e) if e == expected => (),
      _ => return Err(path),
    }
  }
  Ok(())
}"#,
        |calls, server| {
            let mut paths = Vec::new();
            for code in [301, 302, 303, 307, 308] {
                paths.push(format!("/r{code}"));
                paths.push(format!("/after{code}"));
            }
            paths.extend(["/no-location", "/two-locations", "/limit", "/step"].map(String::from));
            assert_eq!(
                calls.lines().collect::<Vec<_>>(),
                paths
                    .iter()
                    .map(|p| format!("hook https api.test {p}"))
                    .collect::<Vec<_>>()
            );
            // The TLS peer checks the method, entity headers and bytes at each hop.
            assert_eq!(
                server.matches("wire api.test ").count(),
                paths.len(),
                "{server}"
            );
        },
    );
}

#[test]
fn https_body_limit_is_inclusive_in_each_direction() {
    both_worlds(
        r#"import std.http
async fn exercise() -> Result[Unit, String] effects {Async, Network} {
  let a = "https://api.test"
  let (_, _, data) = await Http.request(a, "GET", "/full", [], [])?
  if data.len() != 16777216 { return Err("short read") }
  let _ = await Http.post(a, "/sink", [], data)?
  if (await Http.post(a, "/too-big", [], data.push(7))).is_ok() { return Err("oversized post") }
  if (await Http.request(a, "GET", "/overflow", [], [])).is_ok() { return Err("oversized response") }
  Ok(())
}"#,
        |calls, _| {
            assert_eq!(
                calls,
                "hook https api.test /full\nhook https api.test /sink\nhook https api.test /overflow\n"
            );
        },
    );
}

#[test]
fn repeated_https_cancellation_releases_bounded_handles() {
    both_worlds(
        r#"import std.http
async fn stall(client: HttpClient) -> Unit effects {Async, Network} {
  let _ = await Http.send(client, "GET", "/stall", [], [])
}
async fn exercise() -> Result[Unit, String] effects {Async, Network, Clock} {
  let a = "https://api.test"
  for i in 0..<100 {
    let c = await Http.connect(a)?
    if (await Task.timeout(5, stall(c))) != Err("timeout") { return Err("stall") }
    for j in 0..<20 {
      let (status, _, _) = await Http.send(c, "GET", "/ok", [], [])?
      if status != 200 { return Err("status") }
    }
    await Http.disconnect(c)?
  }
  if (await Http.get(a, "/done")?) != "api.test" { return Err("final request") }
  Ok(())
}"#,
        |calls, server| {
            assert_eq!(calls.matches("hook https api.test /stall\n").count(), 100);
            assert_eq!(server.matches("wire api.test GET /ok\n").count(), 2000);
            assert!(server.ends_with("wire api.test GET /done\n"));
        },
    );
}

#[test]
fn reused_proxy_resets_client_slots_and_credentials() {
    for g in guests() {
        g.file("grants.json", r#"{"https_hosts":["api.test"]}"#);
        g.source(
            r#"import std.http
import std.web
pub async fn handle(req: http.Request) -> Result[http.Response, String] effects {Async, Network} {
  let a = "https://api.test"
  let mut headers: Array[(String,String)] = []
  for key in ["authorization","cookie"] {
    if let Some(value) = req.header(key) { headers = headers.push((key,value)) }
  }
  let c = web.client(web.ClientOptions { use_cookies: true, .. })?
  let outgoing = http.Request { headers, ..http.get("/") }
  let reply = await web.fetch_at(c, a + req.path, outgoing, 0)?
  if reply.response.status != 200 { return Err("response") }
  // Deliberately leave every slot occupied at the end of each invocation.
  for i in 0..<32 { let _ = await Http.connect(a)? }
  if (await Http.connect(a)).is_ok() { return Err("capacity") }
  Ok(http.empty(200))
}"#,
        );
        let (calls, server) = run(&g, true, "reuse");
        assert_eq!(
            calls,
            "hook https api.test /first\nhook https api.test /next\nhook https api.test /next\n"
        );
        assert_eq!(
            server,
            "wire api.test GET /first\nwire api.test GET /next\nwire api.test GET /next\n"
        );
    }
}

const STREAM_GRANTS: &str = r#"{"https_hosts":["api.test"],"http":["plain.example.org:80"],"clock":true,"timeout_ms":1500,"idle_timeout_ms":2500,"stream_limit":20971520}"#;

#[test]
fn chunked_upload_download_and_split_events_in_both_worlds() {
    for g in guests() {
        g.file("grants.json", STREAM_GRANTS);
        for proxy in [false, true] {
            program(&g, proxy, include_str!("body.shiki"));
            let (calls, server) = run(&g, proxy, "stream");
            assert_eq!(
                calls,
                concat!(
                    "hook https api.test /large\n",
                    "hook https api.test /post?a=1\nhook https api.test /post?a=1\n",
                    "hook https api.test /events\nhook http plain.example.org:80 /events\n"
                )
            );
            assert!(
                server.contains("verified chunked upload 20971520"),
                "{server}"
            );
        }
    }
}

/// #1128. An upload with a declared length has no chunks. One that does not
/// match its length is aborted.
#[test]
fn an_upload_declares_its_length() {
    for g in guests() {
        g.file("grants.json", STREAM_GRANTS);
        for proxy in [false, true] {
            program(&g, proxy, include_str!("body_length.shiki"));
            let (calls, server) = run(&g, proxy, "stream");
            assert_eq!(calls.matches("hook https api.test /sized\n").count(), 4);
            assert_eq!(calls.matches("hook https api.test /short\n").count(), 3);
            // The reset of a request may overtake its connection.
            assert!(!server.contains("accepted a short upload"), "{server}");
            assert!(server.matches("aborted sized upload 4").count() <= 3);
        }
    }
}

#[test]
fn proxy_streams_incoming_and_outgoing_bodies_and_reuses_its_store() {
    for g in guests() {
        g.file("grants.json", STREAM_GRANTS);
        g.source(include_str!("body_proxy.shiki"));
        let (calls, _) = run(&g, true, "relay");
        assert!(calls.is_empty());
    }
}

#[test]
fn body_limits_deadlines_and_cancellation_release_bounded_handles() {
    for g in guests() {
        g.file("grants.json", STREAM_GRANTS);
        for proxy in [false, true] {
            program(&g, proxy, include_str!("body_limits.shiki"));
            let (calls, server) = run(&g, proxy, "stream");
            assert!(server.matches("stalled upload").count() >= 2, "{server}");
            assert_eq!(calls.matches("hook https api.test /idle\n").count(), 102);
            assert_eq!(calls.matches("hook https api.test /no-read\n").count(), 53);
            assert_eq!(calls.matches("hook https api.test /events\n").count(), 50);
            assert_eq!(calls.matches("hook https api.test /lines\n").count(), 33);
            assert!(calls.ends_with("hook https api.test /\n"));
        }
    }
}
