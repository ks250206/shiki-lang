//! Workspace queries over real stdio, including unopened and unsaved callers.
#![cfg(not(target_family = "wasm"))]
#![allow(dead_code)]
include!("support/lsp_client.rs");

fn pos(src: &str, needle: &str) -> Value {
    let before = &src[..src.find(needle).unwrap()];
    json!({"line":before.matches('\n').count(),"character":before.rsplit('\n').next().unwrap().encode_utf16().count()})
}

fn required_stage2() -> Option<PathBuf> {
    if let Some(binary) = stage2() {
        assert!(
            binary.is_file(),
            "invalid Stage 2 binary {}",
            binary.display()
        );
        return Some(binary);
    }
    assert!(
        env::var_os("SHIKI_TEST_STAGE2").is_none()
            && env::var("SHIKI_REQUIRE_STAGE2_TESTS").as_deref() != Ok("1"),
        "Stage 2 tests required but the compiler is unavailable"
    );
    eprintln!(
        "Skipping Stage 2 LSP workspace test: set SHIKI_TEST_STAGE2 to the standalone binary"
    );
    None
}

fn client(seed: bool) -> Option<Client> {
    let binary = if seed {
        PathBuf::from(CLI)
    } else {
        required_stage2()?
    };
    Some(Client::initialize(
        Some(&binary),
        None,
        seed,
        |_| json!({"capabilities":{"workspace":{"workspaceEdit":{"documentChanges":true}}}}),
    ))
}

impl Client {
    fn url(&self, relative: &str) -> String {
        Url::from_file_path(self.dir.path().join(relative))
            .unwrap()
            .to_string()
    }
    fn write(&self, relative: &str, src: &str) {
        let p = self.dir.path().join(relative);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, src).unwrap();
    }
    fn ask(&mut self, method: &str, src: &str, needle: &str, new: &str) -> Value {
        let at = pos(src, needle);
        self.send(json!({"id":15,"method":format!("textDocument/{method}"),"params":{"textDocument":{"uri":self.uri},"position":at,"newName":new,"context":{"includeDeclaration":true},"range":{"start":at,"end":at}}}));
        let mut logs = vec![];
        loop {
            let mut msg = self.next();
            if msg["method"] == "window/logMessage" {
                logs.push(msg["params"]["message"].clone());
                continue;
            }
            if msg["method"] == "textDocument/publishDiagnostics" {
                continue;
            }
            assert_eq!(msg["id"], 15, "{msg}");
            msg["logs"] = json!(logs);
            return msg;
        }
    }
}

const LIB: &str = "pub fn twice(n: Int) -> Int { n * 2 }\n";
const CALL: &str = "import helper as h\nfn main() { let _ = \"🍎\"; assert h.twice(2) == 4 }\n";
const OTHER: &str = "import helper.{twice}\npub fn call() -> Int { twice(3) }\n";

#[test]
fn aliases_selective_imports_versions_and_closed_callers() {
    for seed in [true, false] {
        let Some(mut c) = client(seed) else { continue };
        let lock = locked_project(c.dir.path());
        let before = fs::read(&lock).unwrap();
        c.write("src/main.shiki", CALL);
        c.write("src/second.shiki", OTHER);
        c.write("target/ignored.shiki", "import helper\nfn broken(");
        c.write(".git/ignored.shiki", "import helper\nfn broken(");
        c.uri = c.url("src/helper.shiki");
        c.open(LIB);
        assert_eq!(c.report(1)["diagnostics"], json!([]));
        let refs = c.ask("references", LIB, "twice", "");
        assert_eq!(refs["logs"], json!([]), "{refs}");
        assert_eq!(refs["result"].as_array().unwrap().len(), 4, "{refs}");
        assert!(
            refs["result"]
                .as_array()
                .unwrap()
                .iter()
                .any(|r| r["uri"] == c.url("src/main.shiki")
                    && r["range"]["start"] == pos(CALL, "twice")),
            "{refs}"
        );
        let prep = c.ask("prepareRename", LIB, "twice", "");
        assert_eq!(prep["result"]["placeholder"], "twice", "{prep}");
        for bad in ["fn", "bad name", "123", "call", "Upper", "n"] {
            let r = c.ask("rename", LIB, "twice", bad);
            assert_eq!(r["error"]["code"], -32803, "{bad} {r}");
        }
        let lib = c.uri.clone();
        c.uri = c.url("src/main.shiki");
        c.open(CALL);
        c.report(1);
        c.report(1);
        let changed = CALL.replace("2) == 4", "2) == h.twice(2)");
        c.change(2, &changed);
        for _ in 0..2 {
            assert_eq!(c.next()["method"], "textDocument/publishDiagnostics");
        }
        let result = c.ask("rename", &changed, "twice", "double");
        let changes = result["result"]["documentChanges"]
            .as_array()
            .unwrap_or_else(|| panic!("{result}"));
        assert_eq!(changes.len(), 3, "{result}");
        for (url, v, count) in [
            (lib.clone(), json!(1), 1),
            (c.uri.clone(), json!(2), 2),
            (c.url("src/second.shiki"), Value::Null, 2),
        ] {
            let doc = changes
                .iter()
                .find(|d| d["textDocument"]["uri"] == url)
                .unwrap();
            assert_eq!(doc["textDocument"]["version"], v);
            assert_eq!(doc["edits"].as_array().unwrap().len(), count, "{result}");
            assert_eq!(doc["edits"][0]["newText"], "double");
        }
        c.send(json!({"method":"textDocument/didClose","params":{"textDocument":{"uri":c.uri}}}));
        for _ in 0..2 {
            assert_eq!(c.next()["method"], "textDocument/publishDiagnostics");
        }
        c.uri = lib;
        let refs = c.ask("references", LIB, "twice", "");
        assert_eq!(refs["result"].as_array().unwrap().len(), 4, "{refs}");
        assert_eq!(fs::read(&lock).unwrap(), before);
        assert_eq!(
            fs::read_to_string(c.dir.path().join("src/main.shiki")).unwrap(),
            CALL
        );
        c.finish();
    }
}

#[test]
fn member_graph_and_failed_importer_are_visible() {
    let Some(mut c) = client(false) else { return };
    c.write("shiki.toml", "[workspace]\nmembers = ['math', 'app']\n");
    c.write(
        "math/shiki.toml",
        "[package]\nname = 'math'\nversion = '0.1.0'\nedition = '2026'\n",
    );
    c.write("app/shiki.toml","[package]\nname = 'app'\nversion = '0.1.0'\nedition = '2026'\n[dependencies]\nmath = {path = '../math'}\n");
    c.write("math/src/lib.shiki", LIB);
    c.write("app/src/main.shiki", &CALL.replace("helper", "math"));
    c.uri = c.url("math/src/lib.shiki");
    c.open(LIB);
    let refs = c.ask("references", LIB, "twice", "");
    assert_eq!(refs["result"].as_array().unwrap().len(), 2, "{refs}");
    let rename = c.ask("rename", LIB, "twice", "double");
    assert_eq!(
        rename["result"]["documentChanges"]
            .as_array()
            .unwrap_or_else(|| panic!("{rename}"))
            .len(),
        2
    );
    for broken in ["import math\nfn broken(".into(), " ".repeat((1 << 20) + 1)] {
        c.write("app/src/main.shiki", &broken);
        c.send(json!({"method":"workspace/didChangeWatchedFiles","params":{"changes":[{"uri":c.url("app/src/main.shiki"),"type":2}]}}));
        let refs = c.ask("references", LIB, "twice", "");
        assert!(
            refs["logs"][0]
                .as_str()
                .is_some_and(|s| s.contains("coverage incomplete")),
            "{refs}"
        );
        for method in ["prepareRename", "rename"] {
            let refused = c.ask(method, LIB, "twice", "double");
            assert_eq!(refused["error"]["code"], -32803, "{refused}");
        }
    }
    for dir in ["math", "app", "."] {
        assert!(!c.dir.path().join(dir).join("shiki.lock").exists())
    }
    c.finish();
}

#[test]
fn quick_fixes_import_public_exports_only() {
    for seed in [true, false] {
        let Some(mut c) = client(seed) else { continue };
        locked_project(c.dir.path());
        c.write("src/helper.shiki", LIB);
        c.write(
            "src/private.shiki",
            &format!("pub fn other() {{}}\n{}", LIB.replace("pub ", "")),
        );
        let text = "module main\r\n\r\nfn main() { assert twice(2) == 4 }\r\n";
        c.open(text);
        let d = c.report(1);
        let actions = c.ask("codeAction", text, "twice", "");
        let imports = actions["result"].as_array().unwrap();
        assert_eq!(imports.len(), 1, "{d} {actions}");
        let edits = &imports[0]["edit"]["documentChanges"][0]["edits"];
        assert_eq!(
            edits[0]["range"]["start"],
            json!({"line":1,"character":0}),
            "{actions}"
        );
        assert_eq!(edits[0]["newText"], "import helper\r\n");
        assert_eq!(edits[1]["newText"], "helper.twice");
        let qualified = "fn main() { assert helper.twice(2) == 4 }\n";
        c.change(2, qualified);
        let d = c.report(2);
        let actions = c.ask("codeAction", qualified, "helper", "");
        assert_eq!(
            actions["result"][0]["edit"]["documentChanges"][0]["edits"][0]["newText"],
            "import helper\n",
            "{d} {actions}"
        );
        let existing = format!("import helper\n{qualified}");
        c.change(3, &existing);
        c.report(3);
        assert_eq!(
            c.ask("codeAction", &existing, "twice", "")["result"],
            json!([])
        );
        c.finish();
    }
}

#[test]
fn repeated_qualified_uses_need_only_one_module_import() {
    for seed in [true, false] {
        let Some(mut c) = client(seed) else { continue };
        locked_project(c.dir.path());
        c.write("src/helper.shiki", LIB);
        let src = "fn main() { assert helper.twice(1) + helper.twice(2) == 6 }\n";
        c.open(src);
        let report = c.report(1);
        let r = c.ask("codeAction", src, "helper", "");
        let edits = &r["result"][0]["edit"]["documentChanges"][0]["edits"];
        assert_eq!(edits.as_array().map(Vec::len), Some(1), "{report} {r}");
        assert_eq!(edits[0]["newText"], "import helper\n");
        c.finish();
    }
}

#[test]
fn auto_import_finds_public_affine_structs() {
    let Some(mut c) = client(false) else { return };
    locked_project(c.dir.path());
    c.write("src/ledger.shiki", "pub affine struct Tx { pub id: Int }\n");
    let src = "fn consume(tx: Tx) -> Int { tx.id }\n";
    c.open(src);
    let report = c.report(1);
    let r = c.ask("codeAction", src, "Tx", "");
    let edits = &r["result"][0]["edit"]["documentChanges"][0]["edits"];
    assert_eq!(edits[0]["newText"], "import ledger\n", "{report} {r}");
    assert_eq!(edits[1]["newText"], "ledger.Tx");
    c.finish();
}

#[test]
fn phase17_metadata_and_fixes_follow_current_utf16_snapshot() {
    let Some(mut c) = client(false) else { return };
    locked_project(c.dir.path());
    let src = "fn typo(total: Int) -> Int { let _ = [1, ..[2]]; let _ = \"🍎\"; totl }\n";
    c.open(src);
    let report = c.report(1);
    let d = &report["diagnostics"][0];
    assert_eq!(d["code"], "SHK-N001", "{report}");
    assert!(
        d["codeDescription"]["href"]
            .as_str()
            .unwrap()
            .contains("diagnostic-code-families")
    );
    assert_eq!(d["relatedInformation"][0]["location"]["uri"], c.uri);
    assert_eq!(
        d["relatedInformation"][0]["location"]["range"]["start"],
        pos(src, "total")
    );
    let actions = c.ask("codeAction", src, "totl", "");
    let doc = &actions["result"][0]["edit"]["documentChanges"][0];
    assert_eq!(doc["textDocument"]["version"], 1, "{actions}");
    assert_eq!(doc["edits"][0]["newText"], "total");
    assert_eq!(doc["edits"][0]["range"]["start"], pos(src, "totl"));
    c.change(2, &src.replace("totl", "total"));
    c.report(2);
    assert_eq!(c.ask("codeAction", src, "totl", "")["result"], json!([]));
    c.finish();
}

#[test]
fn standard_library_and_builtins_are_read_only() {
    let Some(mut c) = client(false) else { return };
    locked_project(c.dir.path());
    let src = "import std.math\nfn main() { assert math.pi() > 3.0 }\n";
    c.open(src);
    assert_eq!(c.report(1)["diagnostics"], json!([]));
    for at in ["pi", "assert", "main"] {
        let reply = c.ask("rename", src, at, "change");
        assert_eq!(reply["error"]["code"], -32803, "{reply}");
    }
    c.finish();
}

#[test]
fn phase17_declaration_through_reexport_and_type_rename() {
    let Some(mut c) = client(false) else { return };
    locked_project(c.dir.path());
    let lib = "pub struct Point { pub x: Int }\npub fn total() -> Int { [1, ..[2]].len() }\n";
    c.write("src/helper.shiki", lib);
    c.write("src/api.shiki", "pub import helper.{Point, total}\n");
    c.write("src/main.shiki","import api as h\nfn main() { let p: h.Point = h.Point { x: h.total() }; assert p.x == 2 }\n");
    c.uri = c.url("src/helper.shiki");
    c.open(lib);
    c.report(1);
    for (name, new, count) in [("Point", "Coord", 4), ("total", "amount", 3)] {
        let refs = c.ask("references", lib, name, "");
        assert_eq!(refs["result"].as_array().unwrap().len(), count, "{refs}");
        let rename = c.ask("rename", lib, name, new);
        let docs = rename["result"]["documentChanges"]
            .as_array()
            .unwrap_or_else(|| panic!("{rename}"));
        assert_eq!(docs.len(), 3, "{rename}");
        assert_eq!(
            docs.iter()
                .map(|d| d["edits"].as_array().unwrap().len())
                .sum::<usize>(),
            count
        );
    }
    assert_eq!(
        c.ask("rename", lib, "Point", "lower")["error"]["code"],
        -32803
    );
    c.finish();
}

#[test]
fn private_item_diagnostic_targets_the_declaring_file_only() {
    let Some(mut c) = client(false) else { return };
    locked_project(c.dir.path());
    let helper = "// 🍎\nmodule helper\nfn hidden() -> Int { 7 }\n";
    c.write("src/helper.shiki", helper);
    let src = "import helper.{hidden}\nfn main() { assert hidden() == 7 }\n";
    c.open(src);
    let report = c.report(1);
    let d = &report["diagnostics"][0];
    assert_eq!(d["code"], "SHK-N004", "{report}");
    let location = &d["relatedInformation"][0]["location"];
    assert_eq!(location["uri"], c.url("src/helper.shiki"));
    assert_eq!(location["range"]["start"], pos(helper, "hidden"));
    let actions = c.ask("codeAction", src, "hidden", "");
    let doc = &actions["result"][0]["edit"]["documentChanges"][0];
    assert_eq!(doc["textDocument"]["uri"], location["uri"], "{actions}");
    assert_eq!(doc["textDocument"]["version"], Value::Null);
    assert_eq!(doc["edits"][0]["range"]["start"], pos(helper, "fn hidden"));
    assert_eq!(doc["edits"][0]["newText"], "pub ");
    c.finish();
}

#[test]
fn external_path_dependency_is_searchable_but_never_edited() {
    let Some(mut c) = client(false) else { return };
    c.write("app/shiki.toml","[package]\nname = 'app'\nversion = '0.1.0'\nedition = '2026'\n[dependencies]\nhelper = { path = '../helper' }\n");
    c.write(
        "helper/shiki.toml",
        "[package]\nname = 'helper'\nversion = '0.1.0'\nedition = '2026'\n",
    );
    c.write("helper/src/lib.shiki", LIB);
    c.write("app/src/main.shiki", CALL);
    c.uri = c.url("app/src/main.shiki");
    c.open(CALL);
    assert_eq!(c.report(1)["diagnostics"], json!([]));
    let refs = c.ask("references", CALL, "twice", "");
    assert_eq!(refs["result"].as_array().unwrap().len(), 2, "{refs}");
    assert!(refs["logs"][0].as_str().unwrap().contains("external"));
    for method in ["prepareRename", "rename"] {
        assert_eq!(
            c.ask(method, CALL, "twice", "double")["error"]["code"],
            -32803
        );
    }
    c.finish();
}

#[test]
fn loose_file_requires_a_workspace_for_complete_coverage() {
    let Some(binary) = required_stage2() else {
        return;
    };
    for folder in [false, true] {
        let mut c = Client::initialize(Some(&binary), None, false, |root| {
            if folder {
                json!({"workspaceFolders":[{"uri":Url::from_file_path(root).unwrap().to_string(),"name":"test"}]})
            } else {
                json!({})
            }
        });
        c.write("src/main.shiki", CALL);
        c.uri = c.url("src/helper.shiki");
        c.open(LIB);
        c.report(1);
        let refs = c.ask("references", LIB, "twice", "");
        let edit = c.ask("rename", LIB, "twice", "doubled");
        if folder {
            assert_eq!(refs["result"].as_array().unwrap().len(), 2, "{refs}");
            assert_eq!(
                edit["result"]["changes"]
                    .as_object()
                    .unwrap_or_else(|| panic!("{edit}"))
                    .len(),
                2
            );
        } else {
            assert!(
                refs["logs"][0]
                    .as_str()
                    .unwrap()
                    .contains("no workspace root")
            );
            assert_eq!(edit["error"]["code"], -32803);
        }
        c.finish();
    }
}

#[test]
fn type_import_follows_existing_imports_and_uses_phase17_export() {
    let Some(mut c) = client(false) else { return };
    locked_project(c.dir.path());
    c.write(
        "src/shapes.shiki",
        "pub struct Point { pub x: Int }\nfn count() -> Int { [1, ..[2]].len() }\n",
    );
    let src = "module main\nimport std.math // keep\nfn read(p: Point) -> Int { p.x }\n";
    c.open(src);
    let report = c.report(1);
    let r = c.ask("codeAction", src, "Point", "");
    let edits = &r["result"][0]["edit"]["documentChanges"][0]["edits"];
    assert_eq!(edits[0]["newText"], "import shapes\n", "{report} {r}");
    assert_eq!(edits[0]["range"]["start"], pos(src, "fn read"));
    assert_eq!(edits[1]["newText"], "shapes.Point");
    c.finish();
}

#[test]
fn shorthand_renames_preserve_the_field_even_when_another_field_has_the_new_name() {
    let Some(mut c) = client(false) else { return };
    locked_project(c.dir.path());
    c.write(
        "src/helper.shiki",
        "pub struct P { pub x: Int, pub y: Int }\n",
    );
    let cases = [
        (
            "struct P { x: Int, y: Int }\nfn g(p: P) -> Int { let P { x, .. } = p; let out = P { x, ..p }; out.x + x }\n",
            "x, ..",
            vec!["x: y", "x: y", "y"],
        ),
        (
            "import helper.{P}\nfn g(p: P) -> Int { let P { x, .. } = p; let out = P { x, ..p }; out.x + x }\n",
            "x, ..",
            vec!["x: y", "x: y", "y"],
        ),
        (
            "struct Opts { x: Int = 1, y: Int = 2 }\nfn make(x: Int) -> Opts { Opts { x, .. } }\n",
            "x: Int) ->",
            vec!["y", "x: y"],
        ),
        (
            "struct P { x: Int, y: Int }\nfn g(p: P) -> Int { match p { P { x, y: _ } => x } }\n",
            "x, y:",
            vec!["x: y", "y"],
        ),
    ];
    for (i, (src, needle, expected)) in cases.into_iter().enumerate() {
        let version = i as i64 + 1;
        if i == 0 {
            c.open(src)
        } else {
            c.change(version, src)
        }
        let report = c.report(version);
        let r = c.ask("rename", src, needle, "y");
        let edits = r["result"]["documentChanges"][0]["edits"]
            .as_array()
            .unwrap_or_else(|| panic!("{src} {report} {r}"));
        let replacements: Vec<_> = edits
            .iter()
            .map(|edit| edit["newText"].as_str().unwrap())
            .collect();
        assert_eq!(replacements, expected, "{src} {r}");
    }
    c.finish();
}

#[test]
fn untitled_closure_rename_checks_capture_and_versions_compiler_fixes() {
    let Some(mut c) = client(false) else { return };
    c.uri = "untitled:/path/new.shiki".into();
    let src = "fn f(x: Int) -> Int { let g = fn(y: Int) { x + y }; g(2) }\n";
    c.open(src);
    let report = c.report(1);
    let r = c.ask("rename", src, "y: Int", "arg");
    let doc = &r["result"]["documentChanges"][0];
    assert_eq!(
        doc["textDocument"],
        json!({"uri":c.uri,"version":1}),
        "{report} {r}"
    );
    assert_eq!(doc["edits"].as_array().unwrap().len(), 2);
    // Both parameters have the same type. A type check alone would accept capture.
    let capture = c.ask("rename", src, "x: Int", "y");
    assert!(
        capture["error"]["message"]
            .as_str()
            .is_some_and(|e| e.contains("would change what names refer to")),
        "{capture}"
    );
    let src = "fn main(){let _=[1].iter().fold(0, fn(acc, x: Int) { acc + x })}";
    c.change(2, src);
    let report = c.report(2);
    let r = c.ask("rename", src, "acc", "sum");
    assert_eq!(
        r["result"]["documentChanges"][0]["edits"]
            .as_array()
            .map(Vec::len),
        Some(2),
        "{report} {r}"
    );
    let src = "fn typo(total: Int) -> Int { totl }\n";
    c.change(3, src);
    let report = c.report(3);
    let r = c.ask("codeAction", src, "totl", "");
    let doc = &r["result"][0]["edit"]["documentChanges"][0];
    assert_eq!(
        doc["textDocument"],
        json!({"uri":c.uri,"version":3}),
        "{report} {r}"
    );
    assert_eq!(doc["edits"][0]["newText"], "total");
    c.finish();
}

#[test]
fn auto_import_avoids_cycles_and_local_aliases() {
    let Some(mut c) = client(false) else { return };
    locked_project(c.dir.path());
    c.write("src/helper.shiki", LIB);
    c.write("src/cyclic.shiki", &format!("import main\n{LIB}"));
    let src = "fn main() { let helper = 3; assert twice(helper) == 6 }\n";
    c.open(src);
    let report = c.report(1);
    assert_eq!(report["diagnostics"][0]["code"], "SHK-N001", "{report}");
    let r = c.ask("codeAction", src, "twice", "");
    assert_eq!(r["result"], json!([]), "{r}");
    c.finish();
}

#[test]
fn broken_candidates_are_isolated_and_nondeclarations_never_start_a_worker() {
    let mut c = Client::configured(None, None, false);
    locked_project(c.dir.path());
    c.write(
        "src/other.shiki",
        "// pub fn twice() {} crash\npub fn unrelated() {}\nfn twice() {}\n",
    );
    // A reverse dependency is never a candidate, even before the worker
    // could discover the cycle. Only the four actual candidates may crash.
    c.write(
        "src/cyclic.shiki",
        "import main\npub fn twice() {} // crash\n",
    );
    for i in 0..4 {
        c.write(
            &format!("src/broken{i}.shiki"),
            "pub fn twice() {} // crash\n",
        );
    }
    let src = "twice // lookup-missing";
    c.open(src);
    assert_eq!(c.report(1)["diagnostics"][0]["code"], "SHK-N001");
    for _ in 0..4 {
        let r = c.ask("codeAction", src, "twice", "");
        assert_eq!(r["result"], json!([]), "{r}");
        assert_eq!(r["logs"], json!([]), "{r}");
    }
    let log = fs::read_to_string(c.dir.path().join("requests")).unwrap();
    assert_eq!(log.lines().count(), 5, "{log}");
    c.change(2, "fn main() {}");
    assert_eq!(c.report(2)["diagnostics"], json!([]));
    c.finish();
}

impl Client {
    fn symbols(&mut self, query: &str) -> Value {
        self.send(json!({"id":18,"method":"workspace/symbol","params":{"query":query}}));
        loop {
            let msg = self.next();
            if msg["method"] == "textDocument/publishDiagnostics" {
                continue;
            }
            assert_eq!(msg["id"], 18, "{msg}");
            return msg["result"].clone();
        }
    }
}

#[test]
fn opened_folders_include_nonmembers_and_report_excluded_siblings() {
    let Some(binary) = required_stage2() else {
        return;
    };
    for subfolder in [false, true] {
        let mut c = Client::initialize(Some(&binary), None, false, |root| {
            let folder = if subfolder {
                root.join("math")
            } else {
                root.to_owned()
            };
            json!({"rootUri":Url::from_file_path(folder).unwrap().to_string()})
        });
        c.write("shiki.toml", "[workspace]\nmembers = ['math', 'app']\n");
        c.write(
            "math/shiki.toml",
            "[package]\nname = 'math'\nversion = '0.1.0'\nedition = '2026'\n",
        );
        for (dir, name, path) in [
            ("app", "app", "../math"),
            ("examples/demo", "demo", "../../math"),
        ] {
            c.write(&format!("{dir}/shiki.toml"),&format!("[package]\nname = '{name}'\nversion = '0.1.0'\nedition = '2026'\n[dependencies]\nmath = {{path = '{path}'}}\n"));
            c.write(
                &format!("{dir}/src/main.shiki"),
                &CALL
                    .replace("helper", "math")
                    .replace("main()", &format!("{name}()")),
            );
        }
        c.write("math/src/lib.shiki", LIB);
        c.uri = c.url("math/src/lib.shiki");
        c.open(LIB);
        c.report(1);
        let refs = c.ask("references", LIB, "twice", "");
        let rename = c.ask("rename", LIB, "twice", "double");
        if subfolder {
            assert!(
                refs["logs"][0]
                    .as_str()
                    .is_some_and(|s| s.contains("outside opened folders")),
                "{refs}"
            );
            assert_eq!(rename["error"]["code"], -32803, "{rename}");
        } else {
            let demo = c.url("examples/demo/src/main.shiki");
            assert_eq!(refs["logs"], json!([]), "{refs}");
            assert_eq!(refs["result"].as_array().unwrap().len(), 3, "{refs}");
            assert_eq!(
                rename["result"]["changes"][&demo][0]["newText"], "double",
                "{rename}"
            );
            let results = c.symbols("demo");
            assert_eq!(results[0]["location"]["uri"], demo, "{results}");
        }
        c.finish();
    }
}

#[test]
#[cfg(any(unix, windows))]
fn linked_root_keeps_client_uris_and_overlays_in_every_caller() {
    let Some(binary) = required_stage2() else {
        return;
    };
    let mut c = Client::initialize(Some(&binary), None, false, |root| {
        fs::create_dir(root.join("real")).unwrap();
        #[cfg(windows)]
        assert!(Command::new("powershell.exe").current_dir(root)
            .args(["-NoProfile","-NonInteractive","-Command","New-Item -ItemType Junction -Path alias -Target (Resolve-Path real).Path -ErrorAction Stop | Out-Null"])
            .status().unwrap().success());
        #[cfg(unix)]
        std::os::unix::fs::symlink(root.join("real"), root.join("alias")).unwrap();
        json!({"rootUri":Url::from_file_path(root.join("alias")).unwrap().to_string()})
    });
    locked_project(&c.dir.path().join("real"));
    c.write("real/src/main.shiki", CALL);
    c.write("real/src/helper.shiki", "pub fn old() {}\n");
    c.write(
        "real/node_modules/ignored.shiki",
        "import helper\nfn broken(",
    );
    #[cfg(unix)]
    std::os::unix::fs::symlink("shiki.toml", c.dir.path().join("real/other.txt")).unwrap();
    c.uri = c.url("alias/src/helper.shiki");
    c.open(LIB);
    assert_eq!(c.report(1)["uri"], c.uri);
    let refs = c.ask("references", LIB, "twice", "");
    assert_eq!(refs["logs"], json!([]), "{refs}");
    assert_eq!(refs["result"].as_array().unwrap().len(), 2, "{refs}");
    let r = c.ask("rename", LIB, "twice", "double");
    for url in [&c.uri, &c.url("alias/src/main.shiki")] {
        assert_eq!(r["result"]["changes"][url][0]["newText"], "double", "{r}");
    }
    c.finish();
}

#[test]
fn revalidates_unwatched_crlf_callers_and_symbols_before_edits() {
    let Some(mut c) = client(false) else { return };
    locked_project(c.dir.path());
    c.uri = c.url("src/helper.shiki");
    let lib = LIB.replace('\n', "\r\n");
    c.open(&lib);
    c.report(1);
    assert_eq!(
        c.ask("references", &lib, "twice", "")["result"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let call = CALL.replace('\n', "\r\n").replace("main()", "fresh()");
    for text in [call.clone(), call.replace("2) == 4", "2) == h.twice(2)")] {
        c.write("src/fresh.shiki", &text);
        let r = c.ask("rename", &lib, "twice", "double");
        let changes = r["result"]["documentChanges"]
            .as_array()
            .unwrap_or_else(|| panic!("{r}"));
        let edits = &changes
            .iter()
            .find(|d| d["textDocument"]["uri"] == c.url("src/fresh.shiki"))
            .unwrap_or_else(|| panic!("{r}"))["edits"];
        assert_eq!(
            edits.as_array().unwrap().len(),
            text.matches("twice").count(),
            "{r}"
        );
        assert_eq!(edits[0]["range"]["start"], pos(&text, "twice"), "{r}");
    }
    c.write("src/added.shiki", "pub fn added() {}\n");
    let results = c.symbols("added");
    assert_eq!(
        results[0]["location"]["uri"],
        c.url("src/added.shiki"),
        "{results}"
    );
    c.report(1);
    c.finish();
}

#[test]
fn registers_manifest_and_source_watchers_when_supported() {
    let Some(binary) = required_stage2() else {
        return;
    };
    let mut c = Client::initialize(
        Some(&binary),
        None,
        false,
        |_| json!({"capabilities":{"workspace":{"didChangeWatchedFiles":{"dynamicRegistration":true}}}}),
    );
    c.send(json!({"method":"initialized","params":{}}));
    let req = c.next();
    assert_eq!(req["method"], "client/registerCapability", "{req}");
    let reg = &req["params"]["registrations"][0];
    assert_eq!(reg["method"], "workspace/didChangeWatchedFiles");
    assert_eq!(
        reg["registerOptions"]["watchers"],
        json!([{"globPattern":"**/*.shiki"},{"globPattern":"**/shiki.toml"}])
    );
    c.send(json!({"id":req["id"],"result":null}));
    c.finish();
}

/// #909. The editor must resolve both names of a file of a dependency.
#[test]
fn dependency_submodules_resolve_in_any_import_order() {
    let manifest =
        |name: &str| format!("[package]\nname = '{name}'\nversion = '0.1.0'\nedition = '2026'\n");
    for imports in [
        "import a.plate as p\nimport a.journal as k\n",
        "import a.journal as k\nimport a.plate as p\n",
    ] {
        let Some(mut c) = client(false) else { return };
        c.write("a/shiki.toml", &manifest("a"));
        c.write("a/src/lib.shiki", "pub import plate.{two}\n");
        c.write("a/src/journal.shiki", "pub fn one() -> Int { 1 }\n");
        c.write(
            "a/src/plate.shiki",
            "import journal as j\npub fn two() -> Int { j.one() + 1 }\n",
        );
        c.write(
            "b/shiki.toml",
            &format!("{}[dependencies]\na = {{ path = '../a' }}\n", manifest("b")),
        );
        // The root package also has a module with the local name.
        c.write("b/src/journal.shiki", "pub fn other() -> Int { 3 }\n");
        let src = format!(
            "{imports}import journal\npub fn three() -> Int {{ p.two() + k.one() + journal.other() }}\n"
        );
        c.write("b/src/plot.shiki", &src);
        c.write("b/src/lib.shiki", "pub import plot.{three}\n");
        c.uri = c.url("b/src/plot.shiki");
        c.open(&src);
        assert_eq!(c.report(1)["diagnostics"], json!([]), "{imports}");
        for (name, file) in [
            ("two()", "a/src/plate.shiki"),
            ("one()", "a/src/journal.shiki"),
            ("other()", "b/src/journal.shiki"),
        ] {
            let found = c.ask("definition", &src, name, "");
            assert_eq!(found["result"]["uri"], c.url(file), "{imports}: {found}");
        }
        c.finish();
    }
}

/// Hovers and errors name a type as the root package does, whichever spelling
/// of its module comes first.
#[test]
fn dependency_types_have_user_names_in_any_import_order() {
    let manifest = |name: &str, dependencies: &str| {
        format!(
            "[package]\nname = '{name}'\nversion = '0.1.0'\nedition = '2026'\n[dependencies]\n{dependencies}"
        )
    };
    let count = "pub fn n(c: k.Count) -> Int { c.n }\n";
    for (imports, rest) in [
        ("import a.plate as p\nimport a.util as k\n", count),
        ("import a.util as k\nimport a.plate as p\n", count),
        // Nothing but the dependency itself imports `a.util`.
        ("import a.plate as p\n", ""),
    ] {
        let Some(mut c) = client(false) else { return };
        c.write(
            "a/shiki.toml",
            &manifest(
                "a",
                "base = { path = '../base' }\nutil2 = { path = '../two' }\n",
            ),
        );
        c.write("a/src/lib.shiki", "pub import plate.{two}\n");
        c.write("a/src/util.shiki", "pub struct Count { pub n: Int }\n");
        c.write(
            "a/src/plate.shiki",
            "import util\nimport base.lib.util as below\nimport side\npub fn two() -> util.Count { util.Count { n: 2 } }\npub fn far() -> below.Count { below.far() }\npub fn near() -> Int { side.near() }\n",
        );
        c.write(
            "a/src/side.shiki",
            "import util2\npub fn near() -> Int { util2.near() }\n",
        );
        // Packages that `b` cannot name, with modules of the same names.
        c.write("base/shiki.toml", &manifest("base", ""));
        c.write("base/src/lib.shiki", "pub fn top() -> Int { 1 }\n");
        c.write(
            "base/src/lib/util.shiki",
            "pub struct Count { pub n: Int }\npub fn far() -> Count { Count { n: 3 } }\n",
        );
        c.write("two/shiki.toml", &manifest("two", ""));
        c.write("two/src/util.shiki", "pub fn near() -> Int { 4 }\n");
        c.write(
            "two/src/lib.shiki",
            "import util\npub fn near() -> Int { util.near() }\n",
        );
        c.write("b/shiki.toml", &manifest("b", "a = { path = '../a' }\n"));
        c.write("b/src/util.shiki", "pub fn other() -> Int { 3 }\n");
        let src = format!(
            "{imports}import util\npub fn f() -> Int {{ p.two().n + util.other() + p.near() }}\npub fn g() -> Int {{ p.far().n }}\n{rest}"
        );
        c.write("b/src/lib.shiki", &src);
        c.uri = c.url("b/src/lib.shiki");
        c.open(&src);
        assert_eq!(c.report(1)["diagnostics"], json!([]), "{imports}");
        for (needle, ty) in [
            ("two()", "two: fn() -> a.util.Count"),
            ("far()", "far: fn() -> base.lib.util.Count"),
        ] {
            let hover = c.ask("hover", &src, needle, "")["result"].to_string();
            assert!(hover.contains(ty), "{imports}: {hover}");
        }
        for (version, text, message) in [
            (
                2,
                "pub fn h() -> Int { p.two() }\n",
                "expected Int, found a.util.Count",
            ),
            (
                3,
                "pub fn h() -> Int { p.far() }\n",
                "expected Int, found base.lib.util.Count",
            ),
        ] {
            c.change(version, &format!("{src}{text}"));
            let report = c.report(version);
            let list = report["diagnostics"].as_array().unwrap();
            assert_eq!(list.len(), 1, "{imports}: {report}");
            assert_eq!(list[0]["message"], message, "{imports}");
        }
        c.finish();
    }
}
