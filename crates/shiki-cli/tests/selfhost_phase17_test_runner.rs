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
        assert!(
            std::env::var("SHIKI_REQUIRE_STAGE2_TESTS").as_deref() != Ok("1"),
            "SHIKI_REQUIRE_STAGE2_TESTS=1 requires a Stage 2 compiler"
        );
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
fn number[const N: Nat](v: Ticket) -> Int { let Ticket { id } = v; id }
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
    // The diagnostic of the runtime is the failure, not output of the test.
    assert_eq!(tests[1]["stderr"], "SHK-B001 unsupported Core sentinel\n");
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
    let rerun = cli(dir).unwrap().arg("--failed").output().unwrap();
    assert_eq!(summary(&rerun)["failures"], serde_json::json!(["stop"]));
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
        if let Ok(parent) = std::env::var("SHIKI_PARENT_READY") {
            let mut ack = [0];
            socket.read_exact(&mut ack).unwrap();
            TcpStream::connect(parent).unwrap();
        }
        std::thread::sleep(Duration::from_secs(20));
    } else {
        println!("parent started");
        eprintln!("parent stderr");
        let mut grandchild = Command::new(std::env::current_exe().unwrap());
        grandchild
            .args(["--exact", "descendant_helper", "--nocapture"])
            .env("SHIKI_TREE_GRANDCHILD", "1");
        if std::env::var_os("SHIKI_TREE_NORMAL").is_some() {
            // Wait for the grandchild's own readiness signal before exiting.
            let ready = TcpListener::bind(("127.0.0.1", 0)).unwrap();
            let _child = grandchild
                .env(
                    "SHIKI_PARENT_READY",
                    ready.local_addr().unwrap().to_string(),
                )
                .spawn()
                .unwrap();
            ready.accept().unwrap();
            std::process::exit(0);
        }
        let _ = grandchild.status().unwrap();
    }
}

#[test]
fn timeout_kills_grandchild() {
    check_tree(false);
}

#[test]
fn normal_exit_kills_grandchild_holding_stdio() {
    check_tree(true);
}

fn check_tree(normal: bool) {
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
        if normal {
            socket.write_all(b"!").unwrap();
        }
        ready.send(socket).unwrap();
    });
    if normal {
        cmd.env("SHIKI_TREE_NORMAL", "1");
    }
    let start = std::time::Instant::now();
    let output = test_process::run(&mut cmd, 3000, None).unwrap();
    assert_eq!(output.timed_out, !normal);
    assert_eq!(output.status.success(), normal);
    assert!(output.pid > 0 && start.elapsed() < Duration::from_secs(10));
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

#[test]
fn runtime_errors_and_private_dispatch() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let Some(mut cmd) = cli(dir) else { return };
    fs::write(
        dir.join("suite.shiki"),
        r#"linear struct Ticket { id: Int }
@test async fn args() -> Result[Unit, String] effects { Async, Console } {
  let arguments = (await Cli.args())?
  assert arguments.len() == 0
  Ok(())
}
@test fn bounds() { let xs = [10]; assert xs[4] == 10 }
@test fn failure() -> Result[Unit, String] { Err("bad input") }
@test fn missing() -> Option[Unit] { None }
"#,
    )
    .unwrap();
    let out = cmd.args(["--junit", "results.xml"]).output().unwrap();
    let report = summary(&out);
    assert_eq!(report["passed"], 1, "{report}");
    assert_eq!(report["tests"][0]["status"], "passed");
    let events = String::from_utf8_lossy(&out.stderr)
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(events[0]["code"], "SHK-R007");
    for (row, expected) in events[1..3].iter().zip([
        r#"the test returned Err("bad input")"#,
        "the test returned None",
    ]) {
        assert_eq!(row["code"], "SHK-R011", "{row}");
        assert_eq!(row["message"], expected);
    }
    let xml = fs::read_to_string(dir.join("results.xml")).unwrap();
    assert!(
        xml.contains("type=\"SHK-R007\"") && xml.contains("the test returned None"),
        "{xml}"
    );
    let text = command(dir).unwrap().output().unwrap();
    let stderr = String::from_utf8_lossy(&text.stderr);
    assert!(
        stderr.contains("error[SHK-R007]")
            && stderr.contains(r#"the test returned Err("bad input")"#),
        "{stderr}"
    );
}

#[test]
fn validate_all_scopes_before_listing_or_filtering() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let Some(_) = cli(dir) else { return };
    for (code, source) in [
        (
            "SHK-T002",
            "@before_each fn setup() -> Int { 1 }\n@test fn bad(x: Bool) {}",
        ),
        (
            "SHK-T013",
            "@before_each fn setup() -> Token { Token { n: 3 } }\n@test fn bad(x: Token) {}",
        ),
        ("SHK-T002", "@before_each fn a() {}\n@before_each fn b() {}"),
        ("SHK-T002", "@test(cases = [true]) fn bad(n: Int) {}"),
        (
            "SHK-T002",
            "@test(cases = [(1, 2)]) fn bad(n: Int, m: Int, o: Int) {}",
        ),
        ("SHK-T002", "@test(timeout_ms = 0) fn bad() {}"),
    ] {
        fs::write(
            dir.join("suite.shiki"),
            format!("linear struct Token {{ n: Int }}\n@describe(\"invalid\") {{\n{source}\n}}\n@test fn selected() {{}}\n"),
        )
        .unwrap();
        for args in [&["--list"][..], &["--filter", "selected"]] {
            let out = cli(dir).unwrap().args(args).output().unwrap();
            let stderr = String::from_utf8_lossy(&out.stderr);
            let d: Value =
                serde_json::from_str(&stderr).unwrap_or_else(|_| panic!("{source}: {stderr}"));
            assert!(
                !out.status.success()
                    && d["code"] == code
                    && d["line"].as_u64().unwrap_or(0) > 1
                    && d["span"]["file"] == "suite.shiki",
                "{source}: {stderr}"
            );
        }
    }
}

#[test]
fn selection_locations_and_empty_suites() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let Some(_) = cli(dir) else { return };
    let file = dir.join("suite.shiki");
    for (source, skipped) in [
        ("fn main() {}", 0),
        ("@test(ignore) fn ignored() { assert false }", 1),
    ] {
        fs::write(&file, source).unwrap();
        let out = cli(dir).unwrap().output().unwrap();
        let report = summary(&out);
        assert!(out.status.success());
        assert_eq!(report["passed"], 0);
        assert_eq!(report["skipped"], skipped);
    }
    fs::write(
        &file,
        "@test(cases = [3]) fn item(n: Int) { assert n == 3 }",
    )
    .unwrap();
    for filter in ["absent", ""] {
        let out = command(dir)
            .unwrap()
            .args(["--filter", filter])
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("suite.shiki:1:1: error[SHK-I001]"),
            "{stderr}"
        );
        let out = cli(dir)
            .unwrap()
            .args(["--filter", filter])
            .output()
            .unwrap();
        let d: Value = serde_json::from_slice(&out.stderr).unwrap();
        assert_eq!(d["span"]["startByte"], 0);
        assert_eq!(d["line"], 1);
    }
    for frontend in ["stage0", "stage2"] {
        let mut cmd = cli(dir).unwrap();
        if frontend == "stage0" {
            cmd.args(["--frontend", "stage0"]);
        }
        let out = cmd.arg("--list").output().unwrap();
        let list = summary(&out);
        assert_eq!(list["event"], "list");
        assert_eq!(list["tests"][0]["arguments"], "(3)");
    }
    assert_eq!(summary(&cli(dir).unwrap().output().unwrap())["passed"], 1);
}

#[test]
fn emission_handoff_only_for_ordinary_programs_before_execution() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let Some(_) = cli(dir) else { return };
    for prefix in ["", "linear struct Token { n: Int }\n"] {
        fs::write(
            dir.join("suite.shiki"),
            format!("{prefix}@test fn sample() effects {{ Console }} {{ println(\"ran\") }}"),
        )
        .unwrap();
        let out = command(dir)
            .unwrap()
            .arg("--no-capture")
            .env("SHIKI_TEST_CORE_FAULT", "unsupported-test-emission")
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr);
        if prefix.is_empty() {
            assert!(out.status.success(), "{stderr}");
            assert_eq!(out.stdout, b"ran\n");
        } else {
            assert!(
                !out.status.success() && stderr.contains("SHK-B001"),
                "{stderr}"
            );
            assert!(out.stdout.is_empty());
        }
    }
}

#[test]
fn nested_setup_and_cleanup_order() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let Some(mut cmd) = cli(dir) else { return };
    fs::write(
        dir.join("suite.shiki"),
        r#"@before_each fn outer() effects { Console } { println("outer") }
@after_each fn done() effects { Console } { println("done") }
@describe("inner") {
  @before_each fn setup() effects { Console } { println("setup") }
  @after_each fn cleanup() effects { Console } { println("cleanup") }
  @test fn body() effects { Console } { println("body") }
}
@describe("broken") {
  @before_each fn fails() effects { Console } { println("fails"); assert false }
  @after_each fn never() effects { Console } { println("never") }
  @test fn skipped_body() effects { Console } { println("unexpected") }
}
"#,
    )
    .unwrap();
    let report = summary(&cmd.output().unwrap());
    assert_eq!(
        report["tests"][0]["stdout"],
        "outer\nsetup\nbody\ncleanup\ndone\n"
    );
    assert_eq!(report["tests"][1]["stdout"], "outer\nfails\ndone\n");
    assert_eq!(report["failed"], 1);
}

#[test]
fn large_streams_are_drained_and_bounded() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let Some(mut cmd) = cli(dir) else { return };
    let chunk = "x".repeat(1024);
    fs::write(
        dir.join("suite.shiki"),
        format!(
            r#"@test(cases = [80, 1200]) fn writes(count: Int) effects {{ Console }} {{
  for i in 0..<count {{
    println("{chunk}")
    eprintln("{chunk}")
  }}
}}
"#
        ),
    )
    .unwrap();
    let report = summary(&cmd.output().unwrap());
    assert_eq!(report["passed"], 2);
    for key in ["stdout", "stderr"] {
        assert_eq!(report["tests"][0][key].as_str().unwrap().len(), 80 * 1025);
        let text = report["tests"][1][key].as_str().unwrap();
        assert!(text.len() <= 1024 * 1024 + 64 && text.contains("[output truncated at 1 MiB]"));
    }
}
