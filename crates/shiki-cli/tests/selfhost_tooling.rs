//! ADR 0300. Drive both executables against the same files and unsaved edits.
#![cfg(not(target_family = "wasm"))]
use serde_json::{Value, json};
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

fn report(exe: &Path, dir: &Path, action: &str, filter: Option<&str>) -> Vec<Value> {
    let mut cmd = Command::new(exe);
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
        out.stderr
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
        let rows = summary["benchmarks"].as_array_mut().unwrap();
        assert_eq!(rows.len(), if filter.is_some() { 1 } else { 2 });
        for row in rows {
            assert_eq!(row["iterations"], 20);
            assert_eq!(row["warmup"], 3);
            for key in ["meanNs", "medianNs", "p95Ns", "opsPerSec"] {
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
        change(&a, 9, json!([{"text":MAIN}])),
        json!({"method":"textDocument/didSave","params":{"textDocument":{"uri":a}}}),
        json!({"id":8,"method":"shutdown","params":{}}),
        json!({"method":"exit","params":{}}),
    ];
    let mut child = Command::new(exe)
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
    for (id, line) in [(2, 1), (4, 2), (5, 2), (6, 4)] {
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
    assert!(
        Command::new(env!("CARGO"))
            .args([
                "run",
                "--locked",
                "-p",
                "shiki-cli",
                "--example",
                "stage1",
                "--"
            ])
            .arg(&stage)
            .status()
            .unwrap()
            .success()
    );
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
    assert_eq!(session(&stage, &dir), session(rust, &dir));
}
