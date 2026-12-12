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
    let result = cli().arg("inspect").arg(&file).output().unwrap();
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
