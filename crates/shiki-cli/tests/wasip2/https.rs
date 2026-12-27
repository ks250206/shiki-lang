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

#[test]
fn pinned_and_preview1_calls_are_positioned_build_errors() {
    for g in guests() {
        for (target, call) in [
            (
                "wasip2",
                r#"Https.request("api.test","127.0.0.1:443","GET","/",[],[])"#,
            ),
            (
                "wasip2",
                r#"web.https("api.test","127.0.0.1:443",http.get("/"))"#,
            ),
            (
                "wasip2",
                r#"web.client_https_at(web.client(web.client_options())?, "api.test", "127.0.0.1:443", http.get("/"),0)"#,
            ),
            (
                "wasip2",
                r#"web.request_stream("api.test:80",http.get("/"),web.stream_options())"#,
            ),
            ("wasm", r#"Http.connect("https://api.test")"#),
            ("wasm", r#"web.request("https://api.test", http.get("/"))"#),
        ] {
            g.source(&format!("import std.http\nimport std.web\nasync fn main() -> Result[Unit,String] effects {{Async, Network}} {{\n  let _ = await {call}?\n  Ok(())\n}}"));
            let out = g
                .command(env!("CARGO_BIN_EXE_shiki"))
                .args(["build", "main.shiki", "--target", target, "-o", "no.wasm"])
                .output()
                .unwrap();
            let err = String::from_utf8_lossy(&out.stderr);
            assert!(
                !out.status.success() && err.contains("SHK-B001") && err.contains("main.shiki:"),
                "{call}: {out:?}"
            );
            if call.contains("ttps") && target == "wasip2" {
                assert!(err.contains("cannot pin"), "{err}");
            }
            assert!(!g.dir.path().join("no.wasm").exists());
        }
    }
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
