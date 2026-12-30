use lsp_server::Message;
use serde_json::{Value, json};
use std::{
    io::{BufReader, Write},
    process::{Command, Stdio},
};
use url::Url;

fn session(messages: Vec<Value>) -> Vec<Value> {
    session_with_env(messages, &[])
}

/// The errors of a diagnostics notification, without lint warnings.
fn errors(report: &Value) -> Vec<Value> {
    report["params"]["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|d| d["severity"] == 1)
        .cloned()
        .collect()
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
        json!({"id":8,"method":"textDocument/signatureHelp","params":params("2)")}),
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
    assert_eq!(result(8)["signatures"][0]["label"], "twice(n: Int) -> Int");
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
    assert_eq!(errors(reports[0]), Vec::<Value>::new());
    let error = &reports[1]["params"]["diagnostics"][0];
    assert_eq!(error["code"], "SHK-T001");
    assert_eq!(error["range"]["start"], pos("2)"));
    assert_eq!(errors(reports[2]), Vec::<Value>::new());
}

#[test]
fn hover_shows_trait_objects() {
    // ADR 0080: hover and diagnostics spell trait objects as written.
    let dir = std::env::temp_dir().join("shiki LSP dyn");
    let main = Url::from_file_path(dir.join("main.shiki"))
        .unwrap()
        .to_string();
    let text = "trait Shape { fn area(self: Self) -> F64 }\nstruct Dot {}\nimpl Shape for Dot { fn area(self: Self) -> F64 { 0.0 } }\nfn main() { let s: dyn Shape + Send = Dot {}; let xs: Array[dyn Shape] = [s]; let n = xs.len() }";
    let pos = |s: &str| json!({"line":3,"character":text.split('\n').nth(3).unwrap().split(s).next().unwrap().encode_utf16().count()});
    let params = |s: &str| json!({"textDocument":{"uri":main},"position":pos(s)});
    let responses = session(vec![
        json!({"id":1,"method":"initialize","params":{}}),
        json!({"method":"initialized","params":{}}),
        json!({"method":"textDocument/didOpen","params":{"textDocument":{"uri":main,"text":text,"version":1}}}),
        json!({"id":2,"method":"textDocument/hover","params":params("s: dyn")}),
        json!({"id":3,"method":"textDocument/hover","params":params("xs: Array")}),
        json!({"id":4,"method":"shutdown","params":null}),
        json!({"method":"exit"}),
    ]);
    let result = |id: i32| &responses.iter().find(|r| r["id"] == id).unwrap()["result"];
    assert_eq!(result(2)["contents"]["value"], "s: dyn Shape + Send");
    assert_eq!(result(3)["contents"]["value"], "xs: Array[dyn Shape]");
    let report = responses
        .iter()
        .find(|r| r["params"]["uri"] == main)
        .unwrap();
    assert_eq!(errors(report), Vec::<Value>::new());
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
        json!({"method":"textDocument/didChange","params":{"textDocument":{"uri":uri,"version":3},"contentChanges":[{"text":"pub fn a() {}"}]}}),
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

fn editor_session(source: &str, versioned: bool, requests: Vec<(&str, Value)>) -> Vec<Value> {
    let dir = tempfile::tempdir().unwrap();
    let uri = Url::from_file_path(dir.path().join("edit.shiki"))
        .unwrap()
        .to_string();
    let mut messages = vec![
        json!({"id":0,"method":"initialize","params":{"capabilities":{"workspace":{"workspaceEdit":{"documentChanges":versioned}}}}}),
        json!({"method":"initialized","params":{}}),
        json!({"method":"textDocument/didOpen","params":{"textDocument":{"uri":uri,"text":source,"version":6}}}),
    ];
    let n = requests.len();
    for (i, (method, mut params)) in requests.into_iter().enumerate() {
        params["textDocument"] = json!({"uri":uri});
        messages.push(json!({"id":i+1,"method":method,"params":params}));
    }
    messages.push(json!({"id":n+1,"method":"shutdown","params":null}));
    messages.push(json!({"method":"exit"}));
    let responses = session(messages);
    assert!(!dir.path().join("edit.shiki").exists());
    (0..=n)
        .map(|i| {
            let r = responses.iter().find(|r| r["id"] == i).unwrap();
            // A refused rename is an error with a message.
            if !r["error"].is_null() {
                assert_eq!(r["error"]["code"], -32803, "{r}");
                assert!(r["error"]["message"].is_string(), "{r}");
                return json!({"error": r["error"]});
            }
            r["result"].clone()
        })
        .collect()
}

fn loc(source: &str, needle: &str) -> Value {
    let (head, _) = source.split_once(needle).unwrap();
    json!({"line":head.matches('\n').count(),"character":head.rsplit('\n').next().unwrap().encode_utf16().count()})
}

#[test]
fn rename_checks_identity_in_both_directions_and_preserves_shadowing() {
    let src = r#"fn add(n:Int)->Int {
  let note="🍎 x"; let x=n
  let y=7
  let f=fn(z:Int){x+z}
  let t={let x=3; x}
  f(y)+t+x
}"#;
    let pos = loc(src, "x+z");
    let rename = |name: &str| {
        (
            "textDocument/rename",
            json!({"position":pos,"newName":name}),
        )
    };
    let result = editor_session(
        src,
        true,
        vec![
            ("textDocument/prepareRename", json!({"position":pos})),
            rename("測定値"),
            rename("z"),
            rename("y"),
            rename("let"),
            rename("a b"),
            rename("_"),
            (
                "textDocument/rename",
                json!({"position":loc(src,"add("),"newName":"sum"}),
            ),
        ],
    );
    assert_eq!(
        result[0]["capabilities"]["renameProvider"]["prepareProvider"],
        true
    );
    assert_eq!(result[1]["placeholder"], "x");
    let patch = &result[2]["documentChanges"][0];
    assert_eq!(patch["textDocument"]["version"], 6);
    let edits = patch["edits"].as_array().unwrap();
    assert_eq!(edits.len(), 3);
    for (edit, needle) in edits.iter().zip(["x=n", "x+z", "x\n}"]) {
        assert_eq!(edit["newText"], "測定値");
        assert_eq!(edit["range"]["start"], loc(src, needle));
    }
    for (rejected, reason) in result[3..8].iter().zip([
        "would change what names refer to",
        "would change what names refer to",
        "'let' is not a valid identifier",
        "'a b' is not a valid identifier",
        "'_' is not a valid identifier",
    ]) {
        let message = rejected["error"]["message"].as_str().unwrap();
        assert!(message.contains(reason), "{message}");
    }
    // A top-level function of a single-file program is renamed with its uses.
    let edits = result[8]["documentChanges"][0]["edits"].as_array().unwrap();
    assert_eq!(edits.len(), 1, "{}", result[8]);
    assert_eq!(edits[0]["newText"], "sum");
    // Even a new declaration that captures an unrelated outer reference fails.
    let src = "fn main(){let a=1;let b=2;assert a+b==3}";
    let result = editor_session(
        src,
        false,
        vec![
            (
                "textDocument/rename",
                json!({"position":loc(src,"b=2"),"newName":"a"}),
            ),
            (
                "textDocument/rename",
                json!({"position":loc(src,"b=2"),"newName":"index"}),
            ),
        ],
    );
    assert!(result[1]["error"]["message"].is_string(), "{}", result[1]);
    assert_eq!(
        result[2]["changes"]
            .as_object()
            .unwrap()
            .values()
            .next()
            .unwrap()
            .as_array()
            .unwrap()
            .len(),
        2
    );
}

#[test]
fn signature_help_works_while_typing_in_test_groups_and_cases() {
    for incomplete in [
        "fn add(a:Int,b:Int)->Int{a+b}\n@test(cases = [(1, 2), (3, 4)], timeout_ms = 5)\nfn adds(x: Int, y: Int) { assert add(x, ",
        "fn add(a:Int,b:Int)->Int{a+b}\n@describe(\"math\") {\n  @before_each\n  fn setup() -> Int { 1 }\n  @after_each\n  fn done(n: Int) {}\n  @describe(\"inner\") {\n    @test\n    fn first(n: Int) { assert add(n, 2) == 3 }\n    @test(snapshot)\n    fn adds(n: Int) -> String { add(n, ",
    ] {
        let line = incomplete.matches('\n').count();
        let result = editor_session(
            incomplete,
            false,
            vec![(
                "textDocument/signatureHelp",
                json!({"position":{"line":line,"character":1000}}),
            )],
        );
        assert_eq!(result[1]["activeParameter"], 1, "{incomplete}");
        assert_eq!(
            result[1]["signatures"][0]["label"], "add(a: Int, b: Int) -> Int",
            "{incomplete}"
        );
    }
}

#[test]
fn signature_help_tracks_nested_arguments_and_works_while_typing() {
    let src = r#"fn pair[A,B](a:A,b:B)->(A,B){(a,b)}
fn times(a:Int,b:Int)->Int{a*b}
fn main(){let x=pair[String,Int]("x,y",times(2, 3))}"#;
    let result = editor_session(
        src,
        false,
        vec![
            (
                "textDocument/signatureHelp",
                json!({"position":loc(src,"times(2")}),
            ),
            (
                "textDocument/signatureHelp",
                json!({"position":loc(src,"3))")}),
            ),
            (
                "textDocument/signatureHelp",
                json!({"position":loc(src,"let x")}),
            ),
        ],
    );
    assert_eq!(
        result[0]["capabilities"]["signatureHelpProvider"]["triggerCharacters"],
        json!(["(", ","])
    );
    assert_eq!(result[1]["activeParameter"], 1);
    assert_eq!(result[1]["signatures"][0]["parameters"][1]["label"], "b: B");
    assert_eq!(result[2]["activeParameter"], 1);
    assert_eq!(
        result[2]["signatures"][0]["label"],
        "times(a: Int, b: Int) -> Int"
    );
    assert!(result[3].is_null());
    let method = "struct X { n: Int }\nimpl X { fn plus(self: Self, b: Int) -> Int { self.n + b } }\nfn main(){let x = X { n: 1 }.plus(2)}";
    let result = editor_session(
        method,
        false,
        vec![(
            "textDocument/signatureHelp",
            json!({"position":loc(method,"2)")}),
        )],
    );
    assert_eq!(result[1]["signatures"][0]["label"], "plus(b: Int) -> Int");
    let incomplete = "fn add(a:Int,b:Int)->Int{a+b}\nfn main(){let x=add([1,2][0], ";
    let result = editor_session(
        incomplete,
        false,
        vec![(
            "textDocument/signatureHelp",
            json!({"position":{"line":1,"character":1000}}),
        )],
    );
    assert_eq!(result[1]["activeParameter"], 1);
    assert_eq!(
        result[1]["signatures"][0]["parameters"][0]["label"],
        "a: Int"
    );
}

#[test]
fn inlay_hints_use_inferred_types_and_requested_utf16_range() {
    let src = "fn main(){let s=\"🍎\";let mut n=3;let xs=[n];let fixed:Int=3;let q=false}";
    let result = editor_session(
        src,
        false,
        vec![(
            "textDocument/inlayHint",
            json!({"range":{"start":loc(src,"mut n"),"end":loc(src,"q=false")}}),
        )],
    );
    assert_eq!(result[0]["capabilities"]["inlayHintProvider"], true);
    assert_eq!(result[1].as_array().unwrap().len(), 2);
    assert_eq!(result[1][0]["label"], ": Int");
    assert_eq!(result[1][0]["position"], loc(src, "=3;let xs"));
    assert_eq!(result[1][1]["label"], ": Array[Int]");
    // Closure parameters without annotations show their inferred types (ADR 0099).
    let src = "fn main(){let n=[1].iter().fold(0, fn(acc, x: Int) { acc + x })}";
    let result = editor_session(
        src,
        false,
        vec![(
            "textDocument/inlayHint",
            json!({"range":{"start":loc(src,"fn main"),"end":loc(src,"})}")}}),
        )],
    );
    let labels: Vec<_> = result[1]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| (h["label"].as_str().unwrap(), h["position"].clone()))
        .collect();
    assert_eq!(
        labels,
        [(": Int", loc(src, "=[1]")), (": Int", loc(src, ", x: Int"))]
    );
    // A comma inside an effect row in an annotation does not end the scan.
    let src = "fn run(f: fn(fn() -> Unit effects { Console, Clock }, Int) -> Int) -> Int { 0 }
fn main(){let r=run(fn(g: fn() -> Unit effects { Console, Clock }, n) { n })}";
    let result = editor_session(
        src,
        false,
        vec![(
            "textDocument/inlayHint",
            json!({"range":{"start":loc(src,"fn main"),"end":loc(src,"n })}")}}),
        )],
    );
    let labels: Vec<_> = result[1]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| (h["label"].as_str().unwrap(), h["position"].clone()))
        .collect();
    assert!(
        labels.contains(&(": Int", loc(src, ") { n })"))),
        "{labels:?}"
    );
}

#[test]
fn explicit_proof_query_reports_source_goals_and_counterexamples() {
    let src = "fn bad(x:Int)->Int\n  ensures result > x\n{ x }";
    let result = editor_session(
        src,
        false,
        vec![
            ("shiki/proof", json!({"position":loc(src,"result")})),
            ("shiki/proof", json!({"position":loc(src,"fn bad")})),
        ],
    );
    let report = &result[1];
    assert_eq!(report["function"], "bad");
    assert_eq!(result[2]["function"], "bad");
    assert_eq!(report["goals"][0]["expression"], "result > x");
    assert_eq!(report["goals"][0]["range"]["start"], loc(src, "result"));
    if Command::new("z3")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
    {
        assert_eq!(report["status"], "disproven", "{report}");
        assert!(report["counterexample"]["model"].is_string());
        assert!(report["violations"][0]["position"]["line"].is_number());
        assert!(
            report["violations"][0]["uri"]
                .as_str()
                .unwrap()
                .starts_with("file:")
        );
    } else {
        assert_eq!(report["status"], "unknown", "{report}");
        assert!(report["reason"].is_string());
    }
}

#[test]
fn completes_effects_and_handlers_in_incomplete_calls() {
    let uri = Url::from_file_path(std::env::temp_dir().join("handler.shiki"))
        .unwrap()
        .to_string();
    let text = "effect Price() -> Int\nfn main() {\nPrice.\nHttp.\nRandom.\nClock.\nFs.";
    let mut requests = vec![
        json!({"id":1,"method":"initialize","params":{}}),
        json!({"method":"initialized","params":{}}),
        json!({"method":"textDocument/didOpen","params":{"textDocument":{"uri":uri,"text":text,"version":1}}}),
    ];
    for (line, item) in text.lines().enumerate().skip(2) {
        requests.push(
            json!({"id":line,"method":"textDocument/completion","params":{
            "textDocument":{"uri":uri},"position":{"line":line, "character":item.len()}}}),
        );
    }
    requests.push(json!({"id":7,"method":"shutdown","params":null}));
    requests.push(json!({"method":"exit"}));
    let answers = session(requests);
    for (i, name) in [
        "handle",
        "handle_request",
        "handle",
        "handle",
        "handle_read_bytes",
    ]
    .iter()
    .enumerate()
    {
        let response = answers.iter().find(|r| r["id"] == i + 2).unwrap();
        assert!(
            response["result"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v["label"] == *name),
            "{name}"
        );
    }
}

#[test]
fn imported_macro_completion_and_definition_use_overlays_even_after_constant_folding() {
    let tmp = tempfile::tempdir().unwrap();
    let uri = |name: &str| {
        Url::from_file_path(tmp.path().join(name))
            .unwrap()
            .to_string()
    };
    let (main, lib) = (uri("main.shiki"), uri("sizes.shiki"));
    let library = "macro hidden(n:Int)->Int { n*2 }\npub macro twice(n:Int)->Int { hidden!(n) }\npub fn twice(x:Int)->Int{x}";
    let text = "import sizes as m\nfn main() { let s=\"🍎\"; let x=comptime { m.twice!(2) }; let y=m.twice!(x); assert y==8 }";
    let pos = |needle: &str| json!({"line":1,"character":text.lines().nth(1).unwrap().split(needle).next().unwrap().encode_utf16().count()});
    let params = |needle: &str| json!({"textDocument":{"uri":main},"position":pos(needle)});
    let responses = session(vec![
        json!({"id":1,"method":"initialize","params":{}}),
        json!({"method":"initialized","params":{}}),
        json!({"method":"textDocument/didOpen","params":{"textDocument":{"uri":lib,"text":library,"version":1}}}),
        json!({"method":"textDocument/didOpen","params":{"textDocument":{"uri":main,"text":text,"version":1}}}),
        json!({"id":2,"method":"textDocument/definition","params":params("twice!(2)")}),
        json!({"id":3,"method":"textDocument/definition","params":params("twice!(x)")}),
        json!({"id":4,"method":"textDocument/definition","params":params("x);")}),
        json!({"id":5,"method":"textDocument/completion","params":params("twice!(2)")}),
        json!({"method":"textDocument/didChange","params":{"textDocument":{"uri":main,"version":2},"contentChanges":[{"text":"module app\nimport sizes as m; fn main(){ let x=m."}]}}),
        json!({"id":6,"method":"textDocument/completion","params":{"textDocument":{"uri":main},"position":{"line":1,"character":100}}}),
        json!({"id":7,"method":"shutdown","params":null}),
        json!({"method":"exit"}),
    ]);
    let result = |id: i32| &responses.iter().find(|r| r["id"] == id).unwrap()["result"];
    for i in [2, 3] {
        assert_eq!(result(i)["uri"], lib, "{responses:?}");
        assert_eq!(
            result(i)["range"]["start"],
            json!({"line":1,"character":10})
        );
    }
    assert_eq!(result(4)["uri"], main);
    assert_eq!(result(4)["range"]["start"], pos("x=comptime"));
    for i in [5, 6] {
        assert_eq!(
            result(i),
            &json!([{"kind":3,"label":"twice"},{"kind":3,"label":"twice!"}])
        );
    }
    let diagnostics = responses
        .iter()
        .find(|r| r["params"]["uri"] == main && r["params"]["version"] == 1)
        .unwrap();
    assert_eq!(errors(diagnostics), Vec::<Value>::new());
}

#[test]
fn field_writes_and_updates_resolve_fields_and_rename_their_variables() {
    let src = "struct P { x: Int, y: Int }\nfn main() {\n  let mut p = P { x: 1, y: 2 }\n  p.x += 1\n  let q = P { y: p.y, ..p }\n  assert q.x == 2\n}";
    let result = editor_session(
        src,
        false,
        vec![
            (
                "textDocument/definition",
                json!({"position":loc(src,"x += 1")}),
            ),
            (
                "textDocument/definition",
                json!({"position":loc(src,"y: p.y")}),
            ),
            (
                "textDocument/definition",
                json!({"position":loc(src,"p }")}),
            ),
            (
                "textDocument/references",
                json!({"position":loc(src,"x: Int"),"context":{"includeDeclaration":false}}),
            ),
            (
                "textDocument/rename",
                json!({"position":loc(src,"p.x"),"newName":"point"}),
            ),
            // A field is not a local: it is never renamed from a use site.
            (
                "textDocument/rename",
                json!({"position":loc(src,"x += 1"),"newName":"z"}),
            ),
            ("textDocument/hover", json!({"position":loc(src,"x += 1")})),
            // `..` spreads a base: complete values, not methods of `..`.
            (
                "textDocument/completion",
                json!({"position":loc(src,"p }")}),
            ),
        ],
    );
    assert_eq!(result[1]["range"]["start"], loc(src, "x: Int"));
    assert_eq!(result[2]["range"]["start"], loc(src, "y: Int"));
    assert_eq!(result[3]["range"]["start"], loc(src, "p = P"));
    let refs: Vec<_> = result[4]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["range"]["start"].clone())
        .collect();
    assert_eq!(
        refs,
        [loc(src, "x: 1"), loc(src, "x += 1"), loc(src, "x == 2")]
    );
    let edits = result[5]["changes"]
        .as_object()
        .unwrap()
        .values()
        .next()
        .unwrap()
        .as_array()
        .unwrap()
        .clone();
    let starts: Vec<_> = edits.iter().map(|e| e["range"]["start"].clone()).collect();
    assert_eq!(
        starts,
        [
            loc(src, "p = P"),
            loc(src, "p.x"),
            loc(src, "p.y"),
            loc(src, "p }")
        ]
    );
    assert!(
        result[6]["error"]["message"]
            .as_str()
            .unwrap()
            .contains("cannot be renamed"),
        "{}",
        result[6]
    );
    assert_eq!(result[7]["contents"]["value"], "x: Int");
    let labels: Vec<_> = result[8]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["label"].as_str().unwrap())
        .collect();
    assert!(
        labels.contains(&"true") && !labels.contains(&"len"),
        "{labels:?}"
    );
}

#[test]
fn bitfield_layouts_have_clean_hovers_definitions_and_diagnostics() {
    // ADR 0108: generated conversions have synthetic spans past the end of
    // the file, so editors never select them and go to the record instead;
    // layout errors are ordinary, recoverable diagnostics. Multi-byte text
    // around the layout must not split a character.
    let dir = std::env::temp_dir().join("shiki LSP bitfield");
    let main = Url::from_file_path(dir.join("main.shiki"))
        .unwrap()
        .to_string();
    let text = "// ヘッダー：日本語\n@bitfield(U16Be, msb0)\nstruct Ctl {\n  @bits(4) offset: U8, // 長さ\n  syn: Bool,\n}\nfn main() { let c = Ctl.from_bits(4096u16).unwrap(); let n = c.offset; let b = c.to_bits(); let w: U32Le = 1; let d = c.with_syn(true) }";
    let at = |needle: &str| {
        let (head, _) = text.split_once(needle).unwrap();
        json!({"line":head.matches('\n').count(),"character":head.rsplit('\n').next().unwrap().encode_utf16().count()})
    };
    let params = |s: &str| json!({"textDocument":{"uri":main},"position":at(s)});
    let broken =
        text.replace("syn: Bool,", "@bits(4, at = 2) syn: U8,") + "\nfn other() { let = 1 }";
    let responses = session(vec![
        json!({"id":1,"method":"initialize","params":{}}),
        json!({"method":"initialized","params":{}}),
        json!({"method":"textDocument/didOpen","params":{"textDocument":{"uri":main,"text":text,"version":1}}}),
        json!({"id":2,"method":"textDocument/hover","params":params("n = c")}),
        json!({"id":3,"method":"textDocument/hover","params":params("bitfield(")}),
        json!({"id":4,"method":"textDocument/hover","params":params("b = c")}),
        json!({"id":5,"method":"textDocument/definition","params":params("from_bits(")}),
        json!({"id":6,"method":"textDocument/completion","params":params("U32Le")}),
        json!({"id":7,"method":"textDocument/formatting","params":{"textDocument":{"uri":main}}}),
        json!({"id":8,"method":"textDocument/hover","params":params("w: U32Le")}),
        json!({"id":10,"method":"textDocument/definition","params":params("with_syn(")}),
        json!({"id":11,"method":"textDocument/signatureHelp","params":params("4096u16")}),
        json!({"id":12,"method":"textDocument/hover","params":params("from_bits(")}),
        json!({"id":13,"method":"textDocument/references","params":{"textDocument":{"uri":main},"position":at("from_bits("),"context":{"includeDeclaration":true}}}),
        json!({"id":14,"method":"textDocument/rename","params":{"textDocument":{"uri":main},"position":at("n = c"),"newName":"longer_count"}}),
        json!({"method":"textDocument/didChange","params":{"textDocument":{"uri":main,"version":2},"contentChanges":[{"text":broken}]}}),
        json!({"id":9,"method":"shutdown","params":null}),
        json!({"method":"exit"}),
    ]);
    let result = |id: i32| &responses.iter().find(|r| r["id"] == id).unwrap()["result"];
    assert_eq!(result(2)["contents"]["value"], "n: U8");
    assert!(result(3).is_null(), "{}", result(3));
    assert_eq!(result(4)["contents"]["value"], "b: U16");
    assert_eq!(result(8)["contents"]["value"], "w: U32");
    // Generated functions and methods lead to the name of the record.
    let record = json!({"start":{"line":2,"character":7},"end":{"line":2,"character":10}});
    for id in [5, 10] {
        assert_eq!(result(id)["uri"], main);
        assert_eq!(result(id)["range"], record, "{}", result(id));
    }
    let signature = result(11)["signatures"][0]["label"].as_str().unwrap();
    assert!(
        signature.starts_with("fn Ctl.from_bits(bits: U16) -> Result["),
        "{signature}"
    );
    let hover = result(12)["contents"]["value"].as_str().unwrap();
    assert!(hover.contains("U16") && !hover.contains('@'), "{hover}");
    let sites = result(13).as_array().unwrap();
    assert!(sites.iter().any(|s| s["range"] == record), "{sites:?}");
    assert!(
        sites
            .iter()
            .all(|s| s["range"]["start"]["line"].as_u64().unwrap() <= 6),
        "{sites:?}"
    );
    // Length-changing rename in a file declaring `@bitfield` must keep
    // synthetic spans unshifted so the rename succeeds.
    let rename = result(14);
    assert!(
        rename["changes"][&main]
            .as_array()
            .is_some_and(|edits| !edits.is_empty()),
        "{rename}"
    );
    let labels: Vec<_> = result(6)
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["label"].as_str().unwrap())
        .collect();
    assert!(
        labels.contains(&"U32Le") && labels.contains(&"I64Be"),
        "{labels:?}"
    );
    assert!(result(7).as_array().is_some(), "{}", result(7));
    let reports: Vec<_> = responses
        .iter()
        .filter(|r| r["params"]["uri"] == main)
        .collect();
    assert_eq!(errors(reports[0]), Vec::<Value>::new());
    let errors = reports[1]["params"]["diagnostics"].as_array().unwrap();
    let codes: Vec<_> = errors.iter().map(|e| e["code"].as_str().unwrap()).collect();
    assert!(
        codes.contains(&"SHK-T001") && codes.contains(&"SHK-P001"),
        "{errors:?}"
    );
    let overlap = errors.iter().find(|e| e["code"] == "SHK-T001").unwrap();
    assert!(
        overlap["message"].as_str().unwrap().contains("overlaps"),
        "{overlap}"
    );
    assert_eq!(overlap["range"]["start"]["line"], 4, "{overlap}");
}

#[test]
fn struct_default_field_values_support_hover_definition_completion_and_diagnostics() {
    let src = "fn base_tol() -> F64 { 1e-8 }\nstruct Opts {\n  tol: F64 = base_tol(),\n  max_iter: Int = 100,\n  verbose: Bool,\n}\nfn main() {\n  let o = Opts { verbose: true, .. }\n  assert o.max_iter == 100\n}";
    let result = editor_session(
        src,
        false,
        vec![
            (
                "textDocument/definition",
                json!({"position":loc(src,"base_tol()")}),
            ),
            (
                "textDocument/definition",
                json!({"position":loc(src,"verbose: true")}),
            ),
            (
                "textDocument/hover",
                json!({"position":loc(src,"verbose: true")}),
            ),
            (
                "textDocument/hover",
                json!({"position":loc(src,"max_iter == 100")}),
            ),
            (
                "textDocument/completion",
                json!({"position":loc(src,".. }")}),
            ),
        ],
    );
    // Definition inside a default expression resolves to `fn base_tol`.
    assert_eq!(result[1]["range"]["start"], loc(src, "base_tol() ->"));
    // Definition on a field inside `Opts { verbose: true, .. }` resolves to the field declaration.
    assert_eq!(result[2]["range"]["start"], loc(src, "verbose: Bool"));
    assert_eq!(result[3]["contents"]["value"], "verbose: Bool");
    assert_eq!(result[4]["contents"]["value"], "max_iter: Int");
    // Completion never leaks synthesized `@default$` helpers.
    let labels: Vec<_> = result[5]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["label"].as_str().unwrap())
        .collect();
    assert!(
        !labels.iter().any(|l| l.contains("@default$")),
        "{labels:?}"
    );

    // Diagnostics report missing required fields with `..`.
    let dir = tempfile::tempdir().unwrap();
    let uri = Url::from_file_path(dir.path().join("bad.shiki"))
        .unwrap()
        .to_string();
    let bad = "struct Opts { tol: F64 = 1e-8, verbose: Bool }\nfn main() { let _ = Opts { tol: 1e-6, .. } }\n";
    let responses = session(vec![
        json!({"id":0,"method":"initialize","params":{}}),
        json!({"method":"initialized","params":{}}),
        json!({"method":"textDocument/didOpen","params":{"textDocument":{"uri":uri,"text":bad,"version":1}}}),
        json!({"id":1,"method":"shutdown","params":null}),
        json!({"method":"exit"}),
    ]);
    let report = responses
        .iter()
        .find(|r| r["method"] == "textDocument/publishDiagnostics" && r["params"]["uri"] == uri)
        .unwrap();
    let diags = report["params"]["diagnostics"].as_array().unwrap();
    assert_eq!(diags.len(), 1, "{diags:?}");
    assert_eq!(diags[0]["code"], "SHK-T002");
    assert!(
        diags[0]["message"].as_str().unwrap().contains("verbose"),
        "{diags:?}"
    );
}

#[test]
fn top_level_items_rename_and_refusals_carry_a_reason() {
    let src = "struct Point { x: Int }\nconst LIMIT: Int = 3\nfn make(n: Int) -> Point { Point { x: n + LIMIT } }\nfn main() { let p = make(1); assert p.x == 4 }\n";
    let result = editor_session(
        src,
        false,
        vec![
            (
                "textDocument/rename",
                json!({"position":loc(src,"make(1)"),"newName":"build"}),
            ),
            (
                "textDocument/rename",
                json!({"position":loc(src,"Point {"),"newName":"Spot"}),
            ),
            (
                "textDocument/rename",
                json!({"position":loc(src,"main"),"newName":"start"}),
            ),
            (
                "textDocument/prepareRename",
                json!({"position":loc(src,"== 4")}),
            ),
            (
                "textDocument/rename",
                json!({"position":loc(src,"LIMIT }"),"newName":"BOUND"}),
            ),
        ],
    );
    let edits = |i: usize| -> Vec<Value> {
        result[i]["changes"]
            .as_object()
            .unwrap()
            .values()
            .next()
            .unwrap()
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["range"]["start"].clone())
            .collect()
    };
    assert_eq!(edits(1), [loc(src, "make(n"), loc(src, "make(1)")]);
    let point: Vec<_> = src
        .match_indices("Point")
        .map(|(i, _)| loc(src, &src[i..]))
        .collect();
    assert_eq!(edits(2), point);
    assert_eq!(edits(5), [loc(src, "LIMIT:"), loc(src, "LIMIT }")]);
    assert_eq!(
        result[3]["error"]["message"],
        "main is the entry point and cannot be renamed"
    );
    assert!(result[4]["error"]["message"].is_string(), "{}", result[4]);
}

#[test]
fn hover_and_definition_survive_type_errors() {
    let src = "struct Point { x: Int }\n/// Doubles.\nfn twice(n: Int) -> Int { n * 2 }\nfn main() { let p: Point = Point { x: twice(2) }; let bad: Bool = 1 }\n";
    let result = editor_session(
        src,
        false,
        vec![
            (
                "textDocument/definition",
                json!({"position":loc(src,"twice(2)")}),
            ),
            (
                "textDocument/hover",
                json!({"position":loc(src,"twice(2)")}),
            ),
            (
                "textDocument/definition",
                json!({"position":loc(src,"Point = ")}),
            ),
            (
                "textDocument/rename",
                json!({"position":loc(src,"twice(2)"),"newName":"double"}),
            ),
        ],
    );
    assert_eq!(result[1]["range"]["start"], loc(src, "twice(n"));
    // The `///` documentation follows the declaration (ADR 0130).
    assert_eq!(
        result[2]["contents"]["value"],
        "fn twice(n: Int) -> Int\n\nDoubles."
    );
    assert_eq!(result[3]["range"]["start"], loc(src, "Point {"));
    assert!(
        result[4]["error"]["message"]
            .as_str()
            .unwrap()
            .starts_with("cannot rename while the file has errors"),
        "{}",
        result[4]
    );
}

#[test]
fn renaming_a_type_leaves_a_variant_and_a_field_of_the_same_spelling_alone() {
    let src = "struct Circle { r: Int }\nenum Shape { Circle(Circle), Dot }\nstruct W { Circle: Int }\nfn main() { let c = Circle { r: 1 }\n let s = Shape.Circle(c)\n let w = W { Circle: 2 }\n assert w.Circle == 2 }";
    let result = editor_session(
        src,
        false,
        vec![(
            "textDocument/rename",
            json!({"position":loc(src,"Circle { r: Int"),"newName":"Disk"}),
        )],
    );
    let edits = result[1]["changes"]
        .as_object()
        .unwrap_or_else(|| panic!("{}", result[1]))
        .values()
        .next()
        .unwrap()
        .as_array()
        .unwrap()
        .clone();
    let mut text = src.to_owned();
    let mut starts: Vec<usize> = edits
        .iter()
        .map(|e| {
            let line = e["range"]["start"]["line"].as_u64().unwrap() as usize;
            let col = e["range"]["start"]["character"].as_u64().unwrap() as usize;
            src.split('\n')
                .take(line)
                .map(|l| l.len() + 1)
                .sum::<usize>()
                + col
        })
        .collect();
    starts.sort();
    for at in starts.into_iter().rev() {
        text.replace_range(at..at + "Circle".len(), "Disk");
    }
    assert_eq!(
        text,
        "struct Disk { r: Int }\nenum Shape { Circle(Disk), Dot }\nstruct W { Circle: Int }\nfn main() { let c = Disk { r: 1 }\n let s = Shape.Circle(c)\n let w = W { Circle: 2 }\n assert w.Circle == 2 }"
    );
}

/// `needle` moved by `shift` UTF-16 units: `loc_at(src, "base", 4)` is
/// right after `base`.
fn loc_at(source: &str, needle: &str, shift: u64) -> Value {
    let mut at = loc(source, needle);
    at["character"] = json!(at["character"].as_u64().unwrap() + shift);
    at
}

const ITEMS: &str = "struct Point { x: Int, y: Int }
enum Shape { Circle(Int), Empty }
trait Area { fn area(self: Self) -> Int }
impl Area for Point { fn area(self: Self) -> Int { self.x * self.y } }
const LIMIT: Int = 5
fn norm(p: Point) -> Int { p.x + p.y }
fn size(s: Shape) -> Int { match s { Shape.Circle(r) => r, Shape.Empty => LIMIT } }
fn add(a: Int, b: Int) -> Int { a + b }
fn main() effects { Console } {
  let base = 20
  let q = Point { x: 1, y: 2 }
  println(add(base, 22) + q.area() + norm(q) + size(Shape.Circle(LIMIT)))
}
";

#[test]
fn types_variants_constants_fields_and_trait_methods_navigate() {
    // ADR 0130: items without resolved uses resolve by spelling.
    let src = ITEMS;
    let refs = |needle: &str| {
        (
            "textDocument/references",
            json!({"position":loc(src,needle),"context":{"includeDeclaration":true}}),
        )
    };
    let def = |at: Value| ("textDocument/definition", json!({ "position": at }));
    let result = editor_session(
        src,
        false,
        vec![
            def(loc(src, "Point) -> Int")),
            def(loc(src, "Shape) -> Int")),
            def(loc(src, "Circle(r)")),
            def(loc(src, "LIMIT }")),
            def(loc(src, "x * self")),
            refs("Point {"),
            refs("LIMIT: Int"),
            refs("area(self: Self) -> Int }\nimpl"),
            refs("Circle(Int)"),
            refs("x: Int,"),
            ("textDocument/hover", json!({"position":loc(src,"Point {")})),
            ("textDocument/hover", json!({"position":loc(src,"LIMIT }")})),
            // The cursor right after an identifier is on it.
            def(loc_at(src, "base, 22", 4)),
            (
                "textDocument/hover",
                json!({"position":loc_at(src,"base, 22",4)}),
            ),
            (
                "textDocument/prepareRename",
                json!({"position":loc_at(src,"base, 22",4)}),
            ),
        ],
    );
    let start = |v: &Value| v["range"]["start"].clone();
    assert_eq!(start(&result[1]), loc(src, "Point {"));
    assert_eq!(start(&result[2]), loc(src, "Shape {"));
    assert_eq!(start(&result[3]), loc(src, "Circle(Int)"));
    assert_eq!(start(&result[4]), loc(src, "LIMIT: Int"));
    assert_eq!(start(&result[5]), loc(src, "x: Int"));
    let starts = |v: &Value| v.as_array().unwrap().iter().map(start).collect::<Vec<_>>();
    // Declaration, impl target, parameter type and literal.
    assert_eq!(
        starts(&result[6]),
        vec![
            loc(src, "Point {"),
            loc(src, "Point { fn"),
            loc(src, "Point) -> Int"),
            loc(src, "Point { x: 1")
        ]
    );
    assert_eq!(
        starts(&result[7]),
        vec![
            loc(src, "LIMIT: Int"),
            loc(src, "LIMIT }"),
            loc(src, "LIMIT)))")
        ]
    );
    // The trait method, its implementation and the call.
    assert_eq!(
        starts(&result[8]),
        vec![
            loc(src, "area(self: Self) -> Int }\nimpl"),
            loc(src, "area(self: Self) -> Int {"),
            loc(src, "area() +")
        ]
    );
    assert_eq!(
        starts(&result[9]),
        vec![
            loc(src, "Circle(Int)"),
            loc(src, "Circle(r)"),
            loc(src, "Circle(LIMIT")
        ]
    );
    let fields = starts(&result[10]);
    assert!(fields.contains(&loc(src, "x * self")), "{fields:?}");
    assert!(fields.contains(&loc(src, "x: 1")), "{fields:?}");
    assert_eq!(result[11]["contents"]["value"], "struct Point");
    assert_eq!(result[12]["contents"]["value"], "const LIMIT: Int = 5");
    assert_eq!(start(&result[13]), loc(src, "base = 20"));
    assert_eq!(result[14]["contents"]["value"], "base: Int");
    assert_eq!(result[15]["placeholder"], "base");
}

fn completion_labels(text: &str, position: Value) -> Vec<String> {
    let uri = Url::from_file_path(std::env::temp_dir().join("shiki-complete-types.shiki"))
        .unwrap()
        .to_string();
    let responses = session(vec![
        json!({"id":1,"method":"initialize","params":{}}),
        json!({"method":"textDocument/didOpen","params":{"textDocument":{"uri":uri,"text":text,"version":1}}}),
        json!({"id":2,"method":"textDocument/completion","params":{"textDocument":{"uri":uri},"position":position}}),
        json!({"id":3,"method":"shutdown","params":null}),
        json!({"method":"exit"}),
    ]);
    let result = &responses.iter().find(|r| r["id"] == 2).unwrap()["result"];
    result
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["label"].as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn member_completion_uses_the_receiver_type_and_stops_at_a_line_break() {
    let base = "struct P { x: Int, y: Int }\nenum Shape { Circle(Int), Empty }\nimpl P {\n  fn make() -> P { P { x: 1, y: 2 } }\n  fn sum(self: Self) -> Int { self.x + self.y }\n}\nfn main() {\n  let p = P.make()\n  let s = \"abc\"\n  let a = p.x\n  ";
    let end = |text: &str| json!({"line":text.matches('\n').count(),"character":text.rsplit('\n').next().unwrap().len()});
    // Typing at the end of an unfinished block.
    for (suffix, expected) in [
        ("p.", vec!["sum", "x", "y"]),
        ("p.s", vec!["sum", "x", "y"]),
        ("Shape.", vec!["Circle", "Empty"]),
        ("P.", vec!["make"]),
    ] {
        let text = format!("{base}{suffix}");
        assert_eq!(completion_labels(&text, end(&text)), expected, "{suffix}");
    }
    let text = format!("{base}s.");
    let methods = completion_labels(&text, end(&text));
    assert!(methods.contains(&"to_upper".to_owned()), "{methods:?}");
    assert!(!methods.contains(&"sqrt".to_owned()), "{methods:?}");
    // `self.` inside a method, with the rest of the file after the cursor.
    let text = "struct P { x: Int }\nimpl P {\n  fn get(self: Self) -> Int { self. }\n}\n";
    assert_eq!(
        completion_labels(text, json!({"line":2,"character":35})),
        vec!["get", "x"]
    );
    // After a line break the next statement starts: keywords and locals.
    let names = completion_labels(base, end(base));
    assert!(names.contains(&"let".to_owned()) && names.contains(&"p".to_owned()));
    assert!(!names.contains(&"abs".to_owned()), "{names:?}");
}

#[test]
fn views_complete_their_methods_and_local_is_a_keyword() {
    // Zero-copy views (ADR 0252) list the view methods for their receiver.
    let base = "fn main() {\n  let s = \"a b\"\n  let xs = [1, 2]\n  let v = s.as_view()\n  let w = xs.as_slice()\n  ";
    let end = |text: &str| json!({"line":text.matches('\n').count(),"character":text.rsplit('\n').next().unwrap().len()});
    let text = format!("{base}v.");
    let methods = completion_labels(&text, end(&text));
    for name in ["split_whitespace", "byte_len", "trim", "view", "to_string"] {
        assert!(methods.contains(&name.to_owned()), "{name}: {methods:?}");
    }
    assert!(!methods.contains(&"to_upper".to_owned()), "{methods:?}");
    let text = format!("{base}w.");
    let methods = completion_labels(&text, end(&text));
    for name in ["view", "split_at", "to_array", "first"] {
        assert!(methods.contains(&name.to_owned()), "{name}: {methods:?}");
    }
    assert!(!methods.contains(&"push".to_owned()), "{methods:?}");
    let text = format!("{base}xs.");
    let methods = completion_labels(&text, end(&text));
    assert!(methods.contains(&"as_slice".to_owned()), "{methods:?}");
    // `local` and the view types complete where statements and types start.
    let names = completion_labels(base, end(base));
    for name in ["local", "Slice", "StrView"] {
        assert!(names.contains(&name.to_owned()), "{name}: {names:?}");
    }
}

#[test]
fn malformed_messages_and_requests_before_initialize_get_errors_and_the_server_continues() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_shiki"))
        .arg("lsp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let frame = |body: &str| format!("Content-Length: {}\r\n\r\n{body}", body.len());
    let input = [
        frame("{bad}"),
        frame(r#"{"jsonrpc":"2.0","method":7}"#),
        frame(r#"{"jsonrpc":"2.0","id":1,"method":"textDocument/hover","params":{}}"#),
        frame(r#"{"jsonrpc":"2.0","id":2,"method":"initialize","params":{}}"#),
        frame(r#"{"jsonrpc":"2.0","id":3,"method":"shutdown"}"#),
        frame(r#"{"jsonrpc":"2.0","method":"exit"}"#),
    ]
    .concat();
    stdin.write_all(input.as_bytes()).unwrap();
    drop(stdin);
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let mut answers = vec![];
    // Message::read rejects `"id": null`, so read the frames as JSON.
    loop {
        let mut header = String::new();
        if std::io::BufRead::read_line(&mut stdout, &mut header).unwrap() == 0 {
            break;
        }
        let length: usize = header.trim().rsplit(' ').next().unwrap().parse().unwrap();
        let mut blank = String::new();
        std::io::BufRead::read_line(&mut stdout, &mut blank).unwrap();
        let mut body = vec![0; length];
        std::io::Read::read_exact(&mut stdout, &mut body).unwrap();
        answers.push(serde_json::from_slice::<Value>(&body).unwrap());
    }
    assert!(child.wait().unwrap().success());
    assert_eq!(answers[0]["error"]["code"], -32700);
    assert!(answers[0]["id"].is_null());
    assert_eq!(answers[1]["error"]["code"], -32600);
    assert_eq!(answers[2]["id"], 1);
    assert_eq!(answers[2]["error"]["code"], -32002);
    assert_eq!(answers[3]["id"], 2);
    assert!(answers[3]["result"]["capabilities"].is_object());
    assert_eq!(answers[4]["id"], 3);
}

#[test]
fn lint_warnings_quick_fixes_outline_tokens_and_range_formatting() {
    let src = "import std.math\n/// Twice the input.\n/// Never negative.\nfn twice(n: Int, unused: Int) -> Int\n  requires n >= 0\n{\n  let mut k = n * 2\n  k\n}\nfn main() effects { Console } {\n  println(twice(1, 0))\n  let  z  =  1\n}\n";
    let all = json!({"start":{"line":0,"character":0},"end":{"line":12,"character":0}});
    let result = editor_session(
        src,
        false,
        vec![
            (
                "textDocument/codeAction",
                json!({"range":all,"context":{"diagnostics":[]}}),
            ),
            ("textDocument/documentSymbol", json!({})),
            ("textDocument/semanticTokens/full", json!({})),
            (
                "textDocument/rangeFormatting",
                json!({"range":{"start":{"line":11,"character":0},"end":{"line":11,"character":5}},"options":{}}),
            ),
            ("textDocument/hover", json!({"position":loc(src,"twice(1")})),
        ],
    );
    let titles: Vec<&str> = result[1]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["title"].as_str().unwrap())
        .collect();
    assert_eq!(
        titles,
        vec![
            "Remove the unused import",
            "Prefix 'unused' with _",
            "Remove mut from 'k'",
            "Prefix 'z' with _"
        ]
    );
    let edit = &result[1][2]["edit"]["changes"]
        .as_object()
        .unwrap()
        .values()
        .next()
        .unwrap()[0];
    assert_eq!(edit["newText"], "");
    assert_eq!(edit["range"]["start"], loc(src, "mut k"));
    assert_eq!(edit["range"]["end"], loc(src, "k = n"));
    let names: Vec<&str> = result[2]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, vec!["twice", "main"]);
    assert_eq!(result[2][0]["selectionRange"]["start"], loc(src, "twice("));
    let data = result[3]["data"].as_array().unwrap();
    assert_eq!(data.len() % 5, 0);
    assert!(data.len() > 50, "{data:?}");
    // Only the requested line is formatted.
    assert_eq!(
        result[4],
        json!([{"range":{"start":{"line":11,"character":0},"end":{"line":12,"character":0}},"newText":"  let z = 1\n"}])
    );
    assert_eq!(
        result[5]["contents"]["value"],
        "twice: fn(Int, Int) -> Int\n\nTwice the input.\nNever negative.\n\nrequires n >= 0"
    );
}

#[test]
fn lint_warnings_are_published_and_untitled_documents_are_checked() {
    let file = Url::from_file_path(std::env::temp_dir().join("shiki-lsp-lint.shiki"))
        .unwrap()
        .to_string();
    let untitled = "untitled:Untitled-1";
    let responses = session(vec![
        json!({"id":1,"method":"initialize","params":{"capabilities":{"textDocument":{"hover":{"contentFormat":["markdown","plaintext"]}}}}}),
        json!({"method":"textDocument/didOpen","params":{"textDocument":{"uri":file,"text":"fn main() { let x = 1 }","version":1}}}),
        json!({"method":"textDocument/didOpen","params":{"textDocument":{"uri":untitled,"text":"/// Seven.\nconst N: Int = 7\nfn main() { let y: Bool = N }","version":1}}}),
        json!({"id":2,"method":"textDocument/hover","params":{"textDocument":{"uri":untitled},"position":{"line":2,"character":27}}}),
        json!({"id":3,"method":"workspace/symbol","params":{"query":"mn"}}),
        json!({"id":4,"method":"shutdown","params":null}),
        json!({"method":"exit"}),
    ]);
    let last = |uri: &str| {
        responses
            .iter()
            .rfind(|r| r["params"]["uri"] == uri)
            .unwrap()["params"]["diagnostics"]
            .clone()
    };
    let lint = last(&file);
    assert_eq!(lint[0]["code"], "SHK-W003");
    assert_eq!(lint[0]["severity"], 2);
    assert_eq!(lint[0]["tags"], json!([1]));
    assert_eq!(last(untitled)[0]["code"], "SHK-T001");
    let hover = &responses.iter().find(|r| r["id"] == 2).unwrap()["result"];
    assert_eq!(
        hover["contents"],
        json!({"kind":"markdown","value":"```shiki\nconst N: Int = 7\n```\n\nSeven."})
    );
    let symbols = &responses.iter().find(|r| r["id"] == 3).unwrap()["result"];
    assert!(
        symbols
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["name"] == "main" && s["location"]["uri"] == file),
        "{symbols}"
    );
}

#[test]
fn navigation_across_modules_reports_positions_in_the_right_file() {
    let dir = tempfile::tempdir().unwrap();
    let geo_text = "/// A point in the plane.\npub struct Point { pub x: Int, pub y: Int }\npub enum Shape { Circle(Int), Square(Int) }\npub const LIMIT: Int = 10\npub fn double(n: Int) -> Int { n * 2 }\n";
    std::fs::write(dir.path().join("geo.shiki"), geo_text).unwrap();
    let main = Url::from_file_path(dir.path().join("main.shiki"))
        .unwrap()
        .to_string();
    let geo = Url::from_file_path(dir.path().join("geo.shiki"))
        .unwrap()
        .to_string();
    let src = "import geo\nfn main() effects { Console } {\n  let p = geo.Point { x: 1, y: 2 }\n  let s = geo.Shape.Circle(3)\n  println(geo.double(p.x) + geo.LIMIT + geo.double(p.y))\n}\n";
    let at = |needle: &str, shift: u64| json!({"textDocument":{"uri":main},"position":loc_at(src,needle,shift)});
    let refs = |needle: &str| {
        let mut p = at(needle, 0);
        p["context"] = json!({"includeDeclaration":false});
        p
    };
    let responses = session(vec![
        json!({"id":1,"method":"initialize","params":{}}),
        json!({"method":"textDocument/didOpen","params":{"textDocument":{"uri":main,"text":src,"version":1}}}),
        json!({"id":2,"method":"textDocument/references","params":refs("double(p.x")}),
        json!({"id":3,"method":"textDocument/references","params":refs("Point")}),
        json!({"id":4,"method":"textDocument/references","params":refs("Shape")}),
        json!({"id":5,"method":"textDocument/definition","params":at("LIMIT",0)}),
        json!({"id":6,"method":"textDocument/hover","params":at("LIMIT",0)}),
        json!({"id":7,"method":"textDocument/hover","params":at("x) +",0)}),
        json!({"id":8,"method":"shutdown","params":null}),
        json!({"method":"exit"}),
    ]);
    let result = |id: i32| responses.iter().find(|r| r["id"] == id).unwrap()["result"].clone();
    // `name` at `needle` in `text`.
    let place = |uri: &str, text: &str, needle: &str, name: &str| json!({"uri":uri,"range":{"start":loc(text,needle),"end":loc_at(text,needle,name.len() as u64)}});
    assert_eq!(
        result(2),
        json!([
            place(&main, src, "double(p.x", "double"),
            place(&main, src, "double(p.y", "double")
        ])
    );
    assert_eq!(result(3), json!([place(&main, src, "Point", "Point")]));
    assert_eq!(result(4), json!([place(&main, src, "Shape", "Shape")]));
    // An imported constant resolves to its declaration (ADR 0130).
    assert_eq!(result(5), place(&geo, geo_text, "LIMIT", "LIMIT"));
    assert_eq!(result(6)["contents"]["value"], "pub const LIMIT: Int = 10");
    // The `///` above the struct's line documents the struct, not a field
    // declared on that line (ADR 0133).
    assert_eq!(result(7)["contents"]["value"], "x: Int");
}

#[test]
fn reexported_names_navigate_to_the_original_declaration() {
    let dir = tempfile::tempdir().unwrap();
    let geo_text = "/// A point in the plane.\npub struct Point { pub x: Int, pub y: Int }\npub enum Shape { Circle(Int), Square(Int) }\npub const LIMIT: Int = 10\npub fn double(n: Int) -> Int { n * 2 }\n";
    std::fs::write(dir.path().join("geo.shiki"), geo_text).unwrap();
    // `lib` re-exports from `geo` (ADR 0167), and `api` from `lib`.
    std::fs::write(
        dir.path().join("lib.shiki"),
        "pub import geo.{Point, Shape, LIMIT, double}\n",
    )
    .unwrap();
    std::fs::write(dir.path().join("api.shiki"), "pub import lib.{Point}\n").unwrap();
    let main = Url::from_file_path(dir.path().join("main.shiki"))
        .unwrap()
        .to_string();
    let geo = Url::from_file_path(dir.path().join("geo.shiki"))
        .unwrap()
        .to_string();
    let src = "import lib\nimport api\nfn main() effects { Console } {\n  let p: api.Point = lib.Point { x: 1, y: 2 }\n  let s = lib.Shape.Circle(3)\n  println(lib.double(p.x) + lib.LIMIT)\n}\n";
    let at = |needle: &str| json!({"textDocument":{"uri":main},"position":loc_at(src,needle,0)});
    let responses = session(vec![
        json!({"id":1,"method":"initialize","params":{}}),
        json!({"method":"textDocument/didOpen","params":{"textDocument":{"uri":main,"text":src,"version":1}}}),
        json!({"id":2,"method":"textDocument/definition","params":at("Point {")}),
        json!({"id":3,"method":"textDocument/definition","params":at("Point =")}),
        json!({"id":4,"method":"textDocument/definition","params":at("Circle")}),
        json!({"id":5,"method":"textDocument/definition","params":at("LIMIT")}),
        json!({"id":6,"method":"textDocument/definition","params":at("double")}),
        json!({"id":7,"method":"textDocument/hover","params":at("LIMIT")}),
        json!({"id":8,"method":"shutdown","params":null}),
        json!({"method":"exit"}),
    ]);
    let result = |id: i32| responses.iter().find(|r| r["id"] == id).unwrap()["result"].clone();
    let place = |needle: &str, name: &str| json!({"uri":geo,"range":{"start":loc(geo_text,needle),"end":loc_at(geo_text,needle,name.len() as u64)}});
    assert_eq!(result(2), place("Point", "Point"));
    assert_eq!(result(3), place("Point", "Point"));
    assert_eq!(result(4), place("Circle", "Circle"));
    assert_eq!(result(5), place("LIMIT", "LIMIT"));
    assert_eq!(result(6), place("double", "double"));
    assert_eq!(result(7)["contents"]["value"], "pub const LIMIT: Int = 10");
}

#[test]
fn members_of_same_named_types_resolve_in_their_own_module() {
    let dir = tempfile::tempdir().unwrap();
    let shape = "pub enum Shape { Circle(Int), Square(Int) }\n";
    std::fs::write(dir.path().join("a.shiki"), shape).unwrap();
    std::fs::write(dir.path().join("b.shiki"), shape).unwrap();
    let main = Url::from_file_path(dir.path().join("main.shiki"))
        .unwrap()
        .to_string();
    let b = Url::from_file_path(dir.path().join("b.shiki"))
        .unwrap()
        .to_string();
    let src = "import a\nimport b\nfn main() {\n  let x = a.Shape.Circle(1)\n  let y = b.Shape.Circle(2)\n}\n";
    let at = |needle: &str| json!({"textDocument":{"uri":main},"position":loc_at(src,needle,0)});
    let responses = session(vec![
        json!({"id":1,"method":"initialize","params":{}}),
        json!({"method":"textDocument/didOpen","params":{"textDocument":{"uri":main,"text":src,"version":1}}}),
        json!({"id":2,"method":"textDocument/definition","params":at("Circle(2)")}),
        json!({"id":3,"method":"shutdown","params":null}),
        json!({"method":"exit"}),
    ]);
    let result = responses.iter().find(|r| r["id"] == 2).unwrap()["result"].clone();
    assert_eq!(
        result,
        json!({"uri":b,"range":{"start":loc(shape,"Circle"),"end":loc_at(shape,"Circle",6)}})
    );
}

#[test]
fn imports_of_a_dependency_resolve_in_the_dependency() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for (name, deps) in [("geo", ""), ("app", "geo = { path = \"../geo\" }\n")] {
        std::fs::create_dir_all(root.join(name).join("src")).unwrap();
        std::fs::write(
            root.join(name).join("shiki.toml"),
            format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2026\"\n\n[dependencies]\n{deps}"),
        )
        .unwrap();
    }
    // Both packages have a `helper` module with a `LIMIT`.
    std::fs::write(
        root.join("geo/src/helper.shiki"),
        "pub const LIMIT: Int = 7\n",
    )
    .unwrap();
    std::fs::write(
        root.join("geo/src/lib.shiki"),
        "import helper\npub fn limit() -> Int { helper.LIMIT }\n",
    )
    .unwrap();
    std::fs::write(
        root.join("app/src/helper.shiki"),
        "pub const LIMIT: Int = 3\n",
    )
    .unwrap();
    let path = root.join("app/src/main.shiki");
    let src = "import geo\nimport helper\nfn main() effects { Console } {\n  println(geo.limit() + helper.LIMIT)\n}\n";
    std::fs::write(&path, src).unwrap();
    let main = Url::from_file_path(&path).unwrap().to_string();
    let mut params = json!({"textDocument":{"uri":main},"position":loc_at(src,"LIMIT",0)});
    params["context"] = json!({"includeDeclaration":false});
    let responses = session(vec![
        json!({"id":1,"method":"initialize","params":{}}),
        json!({"method":"textDocument/didOpen","params":{"textDocument":{"uri":main,"text":src,"version":1}}}),
        json!({"id":2,"method":"textDocument/references","params":params}),
        json!({"id":3,"method":"shutdown","params":null}),
        json!({"method":"exit"}),
    ]);
    let result = responses.iter().find(|r| r["id"] == 2).unwrap()["result"].clone();
    // geo's `helper.LIMIT` is its own helper's, not the app's.
    assert_eq!(
        result,
        json!([{"uri":main,"range":{"start":loc(src,"LIMIT"),"end":loc_at(src,"LIMIT",5)}}])
    );
}

#[test]
fn type_completion_inside_arguments_and_arrays_lists_the_type_members() {
    let base = "struct P { x: Int }\nimpl P {\n  fn make() -> P { P { x: 1 } }\n}\nenum Shape { Circle(Int), Square(Int) }\nfn area(s: Shape) -> Int { match s { Shape.Circle(r) => r, Shape.Square(q) => q } }\nfn main() effects { Console } {\n";
    for (line, expected) in [
        ("  println(area(Shape.", vec!["Circle", "Square"]),
        ("  let q = [P.]", vec!["make"]),
        ("  println(Shape.Ci)", vec!["Circle", "Square"]),
    ] {
        let text = format!("{base}{line}\n  println(1)\n}}\n");
        let column = line.find('.').unwrap() + 1 + usize::from(line.contains(".Ci")) * 2;
        let position = json!({"line":base.matches('\n').count(),"character":column});
        assert_eq!(completion_labels(&text, position), expected, "{line}");
    }
}

#[test]
fn or_pattern_fixes_outlines_and_range_formatting_stay_in_bounds() {
    let src = "enum E { A(Int), B(Int), C }\nstruct P { x: Int }\nimpl P {\n  fn make() -> P { P { x: 1 } }\n  fn get(self: Self) -> Int { self.x }\n}\nfn f(e: E) -> Int\n  requires true\n{\n  match e {\n    E.A(v) | E.B(v) => 1,\n    E.C => 0,\n  }\n}\nfn g() effects { Console } {\n  let  a  =  1\n  let  b  =  2\n  println(a + b)\n}\nfn main() effects { Console } { println(f(E.C) + P.make().get()) }\n";
    let all = json!({"start":{"line":0,"character":0},"end":{"line":20,"character":0}});
    let result = editor_session(
        src,
        false,
        vec![
            (
                "textDocument/codeAction",
                json!({"range":all,"context":{"diagnostics":[]}}),
            ),
            ("textDocument/documentSymbol", json!({})),
            (
                "textDocument/rangeFormatting",
                json!({"range":{"start":{"line":15,"character":0},"end":{"line":16,"character":0}},"options":{}}),
            ),
        ],
    );
    // Both bindings of `v` are renamed, or the pattern would not check.
    let edits = result[1][0]["edit"]["changes"]
        .as_object()
        .unwrap()
        .values()
        .next()
        .unwrap()
        .clone();
    assert_eq!(
        edits,
        json!([
            {"range":{"start":loc(src,"v) |"),"end":loc(src,"v) |")},"newText":"_"},
            {"range":{"start":loc(src,"v) =>"),"end":loc(src,"v) =>")},"newText":"_"}
        ])
    );
    let outline = result[2].as_array().unwrap();
    let names: Vec<&str> = outline
        .iter()
        .map(|s| s["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, vec!["E", "P", "impl P", "f", "g", "main"]);
    let members: Vec<&str> = outline[2]["children"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["name"].as_str().unwrap())
        .collect();
    assert_eq!(members, vec!["make", "get"]);
    // A function with contracts ends at its body's closing brace.
    assert_eq!(outline[3]["range"]["end"], json!({"line":13,"character":1}));
    // The selection ends at the start of line 16: only line 15 changes,
    // although line 16 is unformatted too.
    assert_eq!(
        result[3],
        json!([{"range":{"start":{"line":15,"character":0},"end":{"line":16,"character":0}},"newText":"  let a = 1\n"}])
    );
}

#[test]
fn untitled_documents_do_not_import_files_from_their_made_up_directory() {
    use sha2::{Digest, Sha256};
    let uri = "untitled:Untitled-import";
    // The directory the server keys this document by (lsp.rs).
    let hex: String = Sha256::digest(uri.as_bytes())[..8]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let dir = std::env::temp_dir().join("shiki-lsp-virtual").join(hex);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("planted.shiki"), "pub fn f() -> Int { 1 }\n").unwrap();
    let responses = session(vec![
        json!({"id":1,"method":"initialize","params":{}}),
        json!({"method":"textDocument/didOpen","params":{"textDocument":{"uri":uri,"text":"import planted\nimport std.math\nfn main() { let x: Int = planted.f() }","version":1}}}),
        json!({"id":2,"method":"shutdown","params":null}),
        json!({"method":"exit"}),
    ]);
    let _ = std::fs::remove_dir_all(&dir);
    let report = responses
        .iter()
        .rfind(|r| r["params"]["uri"] == uri)
        .unwrap();
    // The planted file is not read: the import fails; std.math loads.
    let errors = errors(report);
    assert_eq!(errors.len(), 1, "{report}");
    assert!(
        errors[0]["message"].as_str().unwrap().contains("planted"),
        "{report}"
    );
}

#[test]
fn selective_imports_are_judged_by_each_selected_name() {
    // Every selected name used: no warning and no quick fix.
    let used =
        "import std.math.{pi, tau}\nfn main() effects { Console } {\n  println(pi() + tau())\n}\n";
    let all = json!({"start":{"line":0,"character":0},"end":{"line":3,"character":0}});
    let result = editor_session(
        used,
        false,
        vec![(
            "textDocument/codeAction",
            json!({"range":all,"context":{"diagnostics":[]}}),
        )],
    );
    assert_eq!(result[1], json!([]), "{result:?}");
    // One unused name: the fix removes only that name.
    let src = "import std.math.{pi, tau}\nfn main() effects { Console } {\n  println(tau())\n}\n";
    let result = editor_session(
        src,
        false,
        vec![(
            "textDocument/codeAction",
            json!({"range":all,"context":{"diagnostics":[]}}),
        )],
    );
    let edit = &result[1][0]["edit"]["changes"]
        .as_object()
        .unwrap()
        .values()
        .next()
        .unwrap()[0];
    assert_eq!(edit["newText"], "");
    assert_eq!(edit["range"]["start"], loc(src, "pi,"));
    assert_eq!(edit["range"]["end"], loc(src, "tau}"));
}

#[test]
fn references_to_a_tuple_struct_name_skip_its_positional_fields() {
    let src = "struct Pair(Int, String)\n\nfn main() effects { Console } {\n  let p = Pair(1, \"x\")\n  println((p, p.0))\n}\n";
    let result = editor_session(
        src,
        false,
        vec![(
            "textDocument/references",
            json!({"position":loc(src,"Pair("),"context":{"includeDeclaration":true}}),
        )],
    );
    let starts: Vec<&Value> = result[1]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| &r["range"]["start"])
        .collect();
    assert_eq!(
        starts,
        vec![&loc(src, "Pair("), &loc(src, "Pair(1")],
        "{result:?}"
    );
}

#[test]
fn variant_completion_shows_variants_shared_by_two_enums_as_written() {
    // `Red` is scoped to each enum (#183); completion offers `Red`.
    let text =
        "enum Color { Red, Green }\nenum Light { Red, Yellow }\nfn main() {\n  let c = Color.";
    assert_eq!(
        completion_labels(text, json!({"line":3,"character":16})),
        vec!["Green", "Red"]
    );
}

/// Uses of an array const become array literals whose elements have
/// synthetic spans (ADR 0168): the editor features still point at the
/// declaration and never at the synthetic elements.
#[test]
fn array_constants_navigate_and_hover_like_other_constants() {
    let src = "const PRIMES: Array[Int] = [2, 3, 5]\nfn main() effects { Console } {\n  let xs = PRIMES\n  println(PRIMES[1] + xs[0])\n}\n";
    let at = |needle: &str| json!({"position": loc(src, needle)});
    let result = editor_session(
        src,
        false,
        vec![
            ("textDocument/definition", at("PRIMES\n")),
            ("textDocument/hover", at("PRIMES[1]")),
            (
                "textDocument/inlayHint",
                json!({"range":{"start":loc(src,"fn main"),"end":loc(src,"}\n")}}),
            ),
            ("textDocument/semanticTokens/full", json!({})),
            (
                "textDocument/references",
                json!({"position": loc(src, "PRIMES:"), "context": {"includeDeclaration": false}}),
            ),
        ],
    );
    let decl = json!({"start":loc(src,"PRIMES:"),"end":loc_at(src,"PRIMES:",6)});
    assert_eq!(result[1]["range"], decl, "{}", result[1]);
    assert_eq!(
        result[2]["contents"]["value"],
        "const PRIMES: Array[Int] = [2, 3, 5]"
    );
    let labels: Vec<_> = result[3]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| h["label"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(labels, [": Array[Int]"]);
    assert!(result[4]["data"].is_array(), "{}", result[4]);
    let lines: Vec<_> = result[5]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["range"]["start"]["line"].as_u64().unwrap())
        .collect();
    assert_eq!(lines, [2, 3], "{}", result[5]);
}

#[test]
fn variables_that_shadow_module_aliases_and_let_chains_rename_their_uses_only() {
    // A parameter may shadow a module alias (#252): rename and hover act on
    // the parameter inside its scope and leave the alias outside alone.
    // The hidden uses of a let chain's desugaring are not references.
    let src = "import std.path\nfn base(path: String) -> Int { path.len() }\nfn pick(a: Option[Int], b: Option[Int]) -> Int {\n  if let Some(x) = a && let Some(y) = b { x + y } else { 0 }\n}\nfn main() {\n  assert path.join(\"a\", \"b\") == \"a/b\"\n  assert base(\"ab\") + pick(Some(1), None) == 2\n}";
    let rename = |needle: &str, name: &str| {
        (
            "textDocument/rename",
            json!({"position":loc(src,needle),"newName":name}),
        )
    };
    let result = editor_session(
        src,
        false,
        vec![
            rename("path.len", "p"),
            (
                "textDocument/hover",
                json!({"position":loc(src,"path.len")}),
            ),
            rename("x + y", "first"),
            (
                "textDocument/references",
                json!({"position":loc(src,"y)"),"context":{"includeDeclaration":true}}),
            ),
        ],
    );
    let starts = |value: &Value| -> Vec<Value> {
        value["changes"]
            .as_object()
            .unwrap()
            .values()
            .next()
            .unwrap()
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["range"]["start"].clone())
            .collect()
    };
    assert_eq!(
        starts(&result[1]),
        [loc(src, "path: String"), loc(src, "path.len")],
        "{}",
        result[1]
    );
    assert_eq!(
        result[2]["contents"]["value"], "path: String",
        "{}",
        result[2]
    );
    assert_eq!(
        starts(&result[3]),
        [loc(src, "x) = a"), loc(src, "x + y")],
        "{}",
        result[3]
    );
    let refs: Vec<_> = result[4]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["range"]["start"].clone())
        .collect();
    assert_eq!(refs, [loc(src, "y) = b"), loc(src, "y }")], "{}", result[4]);
}

#[test]
fn outline_tokens_and_lint_of_a_large_file_stay_linear() {
    // Each reply used to scan the text from its start per position and all
    // declarations per token, so a file of this size took minutes in a
    // debug build (ADR 0213).
    let n = 600;
    let mut src = String::new();
    for i in 0..n {
        src.push_str(&format!(
            "struct S{i} {{ a: Int, b: String }}\nenum E{i} {{ A(Int), B(String), C }}\nfn f{i}(s: S{i}, e: E{i}) -> Int {{\n  let unused{i} = 1\n  match e {{\n    E{i}.A(n) => n + s.a,\n    E{i}.B(t) => t.len() + s.b.len(),\n    E{i}.C => 0,\n  }}\n}}\n"
        ));
    }
    src.push_str(
        "fn main() effects { Console } {\n  println(f0(S0 { a: 1, b: \"x\" }, E0.C))\n}\n",
    );
    let start = std::time::Instant::now();
    let result = editor_session(
        &src,
        false,
        vec![
            ("textDocument/documentSymbol", json!({})),
            ("textDocument/semanticTokens/full", json!({})),
            (
                "textDocument/codeAction",
                json!({"range":{"start":{"line":0,"character":0},"end":{"line":10 * n,"character":0}},"context":{"diagnostics":[]}}),
            ),
            ("textDocument/hover", json!({"position":loc(&src,"s.a,")})),
        ],
    );
    let elapsed = start.elapsed();
    // Three symbols per item, plus main.
    assert_eq!(result[1].as_array().unwrap().len(), 3 * n + 1);
    let last = &result[1][3 * n - 1];
    assert_eq!(last["name"], format!("f{}", n - 1));
    assert_eq!(last["range"]["start"]["line"], 10 * n - 8);
    // Five integers per token.
    assert!(result[2]["data"].as_array().unwrap().len() > 5 * 20 * n);
    let fixes = result[3].as_array().unwrap();
    assert!(
        fixes
            .iter()
            .any(|a| a["title"] == format!("Prefix 'unused{}' with _", n - 1)),
        "{fixes:?}"
    );
    assert_eq!(result[4]["contents"]["value"], "s: S0");
    assert!(elapsed.as_secs() < 20, "took {elapsed:?}");
}

/// The adapters around the frozen front end rewrite `_` parameters, imported
/// types and imported effects, which moves everything behind them. Positions
/// that the editor sees must stay those of the text it sent.
#[test]
fn rewritten_names_do_not_move_positions() {
    let src = "fn f(_: Int, _: Int, x: Int) -> Int { x }\n";
    let param = loc(src, "x: Int");
    let body = loc_at(src, "{ x }", 2);
    let ignored = loc_at(src, ", _", 2);
    let span = |at: &Value, n: u64| {
        let mut end = at.clone();
        end["character"] = json!(at["character"].as_u64().unwrap() + n);
        json!({"start":at,"end":end})
    };
    let rename = |at: &Value| {
        (
            "textDocument/rename",
            json!({"position":at,"newName":"value"}),
        )
    };
    let result = editor_session(
        src,
        false,
        vec![
            ("textDocument/definition", json!({"position":body})),
            ("textDocument/hover", json!({"position":body})),
            ("textDocument/hover", json!({"position":param})),
            ("textDocument/prepareRename", json!({"position":body})),
            rename(&body),
            rename(&param),
            (
                "textDocument/references",
                json!({"position":param,"context":{"includeDeclaration":true}}),
            ),
            // `_` has no name in the source, though the adapter gives it one.
            rename(&ignored),
            ("textDocument/prepareRename", json!({"position":ignored})),
        ],
    );
    assert_eq!(result[1]["range"], span(&param, 1));
    assert_eq!(result[2]["contents"]["value"], "x: Int");
    assert_eq!(result[3]["contents"]["value"], "x: Int");
    assert_eq!(result[4]["range"], span(&body, 1));
    assert_eq!(result[4]["placeholder"], "x");
    for renamed in &result[5..=6] {
        let changes = renamed["changes"].as_object().unwrap();
        let mut edits = changes.values().next().unwrap().as_array().unwrap().clone();
        edits.sort_by_key(|e| e["range"]["start"]["character"].as_u64());
        assert_eq!(
            edits,
            [&param, &body].map(|at| json!({"range":span(at, 1),"newText":"value"}))
        );
    }
    let found: Vec<_> = result[7]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["range"].clone())
        .collect();
    assert_eq!(found, [span(&param, 1), span(&body, 1)]);
    for refused in &result[8..=9] {
        assert!(
            refused["error"].is_object() || refused.is_null(),
            "{refused}"
        );
        assert!(!refused.to_string().contains("_ignored"), "{refused}");
    }
}

#[test]
fn imported_names_keep_positions_in_every_answer() {
    let dir = tempfile::tempdir().unwrap();
    let uri = |name: &str| {
        Url::from_file_path(dir.path().join(name))
            .unwrap()
            .to_string()
    };
    let geo_text = "pub struct Cell { pub n: Int }\nimpl Cell { pub fn new(n: Int) -> Cell { Cell { n } } }\npub effect Ask(x: Int) -> Int\n";
    std::fs::write(dir.path().join("geo.shiki"), geo_text).unwrap();
    let (main, geo) = (uri("main.shiki"), uri("geo.shiki"));
    let src = "import geo.{Cell, Ask}\nfn f(_: Int, _: Int) -> Int effects { Ask } { let c = Cell.new(1); let size = c.n; size }\n";
    let wrong = src.replace("size }", "size + nope }");
    let ugly = "import geo.{Ask}\nfn f()->Int effects { Ask } {\n1+2\n}\n";
    let pretty = "import geo.{Ask}\nfn f() -> Int effects { Ask } {\n  1 + 2\n}\n";
    let (other, broken) = (uri("ugly.shiki"), uri("wrong.shiki"));
    let at = |needle: &str| json!({"textDocument":{"uri":main},"position":loc(src,needle)});
    let responses = session(vec![
        json!({"id":1,"method":"initialize","params":{}}),
        json!({"method":"textDocument/didOpen","params":{"textDocument":{"uri":main,"text":src,"version":1}}}),
        json!({"method":"textDocument/didOpen","params":{"textDocument":{"uri":other,"text":ugly,"version":1}}}),
        json!({"method":"textDocument/didOpen","params":{"textDocument":{"uri":broken,"text":wrong,"version":1}}}),
        json!({"id":2,"method":"textDocument/definition","params":at("new(1)")}),
        json!({"id":3,"method":"textDocument/definition","params":at("size }")}),
        json!({"id":4,"method":"textDocument/hover","params":at("size }")}),
        json!({"id":5,"method":"textDocument/documentSymbol","params":{"textDocument":{"uri":main}}}),
        json!({"id":6,"method":"textDocument/formatting","params":{"textDocument":{"uri":other},"options":{"tabSize":2,"insertSpaces":true}}}),
        json!({"id":8,"method":"shutdown","params":null}),
        json!({"method":"exit"}),
    ]);
    let result = |id: i32| responses.iter().find(|r| r["id"] == id).unwrap()["result"].clone();
    let place = |uri: &str, text: &str, needle: &str, n: u64| json!({"uri":uri,"range":{"start":loc(text,needle),"end":loc_at(text,needle,n)}});
    assert_eq!(result(2), place(&geo, geo_text, "new(n", 3));
    assert_eq!(result(3), place(&main, src, "size =", 4));
    assert_eq!(result(4)["contents"]["value"], "size: Int");
    // The range of `f` ends where its line does.
    let symbols = result(5);
    assert_eq!(symbols[0]["name"], "f", "{symbols}");
    assert_eq!(
        symbols[0]["selectionRange"]["start"],
        loc_at(src, "fn f", 3)
    );
    assert_eq!(symbols[0]["range"]["end"], loc_at(src, "size }", 6));
    let edits = result(6);
    assert_eq!(edits[0]["newText"], pretty, "{edits}");
    let report = |uri: &str| {
        let found = responses.iter().find(|r| r["params"]["uri"] == uri);
        errors(found.unwrap())
    };
    assert_eq!(report(&main), Vec::<Value>::new());
    let found = report(&broken);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0]["code"], "SHK-N001");
    assert_eq!(
        found[0]["range"],
        json!({"start":loc(&wrong,"nope"),"end":loc_at(&wrong,"nope",4)})
    );
}

fn session_with_env(messages: Vec<Value>, envs: &[(&str, &std::path::Path)]) -> Vec<Value> {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_shiki"));
    cmd.args(["lsp", "--stdio"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped());
    for (k, v) in envs {
        cmd.env(k, v);
    }
    // The test binary selector is distinct from the CLI selector. Replay
    // each editor interaction to completion before sending a newer version
    // (which intentionally cancels obsolete worker requests).
    if let Some(binary) = std::env::var_os("SHIKI_TEST_STAGE2") {
        cmd.env("SHIKI_STAGE2_BIN", binary)
            .env_remove("SHIKI_FRONTEND");
    }
    let mut child = cmd.spawn().unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        while let Some(msg) = Message::read(&mut stdout).unwrap() {
            if tx.send(serde_json::to_value(msg).unwrap()).is_err() {
                break;
            }
        }
    });
    let mut answers = vec![];
    let mut versions = std::collections::HashMap::new();
    for mut msg in messages {
        msg["jsonrpc"] = json!("2.0");
        let body = msg.to_string();
        write!(stdin, "Content-Length: {}\r\n\r\n{}", body.len(), body).unwrap();
        let doc = &msg["params"]["textDocument"];
        let uri = doc["uri"].as_str().unwrap_or_default();
        let version = doc["version"].as_i64().unwrap_or_default();
        let report = match msg["method"].as_str().unwrap() {
            "textDocument/didOpen" => {
                versions.insert(uri.to_owned(), version);
                true
            }
            "textDocument/didChange" if versions.get(uri).is_some_and(|v| *v < version) => {
                versions.insert(uri.to_owned(), version);
                true
            }
            "textDocument/didClose" => versions.remove(uri).is_some(),
            "textDocument/didSave" => versions.contains_key(uri),
            _ => false,
        };
        if report || msg.get("id").is_some() {
            loop {
                let reply = rx
                    .recv_timeout(std::time::Duration::from_secs(30))
                    .unwrap_or_else(|error| {
                        let _ = child.kill();
                        let _ = child.wait();
                        panic!("waiting for {}: {error}", msg["method"]);
                    });
                let done = if report {
                    reply["params"]["uri"] == uri
                        && (reply["params"]["version"].is_null()
                            || versions
                                .get(uri)
                                .is_some_and(|v| reply["params"]["version"] == *v))
                } else {
                    reply["id"] == msg["id"]
                };
                answers.push(reply);
                if done {
                    break;
                }
            }
        }
    }
    drop(stdin);
    answers.extend(rx);
    assert!(child.wait().unwrap().success());
    answers
}

fn set_old_mtime(path: &std::path::Path) -> std::time::SystemTime {
    let old = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_577_836_800);
    std::fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(old)
        .unwrap();
    std::fs::metadata(path).unwrap().modified().unwrap()
}

fn make_writable(path: &std::path::Path) {
    let mut perms = path.metadata().unwrap().permissions();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        perms.set_mode(perms.mode() | 0o200);
    }
    #[cfg(not(unix))]
    {
        #[expect(
            clippy::permissions_set_readonly_false,
            reason = "non-Unix read-only attribute"
        )]
        perms.set_readonly(false);
    }
    std::fs::set_permissions(path, perms).unwrap();
}

fn backdate_tree(root: &std::path::Path) {
    if !root.exists() {
        return;
    }
    let old = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_577_836_800);
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            let meta = path.symlink_metadata().unwrap();
            if meta.is_dir() {
                stack.push(path);
            } else if meta.is_file() {
                // Temporarily make owner-writable if git created read-only pack/object files (0444).
                let orig_perms = meta.permissions();
                if orig_perms.readonly() {
                    make_writable(&path);
                }
                std::fs::File::options()
                    .write(true)
                    .open(&path)
                    .unwrap()
                    .set_modified(old)
                    .unwrap();
                if orig_perms.readonly() {
                    std::fs::set_permissions(&path, orig_perms).unwrap();
                }
            }
        }
    }
}

type TreeSnapshot =
    std::collections::BTreeMap<std::path::PathBuf, (Option<Vec<u8>>, std::time::SystemTime)>;

fn snapshot_tree(root: &std::path::Path) -> TreeSnapshot {
    let mut out = TreeSnapshot::new();
    if !root.exists() {
        return out;
    }
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            let rel = path.strip_prefix(root).unwrap().to_path_buf();
            let meta = path.symlink_metadata().unwrap();
            let mtime = meta.modified().unwrap();
            if meta.is_dir() {
                out.insert(rel, (None, mtime));
                stack.push(path);
            } else {
                let bytes = std::fs::read(&path).unwrap();
                out.insert(rel, (Some(bytes), mtime));
            }
        }
    }
    out
}

fn assert_clean_diagnostics(responses: &[Value], uri: &str, expected_min: usize) {
    let reports: Vec<_> = responses
        .iter()
        .filter(|r| r["method"] == "textDocument/publishDiagnostics" && r["params"]["uri"] == uri)
        .collect();
    assert!(
        reports.len() >= expected_min,
        "expected at least {expected_min} publishDiagnostics notification(s) for {uri}, got {}",
        reports.len()
    );
    for report in reports {
        assert_eq!(errors(report), Vec::<Value>::new(), "{report}");
    }
}

fn error_diagnostics(responses: &[Value], uri: &str) -> Vec<Value> {
    let reports: Vec<_> = responses
        .iter()
        .filter(|r| r["method"] == "textDocument/publishDiagnostics" && r["params"]["uri"] == uri)
        .collect();
    assert!(
        !reports.is_empty(),
        "expected publishDiagnostics notification for {uri}"
    );
    errors(reports[0])
}

struct LoopbackGuard {
    addr: std::net::SocketAddr,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    connected: std::sync::Arc<std::sync::atomic::AtomicBool>,
    handle: Option<std::thread::JoinHandle<std::net::TcpListener>>,
}

impl LoopbackGuard {
    fn start() -> Self {
        use std::sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        };
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let addr = listener.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let connected = Arc::new(AtomicBool::new(false));
        let stop_c = Arc::clone(&stop);
        let conn_c = Arc::clone(&connected);
        let handle = std::thread::spawn(move || {
            while !stop_c.load(Ordering::Relaxed) {
                while listener.accept().is_ok() {
                    conn_c.store(true, Ordering::SeqCst);
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            while listener.accept().is_ok() {
                conn_c.store(true, Ordering::SeqCst);
            }
            listener
        });
        Self {
            addr,
            stop,
            connected,
            handle: Some(handle),
        }
    }

    fn assert_zero_connections(mut self) {
        use std::sync::atomic::Ordering;
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let listener = handle.join().unwrap();
            while listener.accept().is_ok() {
                self.connected.store(true, Ordering::SeqCst);
            }
        }
        assert!(
            !self.connected.load(Ordering::SeqCst),
            "LSP attempted network I/O"
        );
    }
}

fn run_git_fixture(cwd: &std::path::Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(args)
        .current_dir(cwd)
        .env("GIT_AUTHOR_NAME", "Test")
        .env("GIT_AUTHOR_EMAIL", "test@example.com")
        .env("GIT_COMMITTER_NAME", "Test")
        .env("GIT_COMMITTER_EMAIL", "test@example.com")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

#[test]
fn lsp_never_rewrites_lockfile_on_open_change_save_with_stale_path_or_manifest() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for args in [&["new", "lib", "--lib"][..], &["new", "app"]] {
        assert!(
            Command::new(env!("CARGO_BIN_EXE_shiki"))
                .args(args)
                .current_dir(root)
                .status()
                .unwrap()
                .success()
        );
    }
    let app = root.join("app");
    assert!(
        Command::new(env!("CARGO_BIN_EXE_shiki"))
            .args(["add", "plib", "--path", "../lib"])
            .current_dir(&app)
            .status()
            .unwrap()
            .success()
    );
    assert!(
        Command::new(env!("CARGO_BIN_EXE_shiki"))
            .args(["lock"])
            .current_dir(&app)
            .status()
            .unwrap()
            .success()
    );

    let lock_path = app.join("shiki.lock");
    let original_lock = std::fs::read(&lock_path).unwrap();

    // Edit the local path dependency so `app/shiki.lock` is stale for path deps.
    let lib_src = root.join("lib/src/lib.shiki");
    std::fs::write(
        &lib_src,
        "pub fn double(n: Int) -> Int { n * 2 }\npub fn triple(n: Int) -> Int { n * 3 }\n",
    )
    .unwrap();
    let old_mtime = set_old_mtime(&lock_path);

    let main_path = app.join("src/main.shiki");
    let src_v1 = "import plib\nfn main() {\n  let x = plib.triple(2)\n}\n";
    let src_v2 = "import plib\nfn main() {\n  let x = plib.double(2) + plib.triple(3)\n}\n";
    std::fs::write(&main_path, src_v1).unwrap();
    let main_uri = Url::from_file_path(&main_path).unwrap().to_string();

    let responses = session(vec![
        json!({"id":1,"method":"initialize","params":{}}),
        json!({"method":"initialized","params":{}}),
        json!({"method":"textDocument/didOpen","params":{"textDocument":{"uri":main_uri,"text":src_v1,"version":1}}}),
        json!({"id":2,"method":"textDocument/hover","params":{"textDocument":{"uri":main_uri},"position":loc(src_v1,"x =")}}),
        json!({"method":"textDocument/didChange","params":{"textDocument":{"uri":main_uri,"version":2},"contentChanges":[{"text":src_v2}]}}),
        json!({"method":"textDocument/didSave","params":{"textDocument":{"uri":main_uri}}}),
        json!({"id":3,"method":"textDocument/hover","params":{"textDocument":{"uri":main_uri},"position":loc(src_v2,"x =")}}),
        json!({"id":4,"method":"shutdown","params":null}),
        json!({"method":"exit"}),
    ]);

    let result = |id: i32| &responses.iter().find(|r| r["id"] == id).unwrap()["result"];
    assert_eq!(result(2)["contents"]["value"], "x: Int");
    assert_eq!(result(3)["contents"]["value"], "x: Int");
    assert_clean_diagnostics(&responses, &main_uri, 3);

    // Both exact bytes AND older mtime of shiki.lock must be completely unchanged.
    assert_eq!(std::fs::read(&lock_path).unwrap(), original_lock);
    assert_eq!(
        std::fs::metadata(&lock_path).unwrap().modified().unwrap(),
        old_mtime
    );

    // Existing CLI `--locked` still detects the stale lockfile (proving LSP did not rewrite it).
    let locked_check = Command::new(env!("CARGO_BIN_EXE_shiki"))
        .args(["check", "--locked"])
        .current_dir(&app)
        .output()
        .unwrap();
    assert!(!locked_check.status.success());
    assert!(
        String::from_utf8_lossy(&locked_check.stderr).contains("run shiki lock"),
        "{}",
        String::from_utf8_lossy(&locked_check.stderr)
    );

    // Now make root `shiki.toml` stale against `shiki.lock`: LSP must report SHK-I004
    // cleanly without touching `shiki.lock`.
    let manifest_path = app.join("shiki.toml");
    let mut manifest = std::fs::read_to_string(&manifest_path).unwrap();
    manifest.push_str("# edited manifest\n");
    std::fs::write(&manifest_path, manifest).unwrap();
    let stale_responses = session(vec![
        json!({"id":1,"method":"initialize","params":{}}),
        json!({"method":"initialized","params":{}}),
        json!({"method":"textDocument/didOpen","params":{"textDocument":{"uri":main_uri,"text":src_v1,"version":1}}}),
        json!({"method":"textDocument/didChange","params":{"textDocument":{"uri":main_uri,"version":2},"contentChanges":[{"text":src_v2}]}}),
        json!({"method":"textDocument/didSave","params":{"textDocument":{"uri":main_uri}}}),
        json!({"id":2,"method":"shutdown","params":null}),
        json!({"method":"exit"}),
    ]);
    let errs = error_diagnostics(&stale_responses, &main_uri);
    assert!(!errs.is_empty(), "expected stale lock diagnostic");
    assert_eq!(errs[0]["code"], "SHK-I004");
    assert!(
        errs[0]["message"]
            .as_str()
            .unwrap()
            .contains("run shiki lock"),
        "{errs:?}"
    );
    assert_eq!(std::fs::read(&lock_path).unwrap(), original_lock);
    assert_eq!(
        std::fs::metadata(&lock_path).unwrap().modified().unwrap(),
        old_mtime
    );
}

#[test]
fn lsp_analyzes_package_with_transitive_path_deps_without_creating_lockfile() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for args in [
        &["new", "leaf", "--lib"][..],
        &["new", "mid", "--lib"],
        &["new", "app"],
    ] {
        assert!(
            Command::new(env!("CARGO_BIN_EXE_shiki"))
                .args(args)
                .current_dir(root)
                .status()
                .unwrap()
                .success()
        );
    }
    let mid = root.join("mid");
    let app = root.join("app");
    assert!(
        Command::new(env!("CARGO_BIN_EXE_shiki"))
            .args(["add", "leaf", "--path", "../leaf"])
            .current_dir(&mid)
            .status()
            .unwrap()
            .success()
    );
    std::fs::write(
        mid.join("src/lib.shiki"),
        "import leaf\npub fn quad(n: Int) -> Int { leaf.double(leaf.double(n)) }\n",
    )
    .unwrap();
    assert!(
        Command::new(env!("CARGO_BIN_EXE_shiki"))
            .args(["add", "mid", "--path", "../mid"])
            .current_dir(&app)
            .status()
            .unwrap()
            .success()
    );
    assert!(!app.join("shiki.lock").exists());

    let main_path = app.join("src/main.shiki");
    let mid_path = mid.join("src/lib.shiki");
    let src = "import mid\nfn main() {\n  let x = mid.quad(21)\n}\n";
    std::fs::write(&main_path, src).unwrap();
    let main_uri = Url::from_file_path(&main_path).unwrap().to_string();
    let mid_uri = Url::from_file_path(mid_path.canonicalize().unwrap())
        .unwrap()
        .to_string();

    let responses = session(vec![
        json!({"id":1,"method":"initialize","params":{}}),
        json!({"method":"initialized","params":{}}),
        json!({"method":"textDocument/didOpen","params":{"textDocument":{"uri":main_uri,"text":src,"version":1}}}),
        json!({"id":2,"method":"textDocument/hover","params":{"textDocument":{"uri":main_uri},"position":loc(src,"x =")}}),
        json!({"id":3,"method":"textDocument/definition","params":{"textDocument":{"uri":main_uri},"position":loc(src,"quad")}}),
        json!({"id":4,"method":"textDocument/completion","params":{"textDocument":{"uri":main_uri},"position":loc(src,"quad")}}),
        json!({"method":"textDocument/didChange","params":{"textDocument":{"uri":main_uri,"version":2},"contentChanges":[{"text":"import mid\nfn main() {\n  let y = mid.quad(10)\n}\n"}]}}),
        json!({"method":"textDocument/didSave","params":{"textDocument":{"uri":main_uri}}}),
        json!({"id":5,"method":"shutdown","params":null}),
        json!({"method":"exit"}),
    ]);

    let result = |id: i32| &responses.iter().find(|r| r["id"] == id).unwrap()["result"];
    assert_eq!(result(2)["contents"]["value"], "x: Int");
    assert_eq!(result(3)["uri"], mid_uri);
    assert!(
        result(4)
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["label"] == "quad"),
        "{}",
        result(4)
    );
    assert_clean_diagnostics(&responses, &main_uri, 3);
    for pkg in ["app", "mid", "leaf"] {
        assert!(!root.join(pkg).join("shiki.lock").exists());
        assert!(!root.join(pkg).join(".shiki").exists());
    }
}

/// The build cache refuses directories that others can write, which a umask of
/// 0002 makes. A test that expects no writes must not pass for that reason.
fn make_private(dir: &std::path::Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    #[cfg(not(unix))]
    let _ = dir;
}

#[test]
fn lsp_never_creates_or_writes_the_build_cache() {
    // Only the digest of a binary older than two seconds is worth saving.
    let binary = std::fs::metadata(env!("CARGO_BIN_EXE_shiki")).unwrap();
    let age = binary.modified().unwrap().elapsed().unwrap_or_default();
    std::thread::sleep(std::time::Duration::from_millis(2500).saturating_sub(age));

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let path = root.join("main.shiki");
    let src = "fn main() effects { Console } {\n  let x = 1\n  println(x)\n}\n";
    std::fs::write(&path, src).unwrap();
    let uri = Url::from_file_path(&path).unwrap().to_string();
    // No cache at all, an empty one, and one that a build has created.
    for dirs in [&[][..], &["cache"], &["cache", "cache/stage2-v1"]] {
        for dir in dirs {
            let dir = root.join(dir);
            if !dir.exists() {
                std::fs::create_dir(&dir).unwrap();
            }
            make_private(&dir);
        }
        // A build would remove these entries, since they are above the limit
        // below, and a crashed one's temporary file (#1136).
        if dirs.len() == 2 {
            let entries = root.join("cache/stage2-v1");
            for name in ["a".repeat(64), "b".repeat(64), ".tmpOld".to_owned()] {
                std::fs::write(entries.join(name), vec![0; 4096]).unwrap();
            }
            backdate_tree(&entries);
        }
        let before = snapshot_tree(&root);
        let responses = session_with_env(
            vec![
                json!({"id":1,"method":"initialize","params":{}}),
                json!({"method":"initialized","params":{}}),
                json!({"method":"textDocument/didOpen","params":{"textDocument":{"uri":uri,"text":src,"version":1}}}),
                json!({"method":"textDocument/didChange","params":{"textDocument":{"uri":uri,"version":2},"contentChanges":[{"text":src.replace('1', "2")}]}}),
                json!({"method":"textDocument/didSave","params":{"textDocument":{"uri":uri}}}),
                json!({"id":2,"method":"textDocument/formatting","params":{"textDocument":{"uri":uri},"options":{"tabSize":2,"insertSpaces":true}}}),
                json!({"id":3,"method":"shutdown","params":null}),
                json!({"method":"exit"}),
            ],
            &[
                ("SHIKI_CACHE_DIR", &root.join("cache")),
                ("SHIKI_CACHE_MAX_SIZE", std::path::Path::new("4096")),
            ],
        );
        assert_eq!(error_diagnostics(&responses, &uri), [] as [Value; 0]);
        assert_eq!(snapshot_tree(&root), before, "{dirs:?}");
    }
}

#[test]
fn lsp_never_accesses_network_or_mutates_cache_for_uncached_dependencies() {
    use sha2::{Digest, Sha256};

    let guard = LoopbackGuard::start();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let empty_cache = root.join("empty-cache");
    std::fs::create_dir_all(&empty_cache).unwrap();
    make_private(&empty_cache);

    // Case 1: Package WITH shiki.lock pinning an uncached HTTP Git dependency.
    let app_locked = root.join("app_locked");
    std::fs::create_dir_all(app_locked.join("src")).unwrap();
    let git_url = format!("http://{}/owner/repo", guard.addr);
    let manifest_text = format!(
        "[package]\nname = \"app_locked\"\nversion = \"0.1.0\"\nedition = \"2026\"\n\n[dependencies]\nrem = {{ git = \"{git_url}\", tag = \"v1.0.0\" }}\n"
    );
    std::fs::write(app_locked.join("shiki.toml"), &manifest_text).unwrap();
    let manifest_sha = format!("{:x}", Sha256::digest(manifest_text.as_bytes()));
    let lock_json = json!({
        "schemaVersion": 1,
        "abiVersion": 4,
        "packages": [
            {
                "name": "app_locked",
                "version": "0.1.0",
                "source": "root",
                "sha256": manifest_sha,
                "license": null,
                "effects": [],
                "dependencies": { "rem": 1 }
            },
            {
                "name": "repo",
                "version": "1.0.0",
                "source": "git",
                "sha256": "1111111111111111111111111111111111111111111111111111111111111111",
                "git": git_url,
                "rev": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                "tag": "v1.0.0",
                "license": null,
                "effects": [],
                "dependencies": {}
            }
        ]
    });
    let lock_path = app_locked.join("shiki.lock");
    std::fs::write(&lock_path, serde_json::to_vec_pretty(&lock_json).unwrap()).unwrap();
    let original_lock = std::fs::read(&lock_path).unwrap();
    let old_mtime = set_old_mtime(&lock_path);

    let main_path = app_locked.join("src/main.shiki");
    let src = "import rem\nfn main() { let _ = rem.val() }\n";
    std::fs::write(&main_path, src).unwrap();
    let main_uri = Url::from_file_path(&main_path).unwrap().to_string();

    let responses = session_with_env(
        vec![
            json!({"id":1,"method":"initialize","params":{}}),
            json!({"method":"initialized","params":{}}),
            json!({"method":"textDocument/didOpen","params":{"textDocument":{"uri":main_uri,"text":src,"version":1}}}),
            json!({"method":"textDocument/didChange","params":{"textDocument":{"uri":main_uri,"version":2},"contentChanges":[{"text":"import rem\nfn main() { let x = rem.val() }\n"}]}}),
            json!({"method":"textDocument/didSave","params":{"textDocument":{"uri":main_uri}}}),
            json!({"id":2,"method":"textDocument/hover","params":{"textDocument":{"uri":main_uri},"position":{"line":1,"character":16}}}),
            json!({"id":3,"method":"shutdown","params":null}),
            json!({"method":"exit"}),
        ],
        &[("SHIKI_CACHE_DIR", &empty_cache)],
    );
    let errs = error_diagnostics(&responses, &main_uri);
    assert!(!errs.is_empty(), "expected uncached git diagnostic");
    assert_eq!(errs[0]["code"], "SHK-I004");
    let msg = errs[0]["message"].as_str().unwrap();
    assert!(msg.contains("not cached locally"), "{msg}");
    assert!(msg.contains("read-only analysis"), "{msg}");
    assert_eq!(std::fs::read(&lock_path).unwrap(), original_lock);
    assert_eq!(
        std::fs::metadata(&lock_path).unwrap().modified().unwrap(),
        old_mtime
    );
    assert_eq!(std::fs::read_dir(&empty_cache).unwrap().count(), 0);

    // Case 2: Package WITHOUT shiki.lock referencing a floating Git branch.
    let app_unlocked = root.join("app_unlocked");
    std::fs::create_dir_all(app_unlocked.join("src")).unwrap();
    std::fs::write(
        app_unlocked.join("shiki.toml"),
        format!(
            "[package]\nname = \"app_unlocked\"\nversion = \"0.1.0\"\nedition = \"2026\"\n\n[dependencies]\nrem = {{ git = \"{git_url}\", branch = \"main\" }}\n"
        ),
    )
    .unwrap();
    let main2 = app_unlocked.join("src/main.shiki");
    std::fs::write(&main2, src).unwrap();
    let main2_uri = Url::from_file_path(&main2).unwrap().to_string();

    let responses2 = session_with_env(
        vec![
            json!({"id":1,"method":"initialize","params":{}}),
            json!({"method":"initialized","params":{}}),
            json!({"method":"textDocument/didOpen","params":{"textDocument":{"uri":main2_uri,"text":src,"version":1}}}),
            json!({"method":"textDocument/didSave","params":{"textDocument":{"uri":main2_uri}}}),
            json!({"id":2,"method":"shutdown","params":null}),
            json!({"method":"exit"}),
        ],
        &[("SHIKI_CACHE_DIR", &empty_cache)],
    );
    let errs2 = error_diagnostics(&responses2, &main2_uri);
    assert!(!errs2.is_empty());
    assert_eq!(errs2[0]["code"], "SHK-I004");
    assert!(
        errs2[0]["message"]
            .as_str()
            .unwrap()
            .contains("cannot be uniquely identified without shiki.lock"),
        "{errs2:?}"
    );
    assert!(!app_unlocked.join("shiki.lock").exists());
    assert_eq!(std::fs::read_dir(&empty_cache).unwrap().count(), 0);

    // Case 3: Stale path dependency (alphabetically first) + uncached pinned Git dependency
    // (alphabetically second) must propagate the specific missing-cache diagnostic!
    let stale_lib = root.join("a_stale_lib");
    std::fs::create_dir_all(stale_lib.join("src")).unwrap();
    let stale_lib_manifest =
        "[package]\nname = \"a_stale_lib\"\nversion = \"0.1.0\"\nedition = \"2026\"\n";
    std::fs::write(stale_lib.join("shiki.toml"), stale_lib_manifest).unwrap();
    std::fs::write(
        stale_lib.join("src/lib.shiki"),
        "pub fn one() -> Int { 1 }\n",
    )
    .unwrap();

    let app_mixed = root.join("app_mixed");
    std::fs::create_dir_all(app_mixed.join("src")).unwrap();
    let mixed_manifest = format!(
        "[package]\nname = \"app_mixed\"\nversion = \"0.1.0\"\nedition = \"2026\"\n\n[dependencies]\na_lib = {{ path = \"../a_stale_lib\" }}\nz_git = {{ git = \"{git_url}\", tag = \"v1.0.0\" }}\n"
    );
    std::fs::write(app_mixed.join("shiki.toml"), &mixed_manifest).unwrap();
    let mixed_manifest_sha = format!("{:x}", Sha256::digest(mixed_manifest.as_bytes()));
    let mixed_lock_json = json!({
        "schemaVersion": 1,
        "abiVersion": 4,
        "packages": [
            {
                "name": "app_mixed",
                "version": "0.1.0",
                "source": "root",
                "sha256": mixed_manifest_sha,
                "license": null,
                "effects": [],
                "dependencies": { "a_lib": 1, "z_git": 2 }
            },
            {
                "name": "a_stale_lib",
                "version": "0.1.0",
                "source": "path",
                "sha256": "0000000000000000000000000000000000000000000000000000000000000000",
                "license": null,
                "effects": [],
                "dependencies": {}
            },
            {
                "name": "repo",
                "version": "1.0.0",
                "source": "git",
                "sha256": "1111111111111111111111111111111111111111111111111111111111111111",
                "git": git_url,
                "rev": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                "tag": "v1.0.0",
                "license": null,
                "effects": [],
                "dependencies": {}
            }
        ]
    });
    let mixed_lock_path = app_mixed.join("shiki.lock");
    std::fs::write(
        &mixed_lock_path,
        serde_json::to_vec_pretty(&mixed_lock_json).unwrap(),
    )
    .unwrap();
    let mixed_lock_bytes = std::fs::read(&mixed_lock_path).unwrap();
    let mixed_lock_mtime = set_old_mtime(&mixed_lock_path);
    let mixed_main = app_mixed.join("src/main.shiki");
    let mixed_src = "import a_lib\nimport z_git\nfn main() { let _ = a_lib.one() + z_git.val() }\n";
    std::fs::write(&mixed_main, mixed_src).unwrap();
    let mixed_uri = Url::from_file_path(&mixed_main).unwrap().to_string();

    let mixed_resp = session_with_env(
        vec![
            json!({"id":1,"method":"initialize","params":{}}),
            json!({"method":"initialized","params":{}}),
            json!({"method":"textDocument/didOpen","params":{"textDocument":{"uri":mixed_uri,"text":mixed_src,"version":1}}}),
            json!({"method":"textDocument/didSave","params":{"textDocument":{"uri":mixed_uri}}}),
            json!({"id":2,"method":"shutdown","params":null}),
            json!({"method":"exit"}),
        ],
        &[("SHIKI_CACHE_DIR", &empty_cache)],
    );
    let mixed_errs = error_diagnostics(&mixed_resp, &mixed_uri);
    assert!(!mixed_errs.is_empty());
    assert_eq!(mixed_errs[0]["code"], "SHK-I004");
    assert!(
        mixed_errs[0]["message"]
            .as_str()
            .unwrap()
            .contains("not cached locally"),
        "expected specific missing-cache error, got: {mixed_errs:?}"
    );
    assert_eq!(std::fs::read(&mixed_lock_path).unwrap(), mixed_lock_bytes);
    assert_eq!(
        std::fs::metadata(&mixed_lock_path)
            .unwrap()
            .modified()
            .unwrap(),
        mixed_lock_mtime
    );
    assert_eq!(std::fs::read_dir(&empty_cache).unwrap().count(), 0);

    // Join & drain the TCP listener thread BEFORE asserting zero network connections!
    guard.assert_zero_connections();

    // Case 4: Real local file:// Git repo — cached (bundle & mirror-only), lockless cached,
    // and uncached (refusing fetch even from reachable local file:// repo).
    let bare = root.join("dep.git");
    let work = root.join("dep_work");
    std::fs::create_dir_all(&bare).unwrap();
    std::fs::create_dir_all(work.join("src")).unwrap();
    run_git_fixture(&bare, &["init", "--bare", "-q"]);
    run_git_fixture(&work, &["init", "-q"]);
    std::fs::write(
        work.join("shiki.toml"),
        "[package]\nname = \"dep\"\nversion = \"1.0.0\"\nedition = \"2026\"\n",
    )
    .unwrap();
    std::fs::write(
        work.join("src/lib.shiki"),
        "pub fn answer() -> Int { 42 }\n",
    )
    .unwrap();
    run_git_fixture(&work, &["add", "."]);
    run_git_fixture(&work, &["commit", "-q", "-m", "v1"]);
    let dep_commit = run_git_fixture(&work, &["rev-parse", "HEAD"]);
    run_git_fixture(&work, &["tag", "-a", "v1.0.0", "-m", "v1"]);
    let bare_url = Url::from_file_path(&bare).unwrap().to_string();
    run_git_fixture(
        &work,
        &["push", "-q", &bare_url, "HEAD:refs/heads/main", "--tags"],
    );

    let populated_cache = root.join("populated-cache");
    assert!(
        Command::new(env!("CARGO_BIN_EXE_shiki"))
            .args(["new", "gitapp"])
            .env("SHIKI_CACHE_DIR", &populated_cache)
            .current_dir(root)
            .status()
            .unwrap()
            .success()
    );
    let gitapp = root.join("gitapp");
    assert!(
        Command::new(env!("CARGO_BIN_EXE_shiki"))
            .args(["add", "dep", "--git", &bare_url, "--tag", "v1.0.0"])
            .env("SHIKI_CACHE_DIR", &populated_cache)
            .current_dir(&gitapp)
            .status()
            .unwrap()
            .success()
    );
    let git_lock = gitapp.join("shiki.lock");
    let git_lock_bytes = std::fs::read(&git_lock).unwrap();
    let git_lock_mtime = set_old_mtime(&git_lock);
    let git_main = gitapp.join("src/main.shiki");
    let git_src = "import dep\nfn main() {\n  let v = dep.answer()\n}\n";
    std::fs::write(&git_main, git_src).unwrap();
    let git_main_uri = Url::from_file_path(&git_main).unwrap().to_string();

    // 4a: Cached pinned Git dependency analyzes cleanly with zero writes to lockfile or cache.
    make_private(&populated_cache);
    backdate_tree(&populated_cache);
    let cache_before = snapshot_tree(&populated_cache);
    let cached_resp = session_with_env(
        vec![
            json!({"id":1,"method":"initialize","params":{}}),
            json!({"method":"initialized","params":{}}),
            json!({"method":"textDocument/didOpen","params":{"textDocument":{"uri":git_main_uri,"text":git_src,"version":1}}}),
            json!({"id":2,"method":"textDocument/hover","params":{"textDocument":{"uri":git_main_uri},"position":loc(git_src,"v =")}}),
            json!({"method":"textDocument/didSave","params":{"textDocument":{"uri":git_main_uri}}}),
            json!({"id":3,"method":"shutdown","params":null}),
            json!({"method":"exit"}),
        ],
        &[("SHIKI_CACHE_DIR", &populated_cache)],
    );
    let hover = &cached_resp.iter().find(|r| r["id"] == 2).unwrap()["result"];
    assert_eq!(hover["contents"]["value"], "v: Int");
    assert_clean_diagnostics(&cached_resp, &git_main_uri, 2);
    assert_eq!(std::fs::read(&git_lock).unwrap(), git_lock_bytes);
    assert_eq!(
        std::fs::metadata(&git_lock).unwrap().modified().unwrap(),
        git_lock_mtime
    );
    assert_eq!(snapshot_tree(&populated_cache), cache_before);

    // 4b: Mirror-only Git resolution (remove verified JSON bundle cache, keep only bare mirror).
    // Also set inherited GIT_TRACE to prove read-only git commands strip trace env vars.
    std::fs::remove_dir_all(populated_cache.join("git/bundles")).unwrap();
    backdate_tree(&populated_cache);
    let mirror_cache_before = snapshot_tree(&populated_cache);
    let trace_file = root.join("git-trace-should-not-exist.log");
    let mirror_resp = session_with_env(
        vec![
            json!({"id":1,"method":"initialize","params":{}}),
            json!({"method":"initialized","params":{}}),
            json!({"method":"textDocument/didOpen","params":{"textDocument":{"uri":git_main_uri,"text":git_src,"version":1}}}),
            json!({"id":2,"method":"textDocument/hover","params":{"textDocument":{"uri":git_main_uri},"position":loc(git_src,"v =")}}),
            json!({"method":"textDocument/didSave","params":{"textDocument":{"uri":git_main_uri}}}),
            json!({"id":3,"method":"shutdown","params":null}),
            json!({"method":"exit"}),
        ],
        &[
            ("SHIKI_CACHE_DIR", &populated_cache),
            ("GIT_TRACE", &trace_file),
            ("GIT_TRACE2", &trace_file),
            ("GIT_TRACE_REFS", &trace_file),
        ],
    );
    let mirror_hover = &mirror_resp.iter().find(|r| r["id"] == 2).unwrap()["result"];
    assert_eq!(mirror_hover["contents"]["value"], "v: Int");
    assert_clean_diagnostics(&mirror_resp, &git_main_uri, 2);
    assert!(!populated_cache.join("git/bundles").exists());
    assert!(!trace_file.exists(), "inherited GIT_TRACE* wrote a file");
    assert_eq!(snapshot_tree(&populated_cache), mirror_cache_before);
    assert_eq!(std::fs::read(&git_lock).unwrap(), git_lock_bytes);
    assert_eq!(
        std::fs::metadata(&git_lock).unwrap().modified().unwrap(),
        git_lock_mtime
    );

    // 4c: Lockless cached Git dependency (remove shiki.lock after cache was populated).
    // Both tag-based (already in gitapp/shiki.toml) and exact rev-based resolve read-only!
    std::fs::remove_file(&git_lock).unwrap();
    let lockless_tag_resp = session_with_env(
        vec![
            json!({"id":1,"method":"initialize","params":{}}),
            json!({"method":"initialized","params":{}}),
            json!({"method":"textDocument/didOpen","params":{"textDocument":{"uri":git_main_uri,"text":git_src,"version":1}}}),
            json!({"id":2,"method":"textDocument/hover","params":{"textDocument":{"uri":git_main_uri},"position":loc(git_src,"v =")}}),
            json!({"method":"textDocument/didSave","params":{"textDocument":{"uri":git_main_uri}}}),
            json!({"id":3,"method":"shutdown","params":null}),
            json!({"method":"exit"}),
        ],
        &[
            ("SHIKI_CACHE_DIR", &populated_cache),
            ("GIT_TRACE_REFS", &trace_file),
        ],
    );
    let tag_hover = &lockless_tag_resp.iter().find(|r| r["id"] == 2).unwrap()["result"];
    assert_eq!(tag_hover["contents"]["value"], "v: Int");
    assert_clean_diagnostics(&lockless_tag_resp, &git_main_uri, 2);
    assert!(!git_lock.exists());
    assert!(
        !trace_file.exists(),
        "inherited GIT_TRACE_REFS wrote a file"
    );
    assert_eq!(snapshot_tree(&populated_cache), mirror_cache_before);

    // Also verify lockless exact-rev Git resolution with zero writes.
    std::fs::write(
        gitapp.join("shiki.toml"),
        format!(
            "[package]\nname = \"gitapp\"\nversion = \"0.1.0\"\nedition = \"2026\"\n\n[dependencies]\ndep = {{ git = \"{bare_url}\", rev = \"{dep_commit}\" }}\n"
        ),
    )
    .unwrap();
    let lockless_rev_resp = session_with_env(
        vec![
            json!({"id":1,"method":"initialize","params":{}}),
            json!({"method":"initialized","params":{}}),
            json!({"method":"textDocument/didOpen","params":{"textDocument":{"uri":git_main_uri,"text":git_src,"version":1}}}),
            json!({"id":2,"method":"textDocument/hover","params":{"textDocument":{"uri":git_main_uri},"position":loc(git_src,"v =")}}),
            json!({"method":"textDocument/didSave","params":{"textDocument":{"uri":git_main_uri}}}),
            json!({"id":3,"method":"shutdown","params":null}),
            json!({"method":"exit"}),
        ],
        &[("SHIKI_CACHE_DIR", &populated_cache)],
    );
    let rev_hover = &lockless_rev_resp.iter().find(|r| r["id"] == 2).unwrap()["result"];
    assert_eq!(rev_hover["contents"]["value"], "v: Int");
    assert_clean_diagnostics(&lockless_rev_resp, &git_main_uri, 2);
    assert!(!git_lock.exists());
    assert_eq!(snapshot_tree(&populated_cache), mirror_cache_before);

    // Restore original shiki.toml + shiki.lock for 4d (uncached check).
    std::fs::write(
        gitapp.join("shiki.toml"),
        format!(
            "[package]\nname = \"gitapp\"\nversion = \"0.1.0\"\nedition = \"2026\"\n\n[dependencies]\ndep = {{ git = \"{bare_url}\", tag = \"v1.0.0\" }}\n"
        ),
    )
    .unwrap();
    std::fs::write(&git_lock, &git_lock_bytes).unwrap();
    let git_lock_mtime = set_old_mtime(&git_lock);

    // 4d: With empty cache, even a reachable local file:// bare repo must NOT be fetched by LSP.
    let uncached_resp = session_with_env(
        vec![
            json!({"id":1,"method":"initialize","params":{}}),
            json!({"method":"initialized","params":{}}),
            json!({"method":"textDocument/didOpen","params":{"textDocument":{"uri":git_main_uri,"text":git_src,"version":1}}}),
            json!({"method":"textDocument/didSave","params":{"textDocument":{"uri":git_main_uri}}}),
            json!({"id":2,"method":"shutdown","params":null}),
            json!({"method":"exit"}),
        ],
        &[("SHIKI_CACHE_DIR", &empty_cache)],
    );
    let uncached_errs = error_diagnostics(&uncached_resp, &git_main_uri);
    assert!(!uncached_errs.is_empty());
    assert_eq!(uncached_errs[0]["code"], "SHK-I004");
    assert!(
        uncached_errs[0]["message"]
            .as_str()
            .unwrap()
            .contains("not cached locally"),
        "{uncached_errs:?}"
    );
    assert_eq!(std::fs::read_dir(&empty_cache).unwrap().count(), 0);
    assert_eq!(std::fs::read(&git_lock).unwrap(), git_lock_bytes);
    assert_eq!(
        std::fs::metadata(&git_lock).unwrap().modified().unwrap(),
        git_lock_mtime
    );

    // Case 5: Incomplete / partial promisor bare mirror must fail cleanly with ZERO network
    // fetches and ZERO filesystem writes.
    let promisor_guard = LoopbackGuard::start();
    let promisor_url = format!("http://{}/owner/partial", promisor_guard.addr);
    let promisor_cache = root.join("promisor-cache");
    let promisor_repo_hash = format!("{:x}", Sha256::digest(promisor_url.as_bytes()));
    let promisor_bare = promisor_cache
        .join("git/repos")
        .join(format!("{promisor_repo_hash}.git"));
    std::fs::create_dir_all(promisor_bare.parent().unwrap()).unwrap();
    run_git_fixture(
        root,
        &[
            "clone",
            "--bare",
            "-q",
            &bare_url,
            promisor_bare.to_str().unwrap(),
        ],
    );
    // Unpack any packfiles into loose objects and delete the blob for `src/lib.shiki`
    // while configuring a promisor remote pointing at `promisor_guard`.
    let pack_dir = promisor_bare.join("objects/pack");
    if pack_dir.is_dir() {
        let mut packs = Vec::new();
        for entry in std::fs::read_dir(&pack_dir).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_some_and(|e| e == "pack") {
                packs.push(std::fs::read(&path).unwrap());
            }
        }
        for entry in std::fs::read_dir(&pack_dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_file() {
                make_writable(&path);
                std::fs::remove_file(&path).unwrap();
            }
        }
        for pack_bytes in packs {
            let mut child = Command::new("git")
                .arg("-C")
                .arg(&promisor_bare)
                .arg("unpack-objects")
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            child.stdin.take().unwrap().write_all(&pack_bytes).unwrap();
            let out = child.wait_with_output().unwrap();
            assert!(
                out.status.success(),
                "unpack-objects failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
    }
    let lib_blob_oid = run_git_fixture(
        &promisor_bare,
        &["rev-parse", &format!("{dep_commit}:src/lib.shiki")],
    );
    let blob_path = promisor_bare
        .join("objects")
        .join(&lib_blob_oid[..2])
        .join(&lib_blob_oid[2..]);
    make_writable(&blob_path);
    std::fs::remove_file(&blob_path).unwrap();

    run_git_fixture(
        &promisor_bare,
        &["config", "core.repositoryformatversion", "1"],
    );
    run_git_fixture(
        &promisor_bare,
        &["config", "extensions.partialClone", "origin"],
    );
    run_git_fixture(
        &promisor_bare,
        &["config", "remote.origin.url", &promisor_url],
    );
    run_git_fixture(
        &promisor_bare,
        &["config", "remote.origin.promisor", "true"],
    );

    let promisor_app = root.join("promisor_app");
    std::fs::create_dir_all(promisor_app.join("src")).unwrap();
    let promisor_manifest = format!(
        "[package]\nname = \"promisor_app\"\nversion = \"0.1.0\"\nedition = \"2026\"\n\n[dependencies]\ndep = {{ git = \"{promisor_url}\", rev = \"{dep_commit}\" }}\n"
    );
    std::fs::write(promisor_app.join("shiki.toml"), &promisor_manifest).unwrap();
    let promisor_main = promisor_app.join("src/main.shiki");
    std::fs::write(&promisor_main, git_src).unwrap();
    let promisor_main_uri = Url::from_file_path(&promisor_main).unwrap().to_string();

    backdate_tree(&promisor_cache);
    let promisor_cache_before = snapshot_tree(&promisor_cache);
    let promisor_trace = root.join("git-trace-promisor.log");
    let promisor_resp = session_with_env(
        vec![
            json!({"id":1,"method":"initialize","params":{}}),
            json!({"method":"initialized","params":{}}),
            json!({"method":"textDocument/didOpen","params":{"textDocument":{"uri":promisor_main_uri,"text":git_src,"version":1}}}),
            json!({"method":"textDocument/didSave","params":{"textDocument":{"uri":promisor_main_uri}}}),
            json!({"id":2,"method":"shutdown","params":null}),
            json!({"method":"exit"}),
        ],
        &[
            ("SHIKI_CACHE_DIR", &promisor_cache),
            ("GIT_TRACE", &promisor_trace),
        ],
    );
    promisor_guard.assert_zero_connections();
    let promisor_errs = error_diagnostics(&promisor_resp, &promisor_main_uri);
    assert!(!promisor_errs.is_empty());
    assert_eq!(promisor_errs[0]["code"], "SHK-I004");
    assert!(!promisor_trace.exists());
    assert!(!promisor_app.join("shiki.lock").exists());
    assert_eq!(snapshot_tree(&promisor_cache), promisor_cache_before);

    // Case 6: Registry dependency — cached (with lock AND lockless) succeeds with zero writes;
    // uncached must NOT recreate `.shiki/cache` even if SHIKI_REGISTRY is set.
    for args in [
        &["new", "regmath", "--lib"][..],
        &["new", "regapp"],
        &["publish", "regmath", "--registry", "regstore"],
    ] {
        assert!(
            Command::new(env!("CARGO_BIN_EXE_shiki"))
                .args(args)
                .current_dir(root)
                .status()
                .unwrap()
                .success()
        );
    }
    let regapp = root.join("regapp");
    let regstore = root.join("regstore");
    assert!(
        Command::new(env!("CARGO_BIN_EXE_shiki"))
            .args([
                "add",
                "regmath",
                "--version",
                "^0.1",
                "--registry",
                "../regstore"
            ])
            .current_dir(&regapp)
            .status()
            .unwrap()
            .success()
    );
    assert!(
        Command::new(env!("CARGO_BIN_EXE_shiki"))
            .args(["lock", "--registry", "../regstore"])
            .current_dir(&regapp)
            .status()
            .unwrap()
            .success()
    );
    let reg_lock = regapp.join("shiki.lock");
    let reg_lock_bytes = std::fs::read(&reg_lock).unwrap();
    let reg_lock_mtime = set_old_mtime(&reg_lock);
    let reg_main = regapp.join("src/main.shiki");
    let reg_src = "import regmath\nfn main() {\n  let x = regmath.double(2)\n}\n";
    std::fs::write(&reg_main, reg_src).unwrap();
    let reg_main_uri = Url::from_file_path(&reg_main).unwrap().to_string();

    // 6a: Cached registry dependency WITH shiki.lock analyzes cleanly with zero writes.
    backdate_tree(&regapp.join(".shiki"));
    let reg_cache_before = snapshot_tree(&regapp.join(".shiki"));
    let reg_cached_resp = session_with_env(
        vec![
            json!({"id":1,"method":"initialize","params":{}}),
            json!({"method":"initialized","params":{}}),
            json!({"method":"textDocument/didOpen","params":{"textDocument":{"uri":reg_main_uri,"text":reg_src,"version":1}}}),
            json!({"id":2,"method":"textDocument/hover","params":{"textDocument":{"uri":reg_main_uri},"position":loc(reg_src,"x =")}}),
            json!({"method":"textDocument/didSave","params":{"textDocument":{"uri":reg_main_uri}}}),
            json!({"id":3,"method":"shutdown","params":null}),
            json!({"method":"exit"}),
        ],
        &[],
    );
    let reg_hover = &reg_cached_resp.iter().find(|r| r["id"] == 2).unwrap()["result"];
    assert_eq!(reg_hover["contents"]["value"], "x: Int");
    assert_clean_diagnostics(&reg_cached_resp, &reg_main_uri, 2);
    assert_eq!(std::fs::read(&reg_lock).unwrap(), reg_lock_bytes);
    assert_eq!(
        std::fs::metadata(&reg_lock).unwrap().modified().unwrap(),
        reg_lock_mtime
    );
    assert_eq!(snapshot_tree(&regapp.join(".shiki")), reg_cache_before);

    // 6b: Lockless cached registry dependency (remove shiki.lock, keep .shiki/cache).
    std::fs::remove_file(&reg_lock).unwrap();
    let reg_lockless_resp = session_with_env(
        vec![
            json!({"id":1,"method":"initialize","params":{}}),
            json!({"method":"initialized","params":{}}),
            json!({"method":"textDocument/didOpen","params":{"textDocument":{"uri":reg_main_uri,"text":reg_src,"version":1}}}),
            json!({"id":2,"method":"textDocument/hover","params":{"textDocument":{"uri":reg_main_uri},"position":loc(reg_src,"x =")}}),
            json!({"method":"textDocument/didSave","params":{"textDocument":{"uri":reg_main_uri}}}),
            json!({"id":3,"method":"shutdown","params":null}),
            json!({"method":"exit"}),
        ],
        &[],
    );
    let reg_lockless_hover = &reg_lockless_resp.iter().find(|r| r["id"] == 2).unwrap()["result"];
    assert_eq!(reg_lockless_hover["contents"]["value"], "x: Int");
    assert_clean_diagnostics(&reg_lockless_resp, &reg_main_uri, 2);
    assert!(!reg_lock.exists());
    assert_eq!(snapshot_tree(&regapp.join(".shiki")), reg_cache_before);

    // 6c: Restore shiki.lock and evict `.shiki/cache` — uncached pinned registry dep must NOT
    // recreate `.shiki` even when SHIKI_REGISTRY is set.
    std::fs::write(&reg_lock, &reg_lock_bytes).unwrap();
    let reg_lock_mtime = set_old_mtime(&reg_lock);
    std::fs::remove_dir_all(regapp.join(".shiki")).unwrap();
    let reg_resp = session_with_env(
        vec![
            json!({"id":1,"method":"initialize","params":{}}),
            json!({"method":"initialized","params":{}}),
            json!({"method":"textDocument/didOpen","params":{"textDocument":{"uri":reg_main_uri,"text":reg_src,"version":1}}}),
            json!({"method":"textDocument/didSave","params":{"textDocument":{"uri":reg_main_uri}}}),
            json!({"id":2,"method":"shutdown","params":null}),
            json!({"method":"exit"}),
        ],
        &[("SHIKI_REGISTRY", &regstore)],
    );
    let reg_errs = error_diagnostics(&reg_resp, &reg_main_uri);
    assert!(!reg_errs.is_empty());
    assert_eq!(reg_errs[0]["code"], "SHK-I004");
    assert!(
        reg_errs[0]["message"]
            .as_str()
            .unwrap()
            .contains("not cached locally"),
        "{reg_errs:?}"
    );
    assert!(!regapp.join(".shiki").exists());
    assert_eq!(std::fs::read(&reg_lock).unwrap(), reg_lock_bytes);
    assert_eq!(
        std::fs::metadata(&reg_lock).unwrap().modified().unwrap(),
        reg_lock_mtime
    );
}
