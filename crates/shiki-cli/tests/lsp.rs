use lsp_server::Message;
use serde_json::{Value, json};
use std::{
    io::{BufReader, Write},
    process::{Command, Stdio},
};
use url::Url;

fn session(messages: Vec<Value>) -> Vec<Value> {
    let mut child = Command::new(env!("CARGO_BIN_EXE_shiki"))
        .args(["lsp", "--stdio"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    for mut msg in messages {
        msg["jsonrpc"] = json!("2.0");
        let body = msg.to_string();
        write!(stdin, "Content-Length: {}\r\n\r\n{}", body.len(), body).unwrap();
    }
    drop(stdin);
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let mut answers = vec![];
    while let Some(msg) = Message::read(&mut stdout).unwrap() {
        answers.push(serde_json::to_value(msg).unwrap());
    }
    assert!(child.wait().unwrap().success());
    answers
}

#[test]
fn stdio_uses_utf16_positions_and_open_module_overlays() {
    let dir = std::env::temp_dir().join("shiki LSP 仮想");
    let main = Url::from_file_path(dir.join("main.shiki"))
        .unwrap()
        .to_string();
    let lib = Url::from_file_path(dir.join("math.shiki"))
        .unwrap()
        .to_string();
    let text = "import math\nfn main(){let s=\"🍎\"; let x=math.twice(2); assert x==4}";
    let pos = |s: &str| json!({"line":1,"character":text.split('\n').nth(1).unwrap().split(s).next().unwrap().encode_utf16().count()});
    let params = |s: &str| json!({"textDocument":{"uri":main},"position":pos(s)});
    let responses = session(vec![
        json!({"id":1,"method":"initialize","params":{}}),
        json!({"method":"initialized","params":{}}),
        json!({"method":"textDocument/didOpen","params":{"textDocument":{"uri":lib,"text":"pub fn twice(n:Int)->Int{n*2}\nfn hidden(){}","version":1}}}),
        json!({"method":"textDocument/didOpen","params":{"textDocument":{"uri":main,"text":text,"version":1}}}),
        json!({"id":2,"method":"textDocument/definition","params":params("twice")}),
        json!({"id":7,"method":"textDocument/references","params":params("x==")}),
        json!({"id":3,"method":"textDocument/hover","params":params("x==")}),
        json!({"id":4,"method":"textDocument/completion","params":params("twice")}),
        json!({"id":5,"method":"textDocument/formatting","params":{"textDocument":{"uri":main}}}),
        json!({"method":"textDocument/didChange","params":{"textDocument":{"uri":main,"version":2},"contentChanges":[{"range":{"start":pos("2)"),"end":pos(");")},"text":"true"}]}}),
        json!({"method":"textDocument/didChange","params":{"textDocument":{"uri":main,"version":1},"contentChanges":[{"text":text}]}}),
        json!({"method":"textDocument/didClose","params":{"textDocument":{"uri":main}}}),
        json!({"id":6,"method":"shutdown","params":null}),
        json!({"method":"exit"}),
    ]);
    let result = |id: i32| &responses.iter().find(|r| r["id"] == id).unwrap()["result"];
    assert_eq!(result(1)["capabilities"]["textDocumentSync"]["change"], 2);
    assert_eq!(result(7)[0]["range"]["start"], pos("x=="));
    assert_eq!(result(2)["uri"], lib);
    assert_eq!(result(2)["range"]["start"]["character"], 7);
    assert_eq!(result(3)["contents"]["value"], "x: Int");
    assert_eq!(result(4), &json!([{"label":"twice","kind":3}]));
    assert!(
        result(5)[0]["newText"]
            .as_str()
            .unwrap()
            .contains("let x = math.twice(2)")
    );
    let reports: Vec<_> = responses
        .iter()
        .filter(|r| r["params"]["uri"] == main)
        .collect();
    assert_eq!(reports.len(), 3);
    assert_eq!(reports[0]["params"]["diagnostics"], json!([]));
    let error = &reports[1]["params"]["diagnostics"][0];
    assert_eq!(error["code"], "SHK-T001");
    assert_eq!(error["range"]["start"], pos("2)"));
    assert_eq!(reports[2]["params"]["diagnostics"], json!([]));
}

#[test]
fn registry_definitions_are_virtual_and_limited_to_loaded_sources() {
    use sha2::{Digest, Sha256};
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    for args in [
        &["new", "math", "--lib"][..],
        &["new", "app"],
        &["publish", "math", "--registry", "store"],
    ] {
        assert!(
            Command::new(env!("CARGO_BIN_EXE_shiki"))
                .args(args)
                .current_dir(dir)
                .status()
                .unwrap()
                .success()
        );
    }
    let app = dir.join("app");
    let manifest = app.join("shiki.toml");
    let mut doc = std::fs::read_to_string(&manifest).unwrap();
    doc.push_str("math = '0.1'\n");
    std::fs::write(manifest, doc).unwrap();
    assert!(
        Command::new(env!("CARGO_BIN_EXE_shiki"))
            .args(["lock", "--registry", "store", "app"])
            .current_dir(dir)
            .status()
            .unwrap()
            .success()
    );
    let main = Url::from_file_path(app.join("src/main.shiki"))
        .unwrap()
        .to_string();
    let source = std::fs::read_to_string(dir.join("math/src/lib.shiki")).unwrap();
    let uri = format!(
        "shiki-source:/{:x}.shiki",
        Sha256::digest(source.as_bytes())
    );
    let responses = session(vec![
        json!({"id":1,"method":"initialize","params":{}}),
        json!({"method":"initialized","params":{}}),
        json!({"method":"textDocument/didOpen","params":{"textDocument":{"uri":main,"text":"import math\nfn main(){let x=math.double(21)}","version":1}}}),
        json!({"id":2,"method":"textDocument/definition","params":{"textDocument":{"uri":main},"position":{"line":1,"character":22}}}),
        json!({"id":3,"method":"shiki/source","params":{"uri":uri}}),
        json!({"id":4,"method":"shiki/source","params":{"uri":main}}),
        json!({"method":"textDocument/didClose","params":{"textDocument":{"uri":main}}}),
        json!({"id":5,"method":"shiki/source","params":{"uri":uri}}),
        json!({"id":6,"method":"shutdown","params":null}),
        json!({"method":"exit"}),
    ]);
    let result = |id: i32| &responses.iter().find(|r| r["id"] == id).unwrap()["result"];
    assert_eq!(result(2)["uri"], uri);
    assert_eq!(result(3), &source);
    assert!(result(4).is_null());
    assert!(result(5).is_null());
}

#[test]
fn publishes_independent_errors_with_utf16_ranges_and_clears_the_batch() {
    let path = std::env::temp_dir().join("shiki-lsp-many.shiki");
    let uri = Url::from_file_path(path).unwrap().to_string();
    let src = "fn a() { let s = \"🍎\"; let = 1; let x = ; }";
    let responses = session(vec![
        json!({"id":1,"method":"initialize","params":{}}),
        json!({"method":"initialized","params":{}}),
        json!({"method":"textDocument/didOpen","params":{"textDocument":{"uri":uri,"text":src,"version":1}}}),
        json!({"method":"textDocument/didChange","params":{"textDocument":{"uri":uri,"version":2},"contentChanges":[{"text":"fn a() { assert 1 }\rfn b() { assert 2 }"}]}}),
        json!({"method":"textDocument/didChange","params":{"textDocument":{"uri":uri,"version":3},"contentChanges":[{"text":"fn a() {}"}]}}),
        json!({"id":2,"method":"shutdown","params":null}),
        json!({"method":"exit"}),
    ]);
    let batches = responses
        .iter()
        .filter(|r| r["params"]["uri"] == uri)
        .map(|r| &r["params"]["diagnostics"])
        .collect::<Vec<_>>();
    assert_eq!(batches.len(), 3);
    assert_eq!(batches[0].as_array().unwrap().len(), 2);
    assert_eq!(
        batches[0][0]["range"]["start"]["character"],
        src.split("= 1").next().unwrap().encode_utf16().count()
    );
    assert_eq!(batches[0][1]["code"], "SHK-P001");
    assert_eq!(batches[1].as_array().unwrap().len(), 2);
    assert_eq!(batches[1][1]["code"], "SHK-T001");
    assert_eq!(batches[1][1]["range"]["start"]["line"], 1);
    assert_eq!(batches[2], &json!([]));
}
