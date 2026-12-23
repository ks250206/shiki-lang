//! `Tcp.listen` in the interpreter and in the checker (#686, ADR 0377).
//! `selfhost_net.rs` compares the servers themselves with Native Core.
#![cfg(not(target_family = "wasm"))]
use serde_json::{Value, json};
use std::{fs, path::Path, process::Command};

fn shiki(dir: &Path, args: &[&str]) -> (bool, String) {
    let o = Command::new(env!("CARGO_BIN_EXE_shiki"))
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap();
    let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
    (o.status.success(), text(&o.stdout) + &text(&o.stderr))
}

fn program(source: &str, policy: &Value) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("main.shiki"), source).unwrap();
    fs::write(dir.path().join("policy.json"), policy.to_string()).unwrap();
    dir
}

fn run(source: &str, policy: &Value) -> (bool, String) {
    let dir = program(source, policy);
    shiki(
        dir.path(),
        &["run", "main.shiki", "--policy", "policy.json"],
    )
}

fn address() -> String {
    let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    free.local_addr().unwrap().to_string()
}

const LISTEN: &str = r#"
async fn main() -> Result[Unit, String] effects { Async, Console, Network } {
  let l = await Tcp.listen("127.0.0.1:0")?
  println((await Tcp.local_address(l)?).starts_with("127.0.0.1:"))
  await Tcp.close(l)
}
"#;

#[test]
fn a_missing_grant_names_the_policy_key() {
    let (ok, out) = run(LISTEN, &json!({"listen": ["127.0.0.1:1"]}));
    assert!(!ok);
    assert!(out.contains("permission denied: Tcp.listen"), "{out}");
    assert!(out.contains("tcp_listen"), "{out}");
    let granted = json!({"tcp_listen": [{"address": "127.0.0.1:0"}]});
    assert_eq!(run(LISTEN, &granted), (true, "true\n".into()));
}

#[test]
fn malformed_listen_grants_are_not_widened() {
    let at = "127.0.0.1:8080";
    for (rules, message) in [
        (json!([at]), "invalid type"),
        (json!([{"address": "localhost:8080"}]), "address"),
        (json!([{"address": at, "allow": []}]), "at least one CIDR"),
        (
            json!([{"address": at, "allow": ["10.0.0.1/8"]}]),
            "without host bits",
        ),
        (
            json!([{"address": at, "allow": ["everyone"]}]),
            "invalid tcp_listen CIDR",
        ),
        (json!([{"address": at, "max_connections": 0}]), "1"),
        (json!([{"address": at, "max_connections": 1025}]), "1024"),
        (json!([{"address": at, "clients": []}]), "unknown field"),
        (
            json!([{"address": at}, {"address": at}]),
            "duplicate tcp_listen address",
        ),
    ] {
        let (ok, out) = run(LISTEN, &json!({"tcp_listen": rules}));
        assert!(!ok && out.contains(message), "{rules}: {out}");
        assert!(!out.contains("permission denied"), "{rules}: {out}");
    }
}

/// `allow` opens an address on every interface, for these clients only.
#[test]
fn allow_opens_an_address_other_than_loopback() {
    let at = address();
    let every = at.replace("127.0.0.1", "0.0.0.0");
    let source = r#"
async fn main() -> Result[Unit, String] effects { Async, Console, Network } {
  let l = await Tcp.listen("EVERY")?
  let (a, b) = await Task.zip(Tcp.accept(l), Tcp.connect("AT"))
  println(await Tcp.write(b?, [1, 2]))
  println(await Tcp.read_exact(a?, 2))
  await Tcp.close(l)
}
"#
    .replace("EVERY", &every)
    .replace("AT", &at);
    let policy = |allow: &str| {
        json!({
            "network": [at], "timeout_ms": 300,
            "tcp_listen": [{"address": every, "allow": [allow]}],
        })
    };
    assert_eq!(
        run(&source, &policy("127.0.0.0/8")),
        (true, "Ok(())\nOk([1, 2])\n".into())
    );
    let (ok, out) = run(&source, &policy("192.0.2.0/24"));
    assert!(!ok && out.contains("timeout or cancellation"), "{out}");
}

#[test]
fn a_program_may_have_a_tcp_listener_of_its_own() {
    let source = r#"
struct TcpListener { name: String }

async fn main() -> Result[Unit, String] effects { Async, Console, Network } {
  let mine = TcpListener { name: "mine" }
  let l = await Tcp.listen("127.0.0.1:0")?
  println(mine.name)
  println(await Tcp.close(l))
  Ok(())
}
"#;
    assert_eq!(
        run(source, &json!({"tcp_listen": [{"address": "127.0.0.1:0"}]})),
        (true, "mine\nOk(())\n".into())
    );
}

#[test]
fn calls_are_checked_like_the_other_operations() {
    let body = |body: &str, effects: &str| {
        format!(
            "async fn use_it(l: TcpListener, s: TcpStream) -> Result[Unit, String] effects {{ {effects} }} {{\n  {body}\n  Ok(())\n}}\n\nfn main() {{}}\n"
        )
    };
    let all = "Async, Network";
    for good in [
        "(await Tcp.close(l))?",
        "(await Tcp.close(s))?",
        "(await Tcp.close(await Tcp.accept(l)?))?",
        "let _ = await Tcp.read_exact(s, 4)?",
    ] {
        let dir = program(&body(good, all), &json!({}));
        let (ok, out) = shiki(dir.path(), &["check", "main.shiki"]);
        assert!(ok, "{good}: {out}");
    }
    for (bad, effects, code) in [
        ("(await Tcp.close(1))?", all, "SHK-T"),
        ("let _ = await Tcp.accept(s)?", all, "SHK-T"),
        ("let _ = await Tcp.read_exact(l, 4)?", all, "SHK-T"),
        ("let _ = await Tcp.listen(80)?", all, "SHK-T"),
        ("let _ = await Tcp.recv(l)?", all, "SHK-T"),
        ("let _ = await Tcp.accept(l)?", "Async", "SHK-E"),
    ] {
        let dir = program(&body(bad, effects), &json!({}));
        let (ok, out) = shiki(dir.path(), &["check", "main.shiki"]);
        assert!(!ok && out.contains(code), "{bad}: {out}");
    }
}

/// Every declaration and rewrite of the loader comes before `Tcp.close` is
/// told apart, or its placeholder would stay (ADR 0377).
#[test]
fn close_is_resolved_beside_the_other_extensions() {
    let policy = json!({"tcp_listen": [{"address": "127.0.0.1:0"}]});
    for (setup, effects) in [
        ("let w = await Watch.new(1)?", ""),
        ("let b: Broadcast[Int] = await Broadcast.new(2)?", ""),
        (
            "let c = await Channel.new[Int](1)?\n  println(await Channel.try_send(c, 1)?)",
            "",
        ),
        ("let m = await Mutex.new(1)?", ""),
        (
            "let v: Simd[F64, 4] = Simd.splat(1.0)\n  println(v.reduce_add())",
            "",
        ),
        ("println([Complex(1.0, 2.0)].fft()?.len())", ""),
        (
            "println(await Task.timeout(500, Task.timeout(400, Task.sleep(1)))?)",
            ", Clock",
        ),
    ] {
        let source = |close: &str| {
            format!(
                "async fn main() -> Result[Unit, String] effects {{ Async, Console, Network{effects} }} {{\n  {setup}\n  let l = await Tcp.listen(\"127.0.0.1:0\")?\n  println(await Tcp.close({close}))\n  println((await Tcp.accept(l)).err())\n  Ok(())\n}}\n"
            )
        };
        let mut policy = policy.clone();
        policy["clock"] = json!(true);
        let (ok, out) = run(&source("l"), &policy);
        assert!(
            ok && out.ends_with("Ok(())\nSome(\"listener closed\")\n"),
            "{setup}: {out}"
        );
        for wrong in ["1", "\"l\"", "[l]"] {
            let dir = program(&source(wrong), &policy);
            let (ok, out) = shiki(dir.path(), &["check", "main.shiki"]);
            assert!(
                !ok && out.contains("SHK-T") && out.contains("TcpStream"),
                "{setup}, {wrong}: {out}"
            );
        }
    }
}

/// A server that lost a socket each round could not finish with so few open
/// files.
#[cfg(unix)]
#[test]
fn abandoned_servers_leave_no_open_file() {
    let at = address();
    let source = r#"
async fn served(at: String) -> Result[Array[Int], String] effects { Async, Network } {
  let l = await Tcp.listen(at)?
  let (a, b) = await Task.zip(Tcp.accept(l), Tcp.connect(at))
  let (a, b) = (a?, b?)
  (await Tcp.write(b, [1]))?
  await Tcp.read_exact(a, 2)
}

async fn main() -> Result[Unit, String] effects { Async, Clock, Console, Network } {
  let mut wrong = 0
  for _ in 0..<200 {
    if (await Task.timeout(3, served("AT"))) != Err("timeout") { wrong += 1 }
  }
  println(wrong)
  Ok(())
}
"#
    .replace("AT", &at);
    let dir = program(
        &source,
        &json!({"clock": true, "network": [at], "tcp_listen": [{"address": at}]}),
    );
    let o = Command::new("sh")
        .current_dir(&dir)
        .args([
            "-c",
            "ulimit -n 64 && exec \"$0\" run main.shiki --policy policy.json",
        ])
        .arg(env!("CARGO_BIN_EXE_shiki"))
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&o.stdout), "0\n", "{o:?}");
}

/// `std.io.read_exact` reads any `Reader`.
#[test]
fn io_reads_an_exact_count() {
    let source = r#"
import std.io

async fn main() -> Result[Unit, String] effects { Async, Console, Network } {
  let r = await io.from_bytes([1, 2, 3, 4, 5])?
  println(await io.read_exact(r, 0))
  println(await io.read_exact(r, 4))
  println(await io.read_exact(r, -1))
  println(await io.read_exact(r, 2))
  Ok(())
}
"#;
    let (ok, out) = run(source, &json!({}));
    assert!(ok, "{out}");
    assert_eq!(
        out,
        "Ok([])\nOk([1, 2, 3, 4])\nErr(\"expected a byte count of 0..16777216\")\nErr(\"unexpected end of stream: 1 of 2 bytes\")\n"
    );
}

/// No target without sockets takes the declaration for an implementation.
#[test]
fn other_targets_refuse_a_listener() {
    let dir = program(LISTEN, &json!({}));
    for (target, output) in [
        ("js", "out.mjs"),
        ("wasm", "out.wasm"),
        ("wasm-gc", "out.wasm"),
        ("wasip1", "out.wasm"),
        ("wasip2", "out.wasm"),
    ] {
        let args = ["build", "main.shiki", "--target", target, "-o", output];
        let (ok, out) = shiki(dir.path(), &args);
        assert!(!ok && out.contains("SHK-B001"), "{target}: {out}");
        assert!(!dir.path().join(output).exists(), "{target}");
    }
}
