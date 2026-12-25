//! Real framed clients. Run the ignored benchmark with SHIKI_TEST_STAGE2
//! pointing to a standalone compiler, --ignored --nocapture --test-threads=1.
#![cfg(not(target_family = "wasm"))]

use serde_json::{Value, json};
use std::{
    env, fs,
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};
use url::Url;

const CLI: &str = env!("CARGO_BIN_EXE_shiki");
const WAIT: Duration = Duration::from_secs(15);

fn stage2() -> Option<PathBuf> {
    env::var_os("SHIKI_TEST_STAGE2")
        .or_else(|| env::var_os("SHIKI_STAGE2_BIN"))
        .map(PathBuf::from)
        .or_else(|| cfg!(shiki_embedded_stage2).then(|| PathBuf::from(CLI)))
        .map(|p| p.canonicalize().unwrap())
}

fn frame(msg: &Value) -> Vec<u8> {
    let body = msg.to_string();
    format!("Content-Length: {}\r\n\r\n{body}", body.len()).into_bytes()
}

fn read(input: &mut impl BufRead) -> Option<Value> {
    let mut line = String::new();
    if input.read_line(&mut line).unwrap() == 0 {
        return None;
    }
    let size = line
        .strip_prefix("Content-Length: ")
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    input.read_line(&mut line).unwrap();
    let mut body = vec![0; size];
    input.read_exact(&mut body).unwrap();
    Some(serde_json::from_slice(&body).unwrap())
}

struct Client {
    child: Child,
    rx: mpsc::Receiver<Value>,
    dir: tempfile::TempDir,
    uri: String,
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Client {
    fn new(binary: Option<&Path>, debounce: u64, grace: u64) -> Self {
        Self::configured(binary, Some((debounce, grace)))
    }
    fn defaults(binary: &Path) -> Self {
        Self::configured(Some(binary), None)
    }
    fn configured(binary: Option<&Path>, settings: Option<(u64, u64)>) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mock = root.join(format!("mock{}", env::consts::EXE_SUFFIX));
        if binary.is_none() {
            assert!(
                Command::new("rustc")
                    .args(["--edition=2024", "tests/fixtures/lsp_worker.rs", "-o"])
                    .arg(&mock)
                    .status()
                    .unwrap()
                    .success()
            );
        }
        let mut cmd = Command::new(CLI);
        cmd.args(["lsp", "--stdio"])
            .current_dir(root)
            .env_remove("SHIKI_FRONTEND")
            .env("SHIKI_STAGE2_BIN", binary.unwrap_or(&mock))
            .env_remove("SHIKI_LSP_DEBOUNCE_MS")
            .env_remove("SHIKI_LSP_CANCEL_MS")
            .env_remove("SHIKI_LSP_TIMEOUT_MS");
        if let Some((debounce, grace)) = settings {
            cmd.env("SHIKI_LSP_DEBOUNCE_MS", debounce.to_string())
                .env("SHIKI_LSP_CANCEL_MS", grace.to_string());
            if binary.is_none() {
                cmd.env("SHIKI_LSP_TIMEOUT_MS", "1200");
            }
        }
        let mut child = cmd
            .env("SHIKI_CACHE_DIR", root.join("cache"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let (tx, rx) = mpsc::channel();
        let mut input = BufReader::new(child.stdout.take().unwrap());
        thread::spawn(move || {
            while let Some(msg) = read(&mut input) {
                if tx.send(msg).is_err() {
                    break;
                }
            }
        });
        let uri = Url::from_file_path(root.join("src/main.shiki"))
            .unwrap()
            .to_string();
        let mut client = Self {
            child,
            rx,
            dir,
            uri,
        };
        client.send(json!({"id":0,"method":"initialize","params":{}}));
        assert_eq!(client.next()["id"], 0);
        client
    }

    fn send(&mut self, mut msg: Value) {
        msg["jsonrpc"] = json!("2.0");
        self.child
            .stdin
            .as_mut()
            .unwrap()
            .write_all(&frame(&msg))
            .unwrap();
    }
    fn next(&self) -> Value {
        self.rx.recv_timeout(WAIT).expect("LSP reply")
    }
    fn open(&mut self, text: &str) {
        self.send(json!({"method":"textDocument/didOpen","params":{"textDocument":{"uri":self.uri,"text":text,"version":1}}}));
    }
    fn change(&mut self, version: i64, text: &str) {
        self.send(json!({"method":"textDocument/didChange","params":{"textDocument":{"uri":self.uri,"version":version},"contentChanges":[{"text":text}]}}));
    }
    fn save(&mut self) {
        self.send(
            json!({"method":"textDocument/didSave","params":{"textDocument":{"uri":self.uri}}}),
        );
    }
    fn request(&mut self, id: i64, method: &str, line: u32, character: u32) {
        self.send(json!({"id":id,"method":format!("textDocument/{method}"),"params":{"textDocument":{"uri":self.uri},"position":{"line":line,"character":character}}}));
    }
    fn report(&self, version: i64) -> Value {
        let msg = self.next();
        assert_eq!(msg["method"], "textDocument/publishDiagnostics", "{msg}");
        assert_eq!(msg["params"]["version"], version, "{msg}");
        msg["params"].clone()
    }
    fn log(&self, needle: &str) {
        let msg = self.next();
        assert_eq!(msg["method"], "window/logMessage", "{msg}");
        assert!(
            msg["params"]["message"].as_str().unwrap().contains(needle),
            "{msg}"
        );
    }
    fn requests(&self, count: usize) -> Vec<Vec<i64>> {
        let start = Instant::now();
        loop {
            let data = fs::read_to_string(self.dir.path().join("requests")).unwrap_or_default();
            if data.lines().count() >= count && data.ends_with('\n') {
                assert_eq!(data.lines().count(), count, "{data}");
                return data
                    .lines()
                    .map(|l| l.split_whitespace().map(|n| n.parse().unwrap()).collect())
                    .collect();
            }
            assert!(start.elapsed() < WAIT, "missing dispatch {count}: {data}");
            thread::sleep(Duration::from_millis(5));
        }
    }
    fn finish(mut self) {
        self.send(json!({"method":"shutdown","id":99,"params":null}));
        let msg = self.next();
        assert_eq!(msg["id"], 99, "{msg}");
        self.send(json!({"method":"exit"}));
        self.child.stdin.take();
        let start = Instant::now();
        while self.child.try_wait().unwrap().is_none() {
            assert!(start.elapsed() < WAIT);
            thread::sleep(Duration::from_millis(5));
        }
        assert!(self.child.wait().unwrap().success());
    }
}

#[test]
fn burst_and_obsolete_reply_share_a_worker_without_stale_publications() {
    let mut c = Client::new(None, 75, 800);
    c.open("// late");
    c.requests(1);
    for (id, method) in [(1, "hover"), (2, "completion"), (3, "definition")] {
        c.request(id, method, 0, 0);
    }
    c.send(json!({"method":"$/cancelRequest","params":{"id":2}}));
    for i in 2..=30 {
        c.change(i, "fn main() {}");
    }
    for (id, code) in [(2, -32800), (1, -32801), (3, -32801)] {
        let msg = c.next();
        assert_eq!(msg["id"], id, "{msg}");
        assert_eq!(msg["error"]["code"], code);
    }
    c.report(30);
    let requests = c.requests(2);
    assert_eq!(requests[0][0], requests[1][0]);
    assert_eq!(&requests[1][1..], &[2, 30, 30]);
    // Another burst while the child is idle must coalesce too.
    for i in 31..=50 {
        c.change(i, "fn main() {}");
    }
    c.report(50);
    assert_eq!(&c.requests(3)[2][1..], &[3, 50, 50]);
    c.finish();
}

#[test]
fn cancelled_hovers_do_not_interrupt_shared_diagnostics() {
    let mut c = Client::new(None, 0, 30);
    c.open("// late");
    for id in 1..=4 {
        if id > 1 {
            c.change(id, "// late");
        }
        c.requests(id as usize);
        c.request(id, "hover", 0, 0);
        c.send(json!({"method":"$/cancelRequest","params":{"id":id}}));
        let msg = c.next();
        assert_eq!(msg["id"], id);
        assert_eq!(msg["error"]["code"], -32800);
        c.report(id);
    }
    let calls = c.requests(4);
    assert!(calls.iter().all(|call| call[0] == calls[0][0]));
    c.finish();
}

#[test]
fn watchdog_kills_hung_and_superseded_work_then_restarts() {
    let mut c = Client::new(None, 0, 30);
    c.open("// hang");
    for version in 2..=5 {
        c.requests(version - 1);
        c.change(
            version as i64,
            if version < 5 {
                "// hang"
            } else {
                "fn main() {}"
            },
        );
    }
    c.report(5);
    assert!(
        c.requests(5)
            .windows(2)
            .all(|pair| pair[0][0] != pair[1][0])
    );
    c.change(6, "// hang");
    c.log("response timeout");
    c.change(7, "fn main() {}");
    c.report(7);
    let calls = c.requests(7);
    assert_ne!(calls[5][0], calls[6][0]);
    c.change(8, "// hang");
    c.requests(8);
    let start = Instant::now();
    c.finish();
    assert!(start.elapsed() < Duration::from_secs(4));
}

#[test]
fn diagnostics_retry_after_a_crash_without_another_edit() {
    let mut c = Client::new(None, 0, 30);
    c.open("// fail-once");
    c.log("retrying diagnostics");
    c.report(1);
    let calls = c.requests(2);
    assert_ne!(calls[0][0], calls[1][0]);
    c.finish();
}

#[test]
fn spanless_and_unmapped_errors_attach_to_entry() {
    let mut c = Client::new(None, 0, 30);
    c.open("// spanless");
    let report = c.report(1);
    assert_eq!(report["uri"], c.uri);
    let errors = report["diagnostics"].as_array().unwrap();
    assert_eq!(errors.len(), 2);
    for error in errors {
        let zero = json!({"line":0,"character":0});
        assert_eq!(error["range"], json!({"start":zero,"end":zero}));
    }
    c.finish();
}

#[test]
fn blocked_pipe_writes_are_also_bounded() {
    let mut c = Client::new(None, 0, 30);
    let flag = c.dir.path().join("ignore-stdin");
    fs::write(&flag, "").unwrap();
    c.open(&format!("// {}", "x".repeat(1 << 20)));
    c.log("response timeout");
    fs::remove_file(flag).unwrap();
    c.change(2, "fn main() {}");
    c.report(2);
    c.finish();
}

fn locked_project(root: &Path) -> PathBuf {
    fs::create_dir(root.join("src")).unwrap();
    fs::write(
        root.join("shiki.toml"),
        "[package]\nname = 'app'\nversion = '0.1.0'\nedition = '2026'\n",
    )
    .unwrap();
    fs::write(root.join("src/main.shiki"), "fn main() {}\n").unwrap();
    lock_project(root)
}

fn lock_project(root: &Path) -> PathBuf {
    assert!(
        Command::new(CLI)
            .current_dir(root)
            .arg("lock")
            .status()
            .unwrap()
            .success()
    );
    root.join("shiki.lock")
}

#[test]
fn crashes_open_the_circuit_until_save() {
    let mut c = Client::new(None, 0, 50);
    let lock = locked_project(c.dir.path());
    let stamp = fs::metadata(&lock).unwrap().modified().unwrap();
    let before = fs::read(&lock).unwrap();
    c.open("// crash");
    c.log("exited");
    c.change(2, "// crash");
    c.log("exited");
    c.change(3, "// crash");
    c.log("circuit open");
    c.change(4, "fn main() {}");
    c.request(1, "hover", 0, 0);
    assert_eq!(c.next()["error"]["code"], -32803);
    c.requests(3);
    c.save();
    c.report(4);
    c.requests(4);
    assert_eq!(fs::read(&lock).unwrap(), before);
    assert_eq!(fs::metadata(&lock).unwrap().modified().unwrap(), stamp);
    assert!(!c.dir.path().join("cache").exists());
    c.finish();
}

#[test]
fn mismatched_worker_metadata_is_never_published() {
    let mut c = Client::new(None, 0, 50);
    c.open("// wrong-id");
    c.log("requestId mismatch");
    c.change(2, "// wrong-version");
    c.log("version mismatch");
    c.change(3, "// wrong-graph");
    c.log("version mismatch");
    c.finish();
}

const SOURCE: &str = "import std.math\npub fn value() -> F64 { math.pi() + 1.0 }\n";

#[test]
fn real_worker_reuses_stdlib_and_matches_cold_results() {
    let Some(binary) = stage2() else { return };
    let mut child = Command::new(&binary)
        .args(["analysis", "--worker"])
        .env_remove("SHIKI_STAGE2_BIN")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut out = BufReader::new(child.stdout.take().unwrap());
    let mut results = vec![];
    for i in 1..=3 {
        let version = if i == 3 { 2 } else { i };
        let req = json!({"schemaVersion":1,"requestId":i,"documentVersion":version,"graphGeneration":version,"modules":[
            {"key":"@","path":if i==3 {"cold"} else {"main"},"source":SOURCE.replace("1.0",&format!("{version}.0"))},
            {"key":"std.math","path":"math","source":shiki_interpreter::standard_module("std.math").unwrap()}]});
        child
            .stdin
            .as_mut()
            .unwrap()
            .write_all(&frame(&req))
            .unwrap();
        let reply = read(&mut out).unwrap();
        assert_eq!(reply["requestId"], i);
        assert_eq!(reply["reusedModules"], if i == 2 { 1 } else { 0 });
        let mut result = reply["result"].clone();
        assert_eq!(result["diagnostics"], json!([]));
        result["files"][0]["path"] = json!("main");
        results.push(result);
    }
    let collision = json!({"schemaVersion":1,"requestId":4,"documentVersion":3,"graphGeneration":3,"modules":[
        {"key":"@","path":"main","source":"import helper\nfn main() {}"},
        {"key":"helper","path":"a","source":"pub fn f() -> Int { 1 }"},
        {"key":"helper\0helper#1","path":"b","source":"pub fn g() -> Bool { false }"}]});
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(&frame(&collision))
        .unwrap();
    let rejected = read(&mut out).unwrap();
    assert_eq!(rejected["result"]["files"], json!([]));
    assert!(
        rejected["result"]["diagnostics"][0]["message"]
            .as_str()
            .unwrap()
            .contains("ambiguous module key"),
        "{rejected}"
    );
    drop(child.stdin.take());
    assert!(child.wait().unwrap().success());
    assert_eq!(results[1], results[2]);
}

#[test]
fn real_worker_uses_overlays_utf16_and_read_only_resolution() {
    let Some(binary) = stage2() else { return };
    let mut c = Client::new(Some(&binary), 10, 500);
    let root = c.dir.path().to_owned();
    let lock = locked_project(&root);
    let before = fs::read(&lock).unwrap();
    let stamp = fs::metadata(&lock).unwrap().modified().unwrap();
    let lib = Url::from_file_path(root.join("src/helper.shiki"))
        .unwrap()
        .to_string();
    c.send(json!({"method":"textDocument/didOpen","params":{"textDocument":{"uri":lib,"text":"pub fn value() -> Int { 42 }\n","version":1}}}));
    c.report(1);
    let prefix = "fn main() { let _ = \"🍎\"; let y = helper.";
    c.open(&format!(
        "import helper\n{prefix}value(); assert y == 42 }}"
    ));
    for _ in 0..2 {
        assert_eq!(c.report(1)["diagnostics"], json!([]));
    }
    c.request(1, "definition", 1, prefix.encode_utf16().count() as u32);
    let reply = c.next();
    assert_eq!(reply["result"]["uri"], lib, "{reply}");
    assert_eq!(reply["result"]["range"]["start"]["character"], 7);
    c.request(2, "completion", 1, prefix.encode_utf16().count() as u32);
    assert_eq!(c.next()["result"], json!([{"label":"value","kind":3}]));
    c.request(3, "hover", 1, prefix.encode_utf16().count() as u32 + 16);
    let reply = c.next();
    assert_eq!(reply["result"]["contents"]["value"], "y: Int", "{reply}");
    c.send(json!({"method":"textDocument/didChange","params":{"textDocument":{"uri":lib,"version":2},"contentChanges":[{"text":"pub fn value() -> Bool { true }\n"}]}}));
    let mut found = false;
    for _ in 0..2 {
        let msg = c.next();
        if msg["params"]["uri"] == c.uri {
            assert_eq!(msg["params"]["version"], 1);
            found = !msg["params"]["diagnostics"].as_array().unwrap().is_empty();
        }
    }
    assert!(found);
    c.save();
    for _ in 0..2 {
        assert_eq!(c.next()["method"], "textDocument/publishDiagnostics");
    }
    assert_eq!(fs::read(&lock).unwrap(), before);
    assert_eq!(fs::metadata(&lock).unwrap().modified().unwrap(), stamp);
    assert!(!root.join("cache").exists());
    c.finish();
}

#[test]
fn real_worker_preserves_lints_and_declaration_hover() {
    let Some(binary) = stage2() else { return };
    let mut c = Client::defaults(&binary);
    locked_project(c.dir.path());
    let text = "/// Twice the input.\nfn twice(n: Int) -> Int\n  requires n >= 0\n{ n * 2 }\nfn main() { let z = twice(1) }\n";
    c.open(text);
    let report = c.report(1);
    let warning = &report["diagnostics"][0];
    assert_eq!(warning["code"], "SHK-W003", "{report}");
    assert_eq!(warning["severity"], 2);
    c.request(1, "hover", 4, 21);
    let msg = c.next();
    let hover = msg["result"]["contents"]["value"].as_str().unwrap();
    for part in [
        "twice: fn(Int) -> Int",
        "Twice the input.",
        "requires n >= 0",
    ] {
        assert!(hover.contains(part), "{msg}");
    }
    let manifest = c.dir.path().join("shiki.toml");
    let initial = fs::read_to_string(&manifest).unwrap();
    for rule in ["deny", "allow"] {
        fs::write(
            &manifest,
            format!("{initial}\n[lint]\nSHK-W003 = \"{rule}\"\n"),
        )
        .unwrap();
        // A manifest change invalidates the lock. Only the fixture may update it.
        lock_project(c.dir.path());
        c.save();
        let report = c.report(1);
        if rule == "deny" {
            assert_eq!(report["diagnostics"][0]["code"], "SHK-W003", "{report}");
            assert_eq!(report["diagnostics"][0]["severity"], 1, "{report}");
        } else {
            assert_eq!(report["diagnostics"], json!([]));
        }
    }
    c.finish();
}

#[test]
fn real_worker_internal_queries_do_not_inherit_blocked_lsp_stdin() {
    let Some(binary) = stage2() else { return };
    let mut c = Client::defaults(&binary);
    // Stage 0 cannot parse array spread. Keep the client's pipe open
    // throughout prepare-host and format-host, including on Windows.
    c.open("pub fn spread(xs:Array[Int])->Array[Int]{[1,..xs]}\n");
    assert_eq!(c.report(1)["diagnostics"], json!([]));
    c.request(1, "formatting", 0, 0);
    let msg = c.next();
    assert!(
        msg["result"][0]["newText"]
            .as_str()
            .is_some_and(|s| s.contains("..xs")),
        "{msg}"
    );
    c.finish();
}

#[test]
fn real_worker_flushes_diagnostics_before_pipelined_shutdown() {
    let Some(binary) = stage2() else { return };
    for (uri, source, expected) in [
        (
            "file:///std-test.shiki",
            "import std.math\nfn main() { assert math.pi() > 3.0 }",
            None,
        ),
        (
            "untitled:invalid.shiki",
            "fn main() { let x: Int = true }",
            Some("SHK-T001"),
        ),
    ] {
        let mut c = Client::defaults(&binary);
        c.uri = uri.to_owned();
        c.open(source);
        c.send(json!({"method":"shutdown","id":99,"params":null}));
        c.send(json!({"method":"exit"}));
        c.child.stdin.take();
        let report = c.report(1);
        assert_eq!(report["uri"], uri);
        match expected {
            Some(code) => assert_eq!(report["diagnostics"][0]["code"], code, "{report}"),
            None => assert_eq!(report["diagnostics"], json!([]), "{report}"),
        }
        assert_eq!(c.next()["id"], 99);
        assert!(c.child.wait().unwrap().success());
    }
}

/// Wall time from writing the first notification to receiving the last
/// matching publishDiagnostics, including worker spawn and edit debounce.
/// Run in release mode, one test thread, on an otherwise idle machine.
#[test]
#[ignore = "latency measurement, requires Stage 2"]
fn lsp_latency() {
    const N: usize = 20;
    let binary = stage2().expect("set SHIKI_TEST_STAGE2 to the standalone Stage 2 binary");
    let mut cold = vec![];
    let mut warm = vec![];
    let mut burst = vec![];
    let mut multi = vec![];
    for _ in 0..N {
        let mut c = Client::defaults(&binary);
        let start = Instant::now();
        c.open(SOURCE);
        assert_eq!(c.report(1)["diagnostics"], json!([]));
        cold.push(start.elapsed());
        let start = Instant::now();
        c.save();
        assert_eq!(c.report(1)["diagnostics"], json!([]));
        warm.push(start.elapsed());
        let start = Instant::now();
        for version in 2..=25 {
            c.change(version, &SOURCE.replace("1.0", &format!("{version}.0")));
        }
        assert_eq!(c.report(25)["diagnostics"], json!([]));
        burst.push(start.elapsed());
        let main = c.uri.clone();
        for index in 1..=3 {
            c.uri = main.replace("main.shiki", &format!("other{index}.shiki"));
            c.open(SOURCE);
            for _ in 0..=index {
                assert_eq!(c.next()["params"]["diagnostics"], json!([]));
            }
        }
        c.uri = main;
        let start = Instant::now();
        c.change(26, SOURCE);
        let mut uris = std::collections::BTreeSet::new();
        for _ in 0..4 {
            let msg = c.next();
            let params = &msg["params"];
            assert_eq!(params["diagnostics"], json!([]), "{msg}");
            assert_eq!(
                params["version"],
                if params["uri"] == c.uri { 26 } else { 1 }
            );
            uris.insert(params["uri"].as_str().unwrap().to_string());
        }
        multi.push(start.elapsed());
        assert_eq!(uris.len(), 4);
        c.finish();
    }
    for (name, mut samples) in [
        ("cold", cold),
        ("warm", warm),
        ("burst24", burst),
        ("documents4", multi),
    ] {
        samples.sort_unstable();
        let ms = |percent: usize| samples[(N * percent).div_ceil(100) - 1].as_secs_f64() * 1000.0;
        println!(
            "{name} n={N} p50={:.2}ms p95={:.2}ms",
            ms(50usize),
            ms(95usize)
        );
    }
}
