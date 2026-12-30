use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    process::{Command, Stdio},
};
fn cli() -> Command {
    Command::new(env!("CARGO_BIN_EXE_shiki"))
}
fn session(command: &str, messages: &[Value]) -> Vec<Value> {
    let mut proc = cli()
        .args([command, "--stdio"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = proc.stdin.take().unwrap();
    for msg in messages {
        writeln!(input, "{msg}").unwrap()
    }
    drop(input);
    let out = proc.wait_with_output().unwrap();
    assert!(out.status.success());
    String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .map(|s| serde_json::from_str(s).unwrap())
        .collect()
}
#[test]
fn typed_patch_is_revision_bound_and_never_executes() {
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("code.shiki");
    let edit = tmp.path().join("patch.json");
    let src = "// 式\nfn twice(n:Int)->Int { n * ?factor }";
    fs::write(&file, src).unwrap();
    let result = cli()
        .args(["inspect", "--json"])
        .arg(&file)
        .output()
        .unwrap();
    let info: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(info["holes"][0]["expectedType"], "Int");
    assert_eq!(info["holes"][0]["startByte"], src.find('?').unwrap());
    let run = |value: &str| {
        fs::write(&edit,json!({"schemaVersion":1,"revision":info["revision"],"hole":"factor","replacement":value}).to_string()).unwrap();
        cli().arg("patch").arg(&file).arg(&edit).output().unwrap()
    };
    for expr in ["true", "?other", "1); 2; (3", "1} fn leaked() {"] {
        assert!(!run(expr).status.success())
    }
    let output = run("1+1");
    assert_eq!(output.stdout, src.replace("?factor", "(1+1)").as_bytes());
    assert_eq!(fs::read_to_string(&file).unwrap(), src);
    for cmd in ["run", "build", "prove"] {
        let result = cli().arg(cmd).arg(&file).output().unwrap();
        assert!(String::from_utf8_lossy(&result.stderr).contains("SHK-H001"));
    }
    fs::write(&file, format!("{src}\n")).unwrap();
    assert!(String::from_utf8_lossy(&run("2").stderr).contains("stale revision"));
}

#[test]
fn stdio_mcp_is_read_only() {
    let messages = session(
        "mcp",
        &[
            json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}),
            json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
            json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}),
            json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"shiki_inspect","arguments":{"source":"fn f()->Bool { ?needed }"}}}),
            json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"shiki_inspect","arguments":{"source":"import local"}}}),
            json!({"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"run","arguments":{"source":"fn main(){}"}}}),
        ],
    );
    assert_eq!(messages.len(), 5);
    assert_eq!(messages[0]["result"]["serverInfo"]["name"], "shiki");
    assert_eq!(messages[1]["result"]["tools"].as_array().unwrap().len(), 2);
    assert!(
        messages[2]["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("Bool")
    );
    assert_eq!(messages[3]["result"]["isError"], true);
    assert_eq!(messages[4]["error"]["code"], -32602);
}
#[test]
fn invalidation_follows_symbols_and_approval_is_per_update() {
    let src = include_str!("../../../examples/notebook.shiki");
    let rows = session(
        "notebook",
        &[
            json!({"source":src}),
            json!({"source":src,"approve":["show"]}),
            json!({"source":src.replace("20","22")}),
            json!({"source":"fn a()->Int { b() } fn b()->Int { a() }"}),
            json!({"source":"fn a() {} fn a() {}"}),
            json!({"source":"fn a() effects { Console } { println(1) } fn b() effects { Console } { a() }","approve":["b"]}),
            json!({"source": "fn show() effects { Console } { println(42) }
                fn prior() -> String { Console.capture(show).1 }
                fn local() -> String { Console.capture(fn() effects { Console } { println(42) }).1 }",
                "approve":["show"]}),
        ],
    );
    let cell = |i: usize, name: &str| {
        rows[i]["cells"]
            .as_array()
            .unwrap()
            .iter()
            .find(|x| x["name"] == name)
            .unwrap()
    };
    assert_eq!(cell(0, "show")["status"], "approval_required");
    assert_eq!(cell(1, "show")["stdout"], "42\n");
    assert_eq!(cell(1, "answer")["status"], "cached");
    assert_eq!(cell(2, "show")["status"], "approval_required");
    assert_eq!(cell(2, "answer")["value"], "46");
    assert_eq!(cell(2, "unrelated")["status"], "cached");
    assert!(rows[3]["error"].as_str().unwrap().contains("cyclic"));
    assert!(rows[4]["error"].is_string());
    assert_eq!(cell(5, "b")["status"], "blocked");
    assert_eq!(cell(6, "show")["stdout"], "42\n");
    assert_eq!(cell(6, "prior")["value"], "");
    assert_eq!(cell(6, "local")["value"], "42\n");
}

#[test]
fn unary_holes_use_operator_and_result_constraints() {
    let src = "fn neg()->Bool { !?condition } fn sign()->Int { -?value }";
    let formatted = shiki_syntax::format_source(src).unwrap();
    let p = shiki_syntax::parse(&formatted).unwrap();
    let holes = shiki_interpreter::inspect(&p).unwrap();
    assert_eq!(holes[0].ty, shiki_interpreter::Ty::Bool);
    assert_eq!(holes[1].ty, shiki_interpreter::Ty::Int);
    let bad = shiki_syntax::parse("fn bad()->Bool { -?flag }").unwrap();
    assert!(shiki_interpreter::inspect(&bad).is_err());
}

// ADR 0375. The assist commands load a program on their own.
#[test]
fn patches_check_c_declarations() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let source = |result: &str| {
        format!(
            "import std.ffi as ffi\nextern \"C\" fn f(a: Int, b: Int, out: ffi.Out[F64]) -> {result} effects {{ Unsafe }}\nfn n() -> Int {{ ?n }}\n"
        )
    };
    let run = |args: &[&str]| cli().current_dir(dir).args(args).output().unwrap();
    fs::write(dir.join("main.shiki"), source("(ffi.CInt, Array[F64])")).unwrap();
    let info = run(&["inspect", "main.shiki", "--format=json"]);
    assert!(info.status.success(), "{info:?}");
    let info: Value = serde_json::from_slice(&info.stdout).unwrap();
    let hole = &info["holes"][0];
    let edit = json!({"file":hole["file"], "hole":hole["name"], "startByte":hole["startByte"], "replacement":"1"});
    let patch = json!({"schemaVersion":2, "revisions":info["revisions"], "edits":[edit]});
    fs::write(dir.join("edits.json"), patch.to_string()).unwrap();
    let out = run(&["patch", "main.shiki", "edits.json"]);
    assert!(out.status.success(), "{out:?}");
    // Both commands check the C signature, with and without a hole.
    let bad = "extern \"C\" fn bad(x: String) -> Int effects { Unsafe }\n";
    for rest in ["", "fn n() -> Int { ?n }\n", "fn n() -> Int { true }\n"] {
        fs::write(dir.join("main.shiki"), format!("{bad}{rest}")).unwrap();
        let out = run(&["inspect", "main.shiki", "--format=json"]);
        assert!(!out.status.success() && out.stdout.is_empty(), "{out:?}");
        let error = String::from_utf8(out.stderr).unwrap();
        assert!(error.contains("SHK-T011"), "{rest}: {error}");
    }
}

#[test]
fn multi_file_patch_checks_one_snapshot_on_cli_and_mcp() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let entry = "import math as m\nfn answer()->Int { m.times(?n) + ?n }";
    let math = "import constants\n// ひとつ\npub fn times(n:Int)->Int { n * ?factor + constants.offset() }";
    let constants = "pub fn offset()->Int{0}";
    for (name, source) in [("main", entry), ("math", math), ("constants", constants)] {
        fs::write(dir.join(format!("{name}.shiki")), source).unwrap();
    }
    let info = cli()
        .current_dir(dir)
        .args(["inspect", "main.shiki", "--format=json"])
        .output()
        .unwrap();
    let info: Value = serde_json::from_slice(&info.stdout).unwrap();
    assert_eq!(info["schemaVersion"], 2);
    assert_eq!(info["revisions"].as_object().unwrap().len(), 3);
    let mut edits = Vec::new();
    for h in info["holes"].as_array().unwrap() {
        assert_eq!(h["expectedType"], "Int");
        let expr = if h["file"] == "math" {
            assert_eq!(h["startByte"], math.find('?').unwrap());
            "2"
        } else if h["startByte"] == entry.find('?').unwrap() {
            "19 + 1"
        } else {
            "m.times(1)"
        };
        edits.push(json!({"file":h["file"],"hole":h["name"],"startByte":h["startByte"],"replacement":expr}));
    }
    let patch = json!({"schemaVersion":2, "revisions":info["revisions"], "edits":edits});
    let preview = |change: &Value| {
        fs::write(dir.join("edits.json"), change.to_string()).unwrap();
        cli()
            .current_dir(dir)
            .args(["patch", "main.shiki", "edits.json"])
            .output()
            .unwrap()
    };
    let output = preview(&patch);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let candidate: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        candidate["sources"]["."],
        entry
            .replacen("?n", "(19 + 1)", 1)
            .replace("?n", "(m.times(1))")
    );
    assert_eq!(candidate["sources"]["math"], math.replace("?factor", "(2)"));
    assert_eq!(
        candidate["revisions"]["constants"],
        info["revisions"]["constants"]
    );
    assert_ne!(candidate["revisions"]["math"], info["revisions"]["math"]);
    assert_eq!(fs::read_to_string(dir.join("main.shiki")).unwrap(), entry);
    assert_eq!(fs::read_to_string(dir.join("math.shiki")).unwrap(), math);

    let messages = session(
        "mcp",
        &[
            json!({"jsonrpc":"2.0","id":1,"method":"initialize"}),
            json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"shiki_patch",
            "arguments":{"source":entry,"modules":{"math":math,"constants":constants},"patch":patch}}}),
            json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"shiki_inspect",
            "arguments":{"source":entry,"modules":{"math":math}}}}),
        ],
    );
    assert_eq!(messages[1]["result"]["isError"], false);
    assert_eq!(
        serde_json::from_str::<Value>(
            messages[1]["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
        )
        .unwrap(),
        candidate
    );
    assert_eq!(messages[2]["result"]["isError"], true);

    let reject = |change: &Value| {
        let result = preview(change);
        assert!(!result.status.success(), "{change}");
        assert!(result.stdout.is_empty());
    };
    let i = edits.iter().position(|e| e["file"] == "math").unwrap();
    for (field, value) in [
        ("file", json!("outside")),
        ("hole", json!("wrong")),
        ("startByte", json!(3)),
        ("replacement", json!("false")),
        ("replacement", json!("?unfilled")),
        ("replacement", json!("1} fn extra() {")),
    ] {
        let mut bad = patch.clone();
        bad["edits"][i][field] = value;
        reject(&bad);
    }
    let mut bad = patch.clone();
    bad["edits"][0] = edits[1].clone();
    reject(&bad);
    bad["edits"].as_array_mut().unwrap().pop();
    reject(&bad);
    fs::write(dir.join("constants.shiki"), format!("{constants}\n")).unwrap();
    let out = preview(&patch);
    assert!(out.stdout.is_empty());
    assert!(String::from_utf8_lossy(&out.stderr).contains("stale revision"));
}

#[test]
fn notebook_tracks_transitive_imports_aliases_and_failed_updates() {
    let entry = r#"import math as m
fn x()->Int{m.value()}
fn y()->Int{x()+1}
fn z()->String{"m.value()"}
fn show() effects { Console } { println(y()) }"#;
    let first = json!({"source":entry,"modules":{
        "math":"import lib\npub fn value()->Int {lib.raw()}",
        "lib":"pub fn raw()->Int{41}",
        "other":"pub fn value()->Int{15}"
    }});
    let mut changed = first.clone();
    changed["modules"]["lib"] = json!("pub fn raw()->Int{43}");
    let mut invalid = changed.clone();
    invalid["modules"]["lib"] = json!("pub fn raw()->Int{true}");
    let mut cycle = changed.clone();
    cycle["modules"]["lib"] = json!("import math\npub fn raw()->Int{math.value()}");
    let mut retarget = changed.clone();
    retarget["source"] = json!(entry.replace("math as m", "other as m"));
    let mut direct = retarget.clone();
    direct["modules"]["other"] = json!("pub fn value()->Int{16}");
    let rows = session(
        "notebook",
        &[
            first.clone(),
            first,
            changed.clone(),
            invalid,
            cycle,
            changed,
            retarget,
            direct,
            json!({"source":entry}),
            json!({"source":entry,"modules":{"std.plot":"fn f(){}"}}),
        ],
    );
    let cell = |i: usize, name: &str| {
        rows[i]["cells"]
            .as_array()
            .unwrap()
            .iter()
            .find(|x| x["name"] == name)
            .unwrap()
    };
    for (i, status, value) in [
        (0, "computed", "42"),
        (1, "cached", "42"),
        (2, "computed", "44"),
        (5, "cached", "44"),
        (6, "computed", "16"),
        (7, "computed", "17"),
    ] {
        assert_eq!(cell(i, "x")["status"], status);
        assert_eq!(cell(i, "y")["status"], status);
        assert_eq!(cell(i, "y")["value"], value);
        assert_eq!(cell(i, "show")["status"], "approval_required");
        if i != 0 {
            assert_eq!(cell(i, "z")["status"], "cached");
        }
    }
    for i in [3, 4, 8, 9] {
        assert!(rows[i]["error"].is_string(), "{}", rows[i]);
    }

    let tmp = tempfile::tempdir().unwrap();
    fs::write(tmp.path().join("book.shiki"), entry).unwrap();
    fs::write(
        tmp.path().join("modules.json"),
        r#"{"math":"pub fn value()->Int{1}"}"#,
    )
    .unwrap();
    let result = cli()
        .current_dir(tmp.path())
        .args([
            "notebook",
            "book.shiki",
            "--modules",
            "modules.json",
            "--approve",
            "show",
        ])
        .output()
        .unwrap();
    let report: Value = serde_json::from_slice(&result.stdout).unwrap();
    let show = report["cells"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["name"] == "show")
        .unwrap();
    assert_eq!(show["stdout"], "2\n");
}

#[test]
fn patch_parses_qualified_literals_in_the_target_alias_environment() {
    let result = session(
        "mcp",
        &[
            json!({"jsonrpc":"2.0","id":1,"method":"initialize"}),
            json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"shiki_inspect","arguments":{
                "source":"import geometry as g\nfn new()->g.Point { ?p }",
                "modules":{"geometry":"pub struct Point { pub x:Int }"}
            }}}),
        ],
    );
    let data: Value =
        serde_json::from_str(result[1]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    let edit = |replacement: &str| {
        json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"shiki_patch","arguments":{
            "source":"import geometry as g\nfn new()->g.Point { ?p }",
            "modules":{"geometry":"pub struct Point { pub x:Int }"},
            "patch":{"schemaVersion":2,"revisions":data["revisions"],
            "edits":[{"file":".","startByte":data["holes"][0]["startByte"],"hole":"p","replacement":replacement}]}
        }}})
    };
    let replies = session(
        "mcp",
        &[
            json!({"jsonrpc":"2.0","id":1,"method":"initialize"}),
            edit("g.Point { x:5 }"),
            edit("g.Point { x:5 } //"),
            edit("g.Point { y:5 }"),
        ],
    );
    assert_eq!(replies[1]["result"]["isError"], false, "{replies:?}");
    assert_eq!(replies[2]["result"]["isError"], true);
    assert_eq!(replies[3]["result"]["isError"], true);
}

#[test]
fn notebook_import_keys_use_the_same_unicode_normalization_as_the_parser() {
    let entry = "import math as é\nfn x()->Int { e\u{301}.value() }";
    let rows = session(
        "notebook",
        &[
            json!({"source":entry,"modules":{"math":"pub fn value()->Int{1}"}}),
            json!({"source":entry,"modules":{"math":"pub fn value()->Int{2}"}}),
        ],
    );
    assert_eq!(rows[0]["cells"][0]["value"], "1");
    assert_eq!(rows[1]["cells"][0]["value"], "2");
    assert_eq!(rows[1]["cells"][0]["status"], "computed");
}

#[test]
fn numerical_modules_in_notebook_and_inspection() {
    let source = r#"import std.special
import std.fft
import std.integrate
import std.autodiff
fn samples() -> F64 { fft.rfftfreq(4, 0.5).unwrap()[1] }
fn value() -> F64 { special.wofz(Complex(0.0, 0.0)).real().round() }
fn weight() -> F64 { integrate.gauss_legendre_nodes(1).unwrap().weights[0] }
fn tangent() -> F64 { autodiff.Dual.var_val(2.0).pow(2.0).der }"#;
    let rows = session("notebook", &[json!({"source":source})]);
    let cells = rows[0]["cells"]
        .as_array()
        .unwrap_or_else(|| panic!("{rows:?}"));
    for (name, expected) in [
        ("samples", "0.5"),
        ("value", "1"),
        ("weight", "2"),
        ("tangent", "4"),
    ] {
        assert!(
            cells
                .iter()
                .any(|c| c["name"] == name && c["value"] == expected),
            "{cells:?}"
        );
    }
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("case.shiki");
    fs::write(&file, source).unwrap();
    let out = cli()
        .args(["inspect", "--json"])
        .arg(&file)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let snapshot: Value = serde_json::from_slice(&out.stdout).unwrap();
    for name in ["std.fft", "std.special", "std.integrate", "std.autodiff"] {
        assert!(snapshot["revisions"][name].is_string());
    }
}
