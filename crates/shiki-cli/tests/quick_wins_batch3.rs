//! Regression tests for Batch 3 CLI, native policy, package manager,
//! lint/LSP, JS parity, and FFI fixes:
//! #319, #325, #354 (JS), #393, #394, #401, #412, #423, #426.

// The CLI of these tests has no Stage 2, so their native builds ask for the
// deprecated bundle of the interpreter (ADR 0368). Machine code is compared
// with the interpreter by scripts/native_aot.py and the selfhost_* suites.
use lsp_server::Message;
use serde_json::{Value, json};
use std::{
    fs,
    io::{BufReader, Write},
    process::{Command, Output, Stdio},
};
use url::Url;

fn shiki(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_shiki"))
        .args(args)
        .output()
        .unwrap()
}

fn lsp_session(messages: Vec<Value>) -> Vec<Value> {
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
fn native_standalone_policy_validation_and_timeout_ms_319_325() {
    let dir = tempfile::tempdir().unwrap();

    // #319: standalone native binary with Environment/Random rejects unknown policy fields
    let env_src = dir.path().join("env_prog.shiki");
    fs::write(
        &env_src,
        r#"
async fn main() effects { Async, Environment, Console } {
  println((await Env.get("SHIKI_TEST_B3")).is_ok().to_string())
}
"#,
    )
    .unwrap();
    let env_bin = dir.path().join("env_prog");
    let build = shiki(&[
        "build",
        "--target",
        "native",
        "--pipeline",
        "legacy",
        "-o",
        env_bin.to_str().unwrap(),
        env_src.to_str().unwrap(),
    ]);
    assert!(
        build.status.success(),
        "{}",
        String::from_utf8_lossy(&build.stderr)
    );
    let bad_policy = dir.path().join("bad_policy.json");
    fs::write(
        &bad_policy,
        r#"{"environment": ["SHIKI_TEST_B3"], "totally_bogus_field": 123}"#,
    )
    .unwrap();
    let run_bad = Command::new(&env_bin)
        .args(["--policy", bad_policy.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(!run_bad.status.success());
    let err = String::from_utf8_lossy(&run_bad.stderr);
    assert!(err.contains("unknown field 'totally_bogus_field'"), "{err}");

    let dup_policy = dir.path().join("dup_policy.json");
    fs::write(
        &dup_policy,
        r#"{"environment": [], "environment": ["SHIKI_TEST_B3"]}"#,
    )
    .unwrap();
    let run_dup = Command::new(&env_bin)
        .args(["--policy", dup_policy.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(!run_dup.status.success());
    let dup_err = String::from_utf8_lossy(&run_dup.stderr);
    assert!(
        dup_err.contains("duplicate field 'environment'"),
        "{dup_err}"
    );

    let good_policy = dir.path().join("good_policy.json");
    fs::write(&good_policy, r#"{"environment": ["SHIKI_TEST_B3"]}"#).unwrap();
    let run_good = Command::new(&env_bin)
        .env("SHIKI_TEST_B3", "ok")
        .args(["--policy", good_policy.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        run_good.status.success(),
        "{}",
        String::from_utf8_lossy(&run_good.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&run_good.stdout), "true\n");

    // #325: native policy accepts timeout_ms and raises Task.sleep limit above 10s
    let sleep_src = dir.path().join("sleep_prog.shiki");
    fs::write(
        &sleep_src,
        r#"
async fn main() effects { Async, Clock, Console } {
  let r = await Task.timeout(25, Task.sleep(10500))
  match r {
    Err(msg) => println("outer:" + msg)
    Ok(Err(msg)) => println("inner:" + msg)
    Ok(Ok(_)) => println("ok")
  }
}
"#,
    )
    .unwrap();
    let timeout_policy = dir.path().join("timeout.json");
    fs::write(&timeout_policy, r#"{"timeout_ms": 20000}"#).unwrap();

    // Without policy: inner sleep rejects > 10 seconds immediately
    let without = shiki(&["run", "--target", "native", sleep_src.to_str().unwrap()]);
    assert!(
        without.status.success(),
        "{}",
        String::from_utf8_lossy(&without.stderr)
    );
    let out_without = String::from_utf8_lossy(&without.stdout);
    assert!(
        out_without.contains("inner:duration exceeds 10 seconds"),
        "{out_without}"
    );

    // With timeout_ms: 20000: Task.sleep(10500) is accepted and outer 25ms timeout fires
    let with_pol = shiki(&[
        "run",
        "--target",
        "native",
        "--policy",
        timeout_policy.to_str().unwrap(),
        sleep_src.to_str().unwrap(),
    ]);
    assert!(
        with_pol.status.success(),
        "{}",
        String::from_utf8_lossy(&with_pol.stderr)
    );
    let out_with = String::from_utf8_lossy(&with_pol.stdout);
    assert!(out_with.starts_with("outer:"), "{out_with}");
}

#[test]
fn lint_macro_gensyms_and_lsp_import_fix_and_struct_completion_393_394_412() {
    let dir = tempfile::tempdir().unwrap();

    // #393: macro unused vars must not leak internal $m... gensyms
    let macro_file = dir.path().join("macro_lint.shiki");
    fs::write(
        &macro_file,
        "macro m(a: Int, _b: Int) -> Int {\n  let unused_local = 99\n  a\n}\n\nfn main() {\n  let _ = m!(1, 2) + m!(3, 4)\n}\n",
    )
    .unwrap();
    let lint_out = shiki(&["lint", "--format", "json", macro_file.to_str().unwrap()]);
    assert!(
        lint_out.status.success(),
        "stdout={} stderr={}",
        String::from_utf8_lossy(&lint_out.stdout),
        String::from_utf8_lossy(&lint_out.stderr)
    );
    let report: Value = serde_json::from_slice(&lint_out.stdout).unwrap();
    let warnings = report["diagnostics"].as_array().unwrap();
    assert!(
        warnings
            .iter()
            .all(|w| !w["message"].as_str().unwrap_or("").contains("$m")),
        "{warnings:?}"
    );

    // #394: LSP quick fix for unused selected import with inline comment keeps valid syntax
    let helper = dir.path().join("helper.shiki");
    fs::write(
        &helper,
        "pub fn f1() -> Int { 1 }\npub fn f2() -> Int { 2 }\n",
    )
    .unwrap();
    let main_file = dir.path().join("main.shiki");
    let main_text = "import helper.{f1 /* c */, f2}\nfn main() { let _ = f2() }\n";
    fs::write(&main_file, main_text).unwrap();
    let main_uri = Url::from_file_path(&main_file).unwrap().to_string();
    let responses = lsp_session(vec![
        json!({"id":1,"method":"initialize","params":{"capabilities":{}}}),
        json!({"method":"initialized","params":{}}),
        json!({"method":"textDocument/didOpen","params":{"textDocument":{"uri":main_uri,"languageId":"shiki","version":1,"text":main_text}}}),
        json!({"id":2,"method":"textDocument/codeAction","params":{"textDocument":{"uri":main_uri},"range":{"start":{"line":0,"character":15},"end":{"line":0,"character":17}},"context":{"diagnostics":[]}}}),
        json!({"id":3,"method":"shutdown"}),
        json!({"method":"exit"}),
    ]);
    let action_res = responses.iter().find(|r| r["id"] == 2).unwrap();
    let actions = action_res["result"].as_array().unwrap();
    let remove = actions
        .iter()
        .find(|a| a["title"] == "Remove the unused import")
        .expect("expected Remove the unused import quick fix");
    let edits = remove["edit"]["changes"][&main_uri].as_array().unwrap();
    let mut edited = main_text.to_owned();
    let mut byte_edits: Vec<(usize, usize, &str)> = edits
        .iter()
        .map(|e| {
            let s = e["range"]["start"]["character"].as_u64().unwrap() as usize;
            let en = e["range"]["end"]["character"].as_u64().unwrap() as usize;
            (s, en, e["newText"].as_str().unwrap())
        })
        .collect();
    byte_edits.sort_by_key(|a| std::cmp::Reverse(a.0));
    for (s, en, rep) in byte_edits {
        edited.replace_range(s..en, rep);
    }
    assert!(
        shiki_syntax::parse(&edited).is_ok(),
        "quick fix produced invalid syntax: {edited:?}"
    );
    assert!(
        edited.contains("f2") && !edited.contains("f1"),
        "{edited:?}"
    );

    // #412: dot completion right after struct literal `S { val: 2 }.` offers field `val`
    let comp_file = dir.path().join("struct_comp.shiki");
    let comp_text = "struct S { val: Int }\nfn main() {\n  let _ = S { val: 2 }.\n}\n";
    fs::write(&comp_file, comp_text).unwrap();
    let comp_uri = Url::from_file_path(&comp_file).unwrap().to_string();
    let comp_responses = lsp_session(vec![
        json!({"id":1,"method":"initialize","params":{"capabilities":{}}}),
        json!({"method":"initialized","params":{}}),
        json!({"method":"textDocument/didOpen","params":{"textDocument":{"uri":comp_uri,"languageId":"shiki","version":1,"text":comp_text}}}),
        json!({"id":2,"method":"textDocument/completion","params":{"textDocument":{"uri":comp_uri},"position":{"line":2,"character":23}}}),
        json!({"id":3,"method":"shutdown"}),
        json!({"method":"exit"}),
    ]);
    let comp_res = comp_responses.iter().find(|r| r["id"] == 2).unwrap();
    let items = comp_res["result"].as_array().unwrap();
    let labels: Vec<&str> = items.iter().filter_map(|it| it["label"].as_str()).collect();
    assert!(
        labels.contains(&"val"),
        "expected field 'val' in {labels:?}"
    );
    assert!(
        !labels.contains(&"abs"),
        "unexpected global method 'abs' in {labels:?}"
    );
}

#[test]
fn shiki_add_package_flag_for_hyphenated_library_401() {
    let dir = tempfile::tempdir().unwrap();
    let reg = dir.path().join("registry");
    fs::create_dir_all(&reg).unwrap();
    let lib = dir.path().join("my-cool-lib");
    let app = dir.path().join("app");

    let new_lib = shiki(&["new", lib.to_str().unwrap(), "--lib"]);
    assert!(
        new_lib.status.success(),
        "{}",
        String::from_utf8_lossy(&new_lib.stderr)
    );
    fs::write(lib.join("src/lib.shiki"), "pub fn answer() -> Int { 42 }\n").unwrap();
    let pub_lib = shiki(&[
        "publish",
        lib.to_str().unwrap(),
        "--registry",
        reg.to_str().unwrap(),
    ]);
    assert!(
        pub_lib.status.success(),
        "{}",
        String::from_utf8_lossy(&pub_lib.stderr)
    );

    let new_app = shiki(&["new", app.to_str().unwrap()]);
    assert!(
        new_app.status.success(),
        "{}",
        String::from_utf8_lossy(&new_app.stderr)
    );
    let add_out = Command::new(env!("CARGO_BIN_EXE_shiki"))
        .current_dir(&app)
        .args([
            "add",
            "my_cool_lib",
            "--package",
            "my-cool-lib",
            "--version",
            "^0.1",
            "--registry",
            reg.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        add_out.status.success(),
        "{}",
        String::from_utf8_lossy(&add_out.stderr)
    );
    let manifest = fs::read_to_string(app.join("shiki.toml")).unwrap();
    assert!(
        manifest.contains("my_cool_lib") && manifest.contains("package = \"my-cool-lib\""),
        "{manifest}"
    );

    let lock_app = Command::new(env!("CARGO_BIN_EXE_shiki"))
        .current_dir(&app)
        .args(["lock", "--registry", reg.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        lock_app.status.success(),
        "{}",
        String::from_utf8_lossy(&lock_app.stderr)
    );
    fs::write(
        app.join("src/main.shiki"),
        "import my_cool_lib\nfn main() effects { Console } { println(my_cool_lib.answer()) }\n",
    )
    .unwrap();
    let run_app = Command::new(env!("CARGO_BIN_EXE_shiki"))
        .current_dir(&app)
        .args(["run", "--registry", reg.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        run_app.status.success(),
        "{}",
        String::from_utf8_lossy(&run_app.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&run_app.stdout), "42\n");
}

#[test]
fn ffi_rejects_private_struct_fields_and_python_f32_overflow_parity_423_426() {
    let dir = tempfile::tempdir().unwrap();

    // #423: FFI rejects pub struct with private fields
    let secret_src = dir.path().join("secret.shiki");
    fs::write(
        &secret_src,
        r#"
pub struct Token { pub id: Int, secret: String }
pub fn make_token(id: Int) -> Token { Token { id: id, secret: "TOP_SECRET" } }
pub fn get_id(t: Token) -> Int { t.id }
"#,
    )
    .unwrap();
    for args in [
        vec![
            "build",
            secret_src.to_str().unwrap(),
            "--target",
            "wit",
            "--format",
            "json",
        ],
        vec![
            "build",
            secret_src.to_str().unwrap(),
            "--bindings",
            "python",
            "--format",
            "json",
        ],
    ] {
        let out = shiki(&args);
        assert!(!out.status.success(), "expected failure for {args:?}");
        let diag: Value = serde_json::from_slice(&out.stderr).unwrap();
        assert_eq!(diag["code"], "SHK-B001", "{diag}");
        assert!(
            diag["message"]
                .as_str()
                .unwrap_or("")
                .contains("private fields"),
            "{diag}"
        );
    }

    // #426: Python bindings saturate composite F32 overflow to inf, matching top-level F32
    let f32_src = dir.path().join("f32_mod.shiki");
    fs::write(
        &f32_src,
        r#"
pub struct Pair { pub f: F32, pub s: String }
pub fn top_f32(x: F32) -> F32 { x }
pub fn struct_f32(p: Pair) -> Pair { p }
"#,
    )
    .unwrap();
    let py_build = Command::new(env!("CARGO_BIN_EXE_shiki"))
        .current_dir(dir.path())
        .args(["build", "f32_mod.shiki", "--bindings", "python"])
        .output()
        .unwrap();
    assert!(
        py_build.status.success(),
        "{}",
        String::from_utf8_lossy(&py_build.stderr)
    );
    let py_check = Command::new("python3")
        .current_dir(dir.path())
        .args([
            "-c",
            "import math, f32_mod as m\n\
             assert math.isinf(m.top_f32(1e300)) and m.top_f32(1e300) > 0\n\
             p = m.struct_f32(m.Pair(1e300, 'a'))\n\
             assert math.isinf(p.f) and p.f > 0 and p.s == 'a'\n\
             p_neg = m.struct_f32(m.Pair(-1e300, 'b'))\n\
             assert math.isinf(p_neg.f) and p_neg.f < 0 and p_neg.s == 'b'\n",
        ])
        .output()
        .unwrap();
    assert!(
        py_check.status.success(),
        "stdout={} stderr={}",
        String::from_utf8_lossy(&py_check.stdout),
        String::from_utf8_lossy(&py_check.stderr)
    );
}

#[test]
fn js_backend_time_rfc3339_and_zone_validation_parity_354() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("time_js.shiki");
    fs::write(
        &src,
        r#"
import std.time
fn main() effects { Console } {
  assert time.parse("2024-01-01T00:00:00-00:00").is_ok()
  assert time.parse("2024-01-01T00:00:00z").is_ok()
  assert time.parse_with("2024-01-01 00:00:00 +09:00", "%Y-%m-%d %H:%M:%S %:z", "Not/A_Zone").is_err()
  println("ok")
}
"#,
    )
    .unwrap();
    let out = shiki(&["run", "--target", "js", src.to_str().unwrap()]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&out.stdout), "ok\n");
}
