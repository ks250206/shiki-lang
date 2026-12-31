//! ADR 0300. Drive both executables against the same files and unsaved edits.
#![cfg(not(target_family = "wasm"))]
use serde_json::{Value, json};
#[path = "selfhost/stage1.rs"]
mod stage1;
use std::{
    fs,
    io::{BufReader, Write},
    path::Path,
    process::{Command, Stdio},
};
use url::Url;

const RUST: &str = env!("CARGO_BIN_EXE_shiki");
const MAIN: &str = "import helper\nfn main() { assert helper.x() == 1 }\n@test fn good() { assert helper.x() == 1 }\n@test fn bad() { assert false }\n@bench fn first() { assert helper.x() == 1 }\n";
const LIB: &str =
    "module helper\npub fn x() -> Int { 1 }\n@test fn other() {}\n@bench fn second() {}\n";

// Keep the Rust reference independent even when the outer gate supplies
// a standalone Stage 2 or tests a distribution with an embedded compiler.
fn differential_command(exe: &Path) -> Command {
    let mut cmd = Command::new(exe);
    if exe == Path::new(RUST) {
        cmd.env("SHIKI_FRONTEND", "stage0")
            .env_remove("SHIKI_STAGE2_BIN")
            .env_remove("SHIKI_TEST_EMITTER");
    }
    cmd
}

fn report(exe: &Path, dir: &Path, action: &str, filter: Option<&str>) -> Vec<Value> {
    let mut cmd = differential_command(exe);
    cmd.current_dir(dir)
        .args([action, "main.shiki", "--format", "json"]);
    if let Some(pattern) = filter {
        cmd.args(["--filter", pattern]);
    }
    let out = cmd.output().unwrap();
    assert_eq!(
        out.status.code(),
        Some(i32::from(action == "test" && filter.is_none())),
        "{cmd:?} {out:?}"
    );
    let bytes = if action == "test" {
        [out.stderr, out.stdout].concat()
    } else {
        out.stdout
    };
    let mut results: Vec<Value> = serde_json::Deserializer::from_slice(&bytes)
        .into_iter()
        .collect::<Result<_, _>>()
        .unwrap();
    let summary = results.last_mut().unwrap();
    if action == "test" {
        let rows = summary["tests"].as_array_mut().unwrap();
        assert_eq!(rows.len(), 3);
        for row in rows {
            if row["status"] != "skipped" {
                assert!(
                    row.as_object_mut()
                        .unwrap()
                        .remove("durationMs")
                        .unwrap()
                        .is_number()
                );
            }
        }
        assert_eq!(summary["passed"], if filter.is_some() { 1 } else { 2 });
    } else {
        let target = if exe == Path::new(RUST) {
            "interpreter"
        } else {
            "native"
        };
        assert_eq!(
            summary.as_object_mut().unwrap().remove("target").unwrap(),
            target
        );
        let rows = summary["benchmarks"].as_array_mut().unwrap();
        assert_eq!(rows.len(), if filter.is_some() { 1 } else { 2 });
        for row in rows {
            assert_eq!(
                row.as_object_mut().unwrap().remove("target").unwrap(),
                target
            );
            assert!(
                row.as_object_mut()
                    .unwrap()
                    .remove("iterations")
                    .unwrap()
                    .as_u64()
                    .unwrap()
                    > 0
            );
            assert_eq!(row["samples"], 10);
            assert_eq!(row["warmup"], 3);
            for key in ["minNs", "meanNs", "medianNs", "p95Ns", "maxNs", "opsPerSec"] {
                assert!(
                    row.as_object_mut()
                        .unwrap()
                        .remove(key)
                        .unwrap()
                        .as_f64()
                        .unwrap()
                        > 0.0
                );
            }
        }
    }
    results
}

fn session(exe: &Path, dir: &Path) -> Vec<Value> {
    let file = |name: &str| Url::from_file_path(dir.join(name)).unwrap().to_string();
    let a = file("main.shiki");
    let b = file("helper.shiki");
    let open = |uri: &str, source: &str| json!({"method":"textDocument/didOpen","params":{"textDocument":{"uri":uri,"version":1,"text":source,"languageId":"shiki"}}});
    let change = |uri: &str, v: i32, changes: Value| json!({"method":"textDocument/didChange","params":{"textDocument":{"uri":uri,"version":v},"contentChanges":changes}});
    let query = |id: i32, method: &str, line: i32, character: i32| json!({"id":id,"method":format!("textDocument/{method}"),"params":{"textDocument":{"uri":a},"position":{"line":line,"character":character}}});
    let origin = json!({"line":0,"character":0});
    let insert = |s: &str| json!([{"range":{"start":origin,"end":origin},"text":s}]);
    let messages = [
        json!({"id":1,"method":"initialize","params":{"capabilities":{}}}),
        json!({"method":"initialized","params":{}}),
        open(&a, MAIN),
        query(2, "definition", 1, 26),
        query(3, "hover", 1, 26),
        query(11, "definition", 1, 27),
        query(12, "hover", 1, 20),
        open(&b, LIB),
        change(&b, 2, insert("// 日本語😀\n")),
        query(4, "definition", 1, 26),
        change(
            &a,
            2,
            json!([{"text":MAIN.replace("== 1 }\n@test fn good","== true }\n@test fn good")}]),
        ),
        change(
            &a,
            3,
            json!([{"text":MAIN},{"range":{"start":origin,"end":origin},"text":"// 日本語😀\n"}]),
        ),
        query(5, "definition", 2, 26),
        change(
            &b,
            3,
            json!([{"text":format!("{LIB}pub fn y() -> Int {{ 1 }}\n")}]),
        ),
        change(
            &a,
            4,
            json!([{"text":MAIN.replace("helper.x()", "helper.y()")}]),
        ),
        query(6, "definition", 1, 26),
        query(7, "hover", 1, 26),
        change(&a, 5, json!([{"text":"fn main() { println(1) }"}])),
        change(&a, 6, json!([{"text":"fn main() { let a = }"}])),
        change(
            &a,
            7,
            json!([{"text":"fn main() { let x = \"日本😀\"; assert x == \"\" }"}]),
        ),
        query(9, "definition", 0, 35),
        change(
            &a,
            8,
            json!([{"range":{"start":{"line":0,"character":21},"end":{"line":0,"character":25}},"text":"日"}]),
        ),
        query(10, "definition", 0, 32),
        change(
            &a,
            9,
            json!([{"text":"struct P { x: Int }\nfn main() { let v = P { x: 1 }; assert v.x == 1 }"}]),
        ),
        query(13, "definition", 1, 40),
        query(14, "hover", 1, 41),
        change(&a, 10, json!([{"text":MAIN}])),
        json!({"method":"textDocument/didSave","params":{"textDocument":{"uri":a}}}),
        json!({"id":8,"method":"shutdown","params":{}}),
        json!({"method":"exit","params":{}}),
    ];
    let mut child = differential_command(exe)
        .current_dir(dir)
        .arg("lsp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut reader = BufReader::new(child.stdout.take().unwrap());
    let mut replies = vec![];
    for mut msg in messages {
        msg["jsonrpc"] = json!("2.0");
        let body = msg.to_string();
        write!(input, "Content-Length: {}\r\n\r\n{body}", body.len()).unwrap();
        if let Some(id) = msg["id"].as_i64() {
            loop {
                let reply =
                    serde_json::to_value(lsp_server::Message::read(&mut reader).unwrap().unwrap())
                        .unwrap();
                let done = reply["id"] == id;
                if id != 1 {
                    replies.push(reply);
                }
                if done {
                    break;
                }
            }
        }
    }
    drop(input);
    assert!(child.wait().unwrap().success());
    assert!(
        replies
            .iter()
            .any(|r| r["params"]["diagnostics"][0]["code"] == "SHK-T001")
    );
    for id in [9, 10] {
        let result = &replies.iter().find(|r| r["id"] == id).unwrap()["result"];
        assert_eq!(result["uri"], a);
        assert_eq!(result["range"]["start"]["character"], 16);
    }
    for (id, line) in [(2, 1), (11, 1), (4, 2), (5, 2), (6, 4)] {
        let result = &replies.iter().find(|r| r["id"] == id).unwrap()["result"];
        assert_eq!(result["uri"], b);
        assert_eq!(result["range"]["start"]["line"], line);
    }
    replies
}

#[test]
fn tooling() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().canonicalize().unwrap();
    let stage = dir.join("stage1.exe");
    stage1::build(&stage);
    lifecycle(&stage);
    let dir = dir.join("日本語テスト # % 😀");
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("main.shiki"), MAIN).unwrap();
    fs::write(dir.join("helper.shiki"), LIB).unwrap();
    let rust = Path::new(RUST);
    for action in ["test", "bench"] {
        for pattern in [None, Some("helper.")] {
            assert_eq!(
                report(&stage, &dir, action, pattern),
                report(rust, &dir, action, pattern)
            );
        }
    }
    runners(&stage, &dir);
    assert_eq!(session(&stage, &dir), session(rust, &dir));
}

fn lifecycle(stage: &Path) {
    let run = |messages: &[&str], code| {
        let mut child = Command::new(stage)
            .arg("lsp")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut input = child.stdin.take().unwrap();
        for body in messages {
            write!(input, "Content-Length: {}\r\n\r\n{body}", body.len()).unwrap();
        }
        drop(input);
        let out = child.wait_with_output().unwrap();
        assert_eq!(out.status.code(), Some(code), "{out:?}");
        String::from_utf8(out.stdout)
            .unwrap()
            .split("Content-Length: ")
            .skip(1)
            .map(|s| {
                let (len, body) = s.split_once("\r\n\r\n").unwrap();
                assert_eq!(len.parse::<usize>().unwrap(), body.len());
                serde_json::from_str::<Value>(body).unwrap()
            })
            .collect::<Vec<_>>()
    };
    let exit = r#"{"jsonrpc":"2.0","method":"exit"}"#;
    assert!(run(&[exit], 1).is_empty());
    let replies = run(
        &[
            "{",
            r#"{"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":"file:///ignored.shiki","text":"!"}}}"#,
            r#"{"jsonrpc":"2.0","id":1,"method":"shutdown"}"#,
            r#"{"jsonrpc":"2.0","id":2,"method":"initialize"}"#,
            r#"{"jsonrpc":"2.0","method":"$/cancelRequest"}"#,
            r#"{"jsonrpc":"2.0","id":"unknown","method":"unsupported"}"#,
            r#"{"jsonrpc":"2.0","id":4,"method":"shutdown"}"#,
            r#"{"jsonrpc":"2.0","id":5,"method":"unsupported"}"#,
            exit,
        ],
        0,
    );
    assert_eq!(replies.len(), 6, "{replies:?}");
    assert_eq!(replies[0]["id"], Value::Null);
    assert_eq!(replies[0]["error"]["code"], -32700);
    assert_eq!(replies[1]["error"]["code"], -32002);
    assert!(replies[2]["result"]["capabilities"].is_object());
    assert_eq!(replies[3]["id"], "unknown");
    assert_eq!(replies[3]["error"]["code"], -32601);
    assert_eq!(replies[4].get("result"), Some(&Value::Null));
    assert_eq!(replies[5]["error"]["code"], -32600);
}

fn runners(stage: &Path, dir: &Path) {
    let run = |args: &[&str], code| {
        let out = Command::new(stage)
            .current_dir(dir)
            .args(args)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(code), "{args:?} {out:?}");
        out
    };
    for (src, code) in [
        ("@bench struct S {}", "SHK-P001"),
        ("@bench @test fn bad() {}", "SHK-P001"),
        ("@bench fn bad[T]() {}", "SHK-T002"),
    ] {
        fs::write(dir.join("invalid.shiki"), src).unwrap();
        let out = run(&["check", "invalid.shiki"], 1);
        assert!(
            String::from_utf8_lossy(&out.stderr).contains(code),
            "{out:?}"
        );
    }
    let out = run(&["test", "main.shiki", "--format=text"], 1);
    let text = String::from_utf8(out.stderr).unwrap();
    assert!(
        text.contains("test 'bad' failed\n")
            && text.contains("error[SHK-R003]")
            && text.ends_with("2 test(s) passed, 1 failed: bad\n"),
        "{text}"
    );
    for format in ["--format=json", "--format=text"] {
        let out = run(&["test", "main.shiki", "--filter", "absent", format], 1);
        if format == "--format=json" {
            assert_eq!(
                serde_json::from_slice::<Value>(&out.stderr).unwrap()["code"],
                "SHK-I001"
            );
        }
        assert!(String::from_utf8_lossy(&out.stderr).contains("no test name contains 'absent'"));
    }
    fs::write(
        dir.join("speed.shiki"),
        "import std.bench\n@bench fn speed() { assert bench.black_box(7) == 7 }",
    )
    .unwrap();
    fs::write(dir.join("base.json"), r#"{"schemaVersion":1,"target":"native","benchmarks":[{"name":"speed","medianNs":0.00001}]}"#).unwrap();
    let out = run(
        &[
            "bench",
            "speed.shiki",
            "--target",
            "native",
            "--iterations",
            "7",
            "--warmup",
            "0",
            "--format=json",
            "--baseline",
            "base.json",
        ],
        0,
    );
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    let row = &doc["benchmarks"][0];
    assert_eq!(row["iterations"], 7);
    assert_eq!(row["warmup"], 0);
    assert_eq!(row["regression"], true);
    let compare = [
        "bench",
        "speed.shiki",
        "--iterations",
        "1",
        "--format=json",
        "--baseline",
        "base.json",
    ];
    fs::write(
        dir.join("base.json"),
        r#"{"schemaVersion":1,"benchmarks":[{"name":"speed","medianNs":1}]}"#,
    )
    .unwrap();
    let out = run(&compare, 1);
    assert!(String::from_utf8_lossy(&out.stderr).contains("missing baseline target"));
    fs::write(dir.join("base.json"), r#"{"schemaVersion":1,"benchmarks":[{"target":"native","name":"speed","medianNs":1e-320}]}"#).unwrap();
    let out = run(&compare, 0);
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    let row = &doc["benchmarks"][0];
    assert_eq!(row.get("deltaPercent"), Some(&Value::Null));
    assert_eq!(row["regression"], true);
    let out = Command::new(stage)
        .current_dir(dir)
        .env("SHIKI_BENCH_DRIVER", RUST)
        .args([
            "bench",
            "speed.shiki",
            "--target",
            "interpreter,jit",
            "--format=json",
        ])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(doc["benchmarks"].as_array().unwrap().len(), 2);
    fs::write(dir.join("trap.shiki"), "@bench fn trap() { assert false }").unwrap();
    assert_eq!(
        run(&["test", "trap.shiki"], 0).stderr,
        b"no tests found; mark a function with @test\n"
    );
    let out = run(&["bench", "trap.shiki", "--format=json"], 1);
    assert_eq!(
        serde_json::from_slice::<Value>(&out.stderr).unwrap()["code"],
        "SHK-R003"
    );
    fs::create_dir_all(dir.join("pkg/src")).unwrap();
    fs::write(
        dir.join("pkg/shiki.toml"),
        "[package]\nname = \"demo\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    for name in ["lib", "extra"] {
        fs::write(
            dir.join(format!("pkg/src/{name}.shiki")),
            format!("module {name}\n@test fn works() {{}}\n@bench fn speed() {{}}"),
        )
        .unwrap();
    }
    for target in ["pkg", "pkg/shiki.toml"] {
        let out = run(&["test", target, "--format=json"], 0);
        let summary = serde_json::from_slice::<Value>(&out.stdout).unwrap();
        assert_eq!(summary["passed"], 2);
        assert_eq!(summary["tests"][0]["name"], "works");
        assert_eq!(summary["tests"][1]["name"], "extra.works");
        let out = run(&["bench", target, "--iterations", "1", "--format=json"], 0);
        let result = serde_json::from_slice::<Value>(&out.stdout).unwrap();
        assert_eq!(result["benchmarks"].as_array().unwrap().len(), 2);
        assert_eq!(result["benchmarks"][0]["name"], "speed");
        assert_eq!(result["benchmarks"][1]["name"], "extra.speed");
    }
}
