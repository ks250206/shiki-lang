//! Workspace queries over real stdio, including unopened and unsaved callers.
#![cfg(not(target_family = "wasm"))]
#![allow(dead_code)]
include!("support/lsp_client.rs");

fn pos(src: &str, needle: &str) -> Value {
    let before = &src[..src.find(needle).unwrap()];
    json!({"line":before.matches('\n').count(),"character":before.rsplit('\n').next().unwrap().encode_utf16().count()})
}

fn client(seed: bool) -> Option<Client> {
    let binary = if seed { PathBuf::from(CLI) } else { stage2()? };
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
    let Some(binary) = stage2() else { return };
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
