//! Stage 2 TestPlan and native dispatcher (ADR 0399).
#![cfg(not(target_family = "wasm"))]
use serde_json::Value;
use std::{
    fs,
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    path::Path,
    process::{Command, Output},
    time::Duration,
};

#[path = "../src/compiler_host/test_process.rs"]
mod test_process;

fn command(dir: &Path) -> Option<Command> {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_shiki"));
    let stage =
        std::env::var_os("SHIKI_TEST_STAGE2").or_else(|| std::env::var_os("SHIKI_STAGE2_BIN"));
    if let Some(stage) = stage {
        cmd.env("SHIKI_STAGE2_BIN", fs::canonicalize(stage).unwrap());
    } else if !cfg!(shiki_embedded_stage2) {
        eprintln!("skipping Stage 2 integration test without a compiler");
        return None;
    }
    cmd.current_dir(dir)
        .env_remove("SHIKI_FRONTEND")
        .env_remove("SHIKI_PIPELINE_TRACE")
        .env("SHIKI_TEST_CACHE", dir.join("cache"))
        .args(["test", "suite.shiki"]);
    Some(cmd)
}

fn cli(dir: &Path) -> Option<Command> {
    let mut cmd = command(dir)?;
    cmd.arg("--format=json");
    Some(cmd)
}

fn summary(out: &Output) -> Value {
    let text = String::from_utf8_lossy(&out.stderr);
    let event: Value = serde_json::from_str(text.lines().last().unwrap_or_default())
        .unwrap_or_else(|_| panic!("{text}"));
    assert_eq!(event["schemaVersion"], 1, "{text}");
    assert!(event["tests"].is_array(), "{text}");
    event
}

#[test]
fn phase17_plan_filters_fixtures_and_snapshots() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let Some(mut list) = cli(dir) else { return };
    let source = r#"linear struct Ticket { id: Int }
fn number[const N: Nat](v: Ticket) -> Int { v.id }
@before_each fn setup() -> Int { 40 }
@after_each fn cleanup(n: Int) { assert n == 40 }
@describe("math") {
  @test(cases = [(2, 42), (3, 43)])
  fn sum(n: Int, a: Int, expected: Int) { assert number[2](Ticket { id: n + a }) == expected }
  @test(snapshot) fn view(n: Int) -> String effects { Console } {
    println("guest output")
    "answer " + n.to_string() + "\nend"
  }
}
@test(ignore) fn ignored(n: Int) { assert false }
@test(skip) fn skipped(n: Int) { assert false }
"#;
    let file = dir.join("suite.shiki");
    fs::write(&file, source).unwrap();
    let out = list.arg("--list").output().unwrap();
    let listing = summary(&out);
    assert!(out.status.success());
    assert_eq!(listing["event"], "list");
    let cases = listing["tests"].as_array().unwrap();
    assert_eq!(cases.len(), 5);
    assert_eq!(cases[1]["name"], "math/sum[1]");
    assert_eq!(cases[1]["arguments"], "(3, 43)");
    assert_eq!(cases[1]["line"], 7);
    assert_eq!(cases[1]["hooks"].as_array().unwrap().len(), 2);
    assert_eq!(cases[2]["snapshot"], true);
    assert_eq!(cases[3]["ignore"], true);
    assert_eq!(cases[4]["skip"], true);
    assert!(!dir.join("__snapshots__").exists());
    let run = |args: &[&str]| cli(dir).unwrap().args(args).output().unwrap();
    let first = run(&[]);
    let report = summary(&first);
    assert_eq!(report["passed"], 3, "{report}");
    assert_eq!(report["skipped"], 2);
    assert_eq!(report["event"], "summary");
    assert_eq!(report["tests"][2]["event"], "test");
    assert_eq!(report["tests"][2]["id"], cases[2]["id"]);
    assert_eq!(report["tests"][2]["snapshot"], "written");
    assert_eq!(report["tests"][2]["stdout"], "guest output\n");
    let filtered = summary(&run(&["--filter", "sum[1]"]));
    assert_eq!(filtered["passed"], 1);
    assert_eq!(filtered["skipped"], 4);
    fs::write(&file, source.replace("answer ", "value ")).unwrap();
    let mismatch = run(&["--filter", "view"]);
    assert!(!mismatch.status.success());
    assert!(String::from_utf8_lossy(&mismatch.stderr).contains("\"diff\""));
    let updated = summary(&run(&["--failed", "--update-snapshots"]));
    assert_eq!(updated["passed"], 1);
    assert_eq!(updated["tests"][2]["snapshot"], "updated");
    assert_eq!(summary(&run(&["--failed"]))["skipped"], 5);
    assert_eq!(
        summary(&run(&["--filter", "view"]))["tests"][2]["snapshot"],
        "matched"
    );
}

#[test]
fn one_link_distinct_children_and_capture() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let Some(mut cmd) = cli(dir) else { return };
    // Stage 0 could run this suite. A failure resembling a lowering error
    // must never ask the parent to replay the first side effect.
    fs::write(
        dir.join("suite.shiki"),
        r#"@test fn first() effects { Console } { println("started-once"); eprintln("pass err") }
@test fn broken() effects { Console } {
  println("fail <out>")
  eprintln("SHK-B001 unsupported Core sentinel")
  assert false
}
@test fn last() effects { Console } { println("still here") }
"#,
    )
    .unwrap();
    let trace = dir.join("trace.jsonl");
    let out = cmd
        .env("SHIKI_PIPELINE_TRACE", &trace)
        .args(["--junit", "results.xml"])
        .output()
        .unwrap();
    let report = summary(&out);
    assert!(!out.status.success());
    assert!(
        !fs::read_dir(dir)
            .unwrap()
            .flatten()
            .any(|e| e.path().join("tests.exe").exists())
    );
    assert_eq!(report["passed"], 2, "{report}");
    assert_eq!(report["failed"], 1);
    let tests = &report["tests"];
    assert_eq!(tests[0]["stdout"], "started-once\n");
    assert_eq!(tests[0]["stderr"], "pass err\n");
    assert_eq!(tests[1]["stdout"], "fail <out>\n");
    assert!(tests[1]["stderr"].as_str().unwrap().contains("sentinel"));
    assert_eq!(tests[2]["stdout"], "still here\n");
    assert!(out.stdout.is_empty());
    let xml = fs::read_to_string(dir.join("results.xml")).unwrap();
    for snippet in [
        "<system-out>started-once",
        "fail &lt;out&gt;",
        "<system-err>pass err",
        "unsupported Core sentinel",
        "still here",
    ] {
        assert!(xml.contains(snippet), "{xml}");
    }
    let trace = fs::read_to_string(trace).unwrap();
    assert_eq!(trace.lines().count(), 1, "{trace}");
    let row: Value = serde_json::from_str(&trace).unwrap();
    assert_eq!(row["frontend"], "stage2");
    let events = row["events"].as_array().unwrap();
    assert_eq!(
        events
            .iter()
            .filter(|e| e["event"] == "native-link")
            .count(),
        1,
        "{trace}"
    );
    assert!(!events.iter().any(|e| e["event"] == "handoff"));
    let pids: std::collections::BTreeSet<_> = events
        .iter()
        .filter(|e| e["event"] == "test-case")
        .map(|e| e["pid"].as_u64().unwrap())
        .collect();
    assert_eq!(pids.len(), 3, "{trace}");
    let rerun = cli(dir).unwrap().arg("--failed").output().unwrap();
    assert_eq!(summary(&rerun)["skipped"], 2);
}

#[test]
fn no_post_start_fallback_on_exit_and_report_error() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let Some(mut cmd) = command(dir) else { return };
    fs::write(
        dir.join("suite.shiki"),
        r#"@test fn first() effects { Console } { println("first-marker") }
@test async fn stop() effects { Async, Console } { await Cli.exit(7) }
@test fn last() effects { Console } { println("last-marker") }
"#,
    )
    .unwrap();
    // A directory cannot be a JUnit file. This error occurs only after
    // the isolated exit and both visible side effects (ADR 0310).
    let out = cmd.args(["--no-capture", "--junit", "."]).output().unwrap();
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("SHK-I001") && stderr.contains("SHK-R003"),
        "{stderr}"
    );
    assert_eq!(
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .collect::<Vec<_>>(),
        ["first-marker", "last-marker"]
    );
}

#[test]
fn timeout_overrides_and_coverage_refusal() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let Some(mut cmd) = cli(dir) else { return };
    fs::write(
        dir.join("suite.shiki"),
        r#"@test(timeout_ms = 60) fn short() { while true {} }
@test fn normal() { while true {} }
@test(timeout_ms = 10000) fn later() { assert true }
"#,
    )
    .unwrap();
    let out = cmd.args(["--timeout-ms", "180"]).output().unwrap();
    let report = summary(&out);
    assert_eq!(report["passed"], 1);
    assert_eq!(report["failed"], 2);
    let stderr = String::from_utf8_lossy(&out.stderr);
    for time in [60, 180] {
        assert!(
            stderr.contains(&format!("timed out after {time} ms")),
            "{stderr}"
        );
    }
    for flag in ["--coverage", "--lcov", "--coverage-lcov"] {
        let out = cli(dir)
            .unwrap()
            .args([flag, "coverage.info"])
            .output()
            .unwrap();
        let message = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success()
                && message.contains("SHK-B001")
                && message.contains("LCOV")
                && message.contains(flag),
            "{message}"
        );
        assert!(!dir.join("coverage.info").exists());
    }
}

// The grandchild alone owns the connected socket. Its readiness byte and
// subsequent EOF prove it started and was killed, even if it becomes a zombie.
#[test]
fn descendant_helper() {
    let Ok(addr) = std::env::var("SHIKI_TREE_TEST_ADDR") else {
        return;
    };
    if std::env::var_os("SHIKI_TREE_GRANDCHILD").is_some() {
        let mut socket = TcpStream::connect(addr).unwrap();
        socket.write_all(b"!").unwrap();
        std::thread::sleep(Duration::from_secs(20));
    } else {
        println!("parent started");
        eprintln!("parent stderr");
        let _ = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "descendant_helper", "--nocapture"])
            .env("SHIKI_TREE_GRANDCHILD", "1")
            .status()
            .unwrap();
    }
}

#[test]
fn timeout_kills_grandchild() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let mut cmd = Command::new(std::env::current_exe().unwrap());
    cmd.args(["--exact", "descendant_helper", "--nocapture"])
        .env(
            "SHIKI_TREE_TEST_ADDR",
            listener.local_addr().unwrap().to_string(),
        );
    // Read while the child is alive. Windows may discard unread data on reset.
    let (ready, connected) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let mut byte = [0];
        socket.read_exact(&mut byte).unwrap();
        assert_eq!(byte, *b"!");
        ready.send(socket).unwrap();
    });
    let output = test_process::run(&mut cmd, 1500).unwrap();
    assert!(output.timed_out && !output.status.success() && output.pid > 0);
    assert!(String::from_utf8_lossy(&output.stdout).contains("parent started"));
    assert!(String::from_utf8_lossy(&output.stderr).contains("parent stderr"));
    let mut socket = connected
        .recv_timeout(Duration::from_secs(3))
        .expect("grandchild did not connect");
    let mut byte = [0];
    match socket.read(&mut byte) {
        Ok(0) => (),
        Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset => (),
        other => panic!("grandchild survived: {other:?}"),
    }
}
