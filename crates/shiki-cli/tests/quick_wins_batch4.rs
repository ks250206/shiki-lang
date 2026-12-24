//! Regression tests for Batch 4 CLI, backend parity, lint, LSP, JS, and WIT fixes:
//! #295, #322, #405, #407, #411, #417, #424, #430.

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

fn has_node() -> bool {
    Command::new("node")
        .arg("--version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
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
fn nan_sign_bit_and_atomic_f64_parity_295_322() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("nan_parity.shiki");
    fs::write(
        &src,
        r#"
fn mk(n: Int) -> F64 { n.to_f64() }

async fn main() effects { Async, Console } {
  let nan = 0.0 / 0.0
  let neg = -nan
  let zero = mk(0)
  let one = mk(1)
  let rt_div = zero / zero
  let inf = one / zero
  let rt_sub = inf - inf
  let mut acc = inf
  acc -= inf
  let arr = [inf] - [inf]
  println(nan.total_cmp(nan).to_string())
  println(neg.total_cmp(nan).to_string())
  println(nan.total_cmp(neg).to_string())
  println((-0.0).total_cmp(0.0).to_string())
  println(rt_div.total_cmp(nan).to_string())
  println((-rt_div).total_cmp(nan).to_string())
  println(rt_sub.total_cmp(nan).to_string())
  println(acc.total_cmp(nan).to_string())
  println(arr[0].total_cmp(nan).to_string())
  let af = (await Atomic.new(0.0 / 0.0)).unwrap()
  let neg_nan = -(0.0 / 0.0)
  println(await Atomic.compare_exchange(af, neg_nan, 1.0))
  println(await Atomic.load(af))
  println(await Atomic.compare_exchange(af, 0.0 / 0.0, 2.0))
  println(await Atomic.load(af))
}
"#,
    )
    .unwrap();

    let interp = shiki(&["run", src.to_str().unwrap()]);
    assert!(
        interp.status.success(),
        "{}",
        String::from_utf8_lossy(&interp.stderr)
    );
    let expected = "0\n-1\n1\n-1\n0\n-1\n0\n0\n0\nOk(false)\nOk(NaN)\nOk(true)\nOk(2)\n";
    assert_eq!(String::from_utf8_lossy(&interp.stdout), expected);

    let native_bin = dir.path().join("nan_parity");
    let build_native = shiki(&[
        "build",
        "--target",
        "native",
        "--pipeline",
        "legacy",
        "-o",
        native_bin.to_str().unwrap(),
        src.to_str().unwrap(),
    ]);
    assert!(
        build_native.status.success(),
        "{}",
        String::from_utf8_lossy(&build_native.stderr)
    );
    let run_native = Command::new(&native_bin).output().unwrap();
    assert!(
        run_native.status.success(),
        "{}",
        String::from_utf8_lossy(&run_native.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&run_native.stdout), expected);

    if has_node() {
        let js_out = dir.path().join("nan_parity.mjs");
        let build_js = shiki(&[
            "build",
            "--target",
            "js",
            "-o",
            js_out.to_str().unwrap(),
            src.to_str().unwrap(),
        ]);
        assert!(
            build_js.status.success(),
            "{}",
            String::from_utf8_lossy(&build_js.stderr)
        );
        let run_js = Command::new("node").arg(&js_out).output().unwrap();
        assert!(
            run_js.status.success(),
            "{}",
            String::from_utf8_lossy(&run_js.stderr)
        );
        assert_eq!(String::from_utf8_lossy(&run_js.stdout), expected);
    }
}

#[test]
fn lint_fix_and_unused_import_shadowing_405_407() {
    let dir = tempfile::tempdir().unwrap();

    // #405: shiki lint --fix applies W001/W003/W004/W005 fixes automatically
    let fix_file = dir.path().join("fixme.shiki");
    fs::write(
        &fix_file,
        "import std.math\n\nfn helper(unused_param: Int) {\n  let unused_local = 1\n  let mut x = true\n  let _ = x\n}\n\nfn main() {\n  helper(1)\n}\n",
    )
    .unwrap();
    let out = shiki(&["lint", "--fix", fix_file.to_str().unwrap()]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let fixed = fs::read_to_string(&fix_file).unwrap();
    assert!(
        !fixed.contains("import std.math"),
        "W005 should remove unused import:\n{fixed}"
    );
    assert!(
        fixed.contains("_unused_param"),
        "W001 should prefix unused param:\n{fixed}"
    );
    assert!(
        fixed.contains("_unused_local"),
        "W003 should prefix unused local:\n{fixed}"
    );
    assert!(
        !fixed.contains("let mut x"),
        "W004 should drop mut:\n{fixed}"
    );
    let recheck = shiki(&["lint", "--format", "json", fix_file.to_str().unwrap()]);
    assert!(recheck.status.success());
    let json_out: Value = serde_json::from_slice(&recheck.stdout).unwrap();
    assert_eq!(
        json_out["diagnostics"].as_array().unwrap().len(),
        0,
        "{json_out}"
    );

    // Overlapping selected-import fixes finish in a single `lint --fix` run (Opus P2-5)
    let multi_file = dir.path().join("multi_import.shiki");
    fs::write(
        &multi_file,
        "import std.url.{encode, decode, parse}\n\nfn main() {\n  let _ = encode(\"hi\")\n}\n",
    )
    .unwrap();
    let multi_out = shiki(&["lint", "--fix", multi_file.to_str().unwrap()]);
    assert!(
        multi_out.status.success(),
        "single lint --fix should clean all unused selected imports:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&multi_out.stdout),
        String::from_utf8_lossy(&multi_out.stderr)
    );
    let multi_fixed = fs::read_to_string(&multi_file).unwrap();
    assert!(
        multi_fixed.contains("import std.url.{encode}")
            && !multi_fixed.contains("decode")
            && !multi_fixed.contains("parse"),
        "{multi_fixed}"
    );

    // #407: local variable with the same name as an unused import must NOT hide W005
    let shadow_file = dir.path().join("shadow.shiki");
    fs::write(
        &shadow_file,
        "import std.math\n\nfn main() {\n  let math = 42\n  let _ = math\n}\n",
    )
    .unwrap();
    let shadow_lint = shiki(&["lint", "--format", "json", shadow_file.to_str().unwrap()]);
    let shadow_json: Value = serde_json::from_slice(&shadow_lint.stdout).unwrap();
    let codes: Vec<&str> = shadow_json["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|f| f["code"].as_str())
        .collect();
    assert!(
        codes.contains(&"SHK-W005"),
        "expected SHK-W005 when import is shadowed: {shadow_json}"
    );

    // Conversely, a genuinely used import must NOT trigger W005
    let used_file = dir.path().join("used.shiki");
    fs::write(
        &used_file,
        "import std.math\n\nfn main() {\n  let _ = math.erf(1.0)\n}\n",
    )
    .unwrap();
    let used_lint = shiki(&["lint", "--format", "json", used_file.to_str().unwrap()]);
    assert!(
        used_lint.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&used_lint.stdout),
        String::from_utf8_lossy(&used_lint.stderr)
    );
    let used_json: Value = serde_json::from_slice(&used_lint.stdout).unwrap();
    assert_eq!(
        used_json["diagnostics"].as_array().unwrap().len(),
        0,
        "{used_json}"
    );
}

#[test]
fn lsp_rename_expands_struct_literal_and_pattern_shorthands_411() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("shorthand.shiki");
    let source = "struct Point { x: Int, y: Int }\n\nfn main() {\n  let x = 1\n  let p = Point { x, y: 2 }\n  let Point { x: a, y: _ } = p\n  let _ = a\n  match p {\n    Point { x, y: _ } => {\n      let _ = x\n    }\n  }\n}\n";
    fs::write(&file, source).unwrap();
    let uri = Url::from_file_path(&file).unwrap().to_string();

    // Rename `let x = 1` (line 3, col 6) -> `val`
    let answers = lsp_session(vec![
        json!({ "id": 1, "method": "initialize", "params": { "capabilities": {} } }),
        json!({ "method": "initialized", "params": {} }),
        json!({
            "method": "textDocument/didOpen",
            "params": { "textDocument": { "uri": uri, "languageId": "shiki", "version": 1, "text": source } }
        }),
        json!({
            "id": 2,
            "method": "textDocument/rename",
            "params": {
                "textDocument": { "uri": uri },
                "position": { "line": 3, "character": 6 },
                "newName": "val"
            }
        }),
        json!({
            "id": 3,
            "method": "textDocument/rename",
            "params": {
                "textDocument": { "uri": uri },
                "position": { "line": 8, "character": 12 },
                "newName": "px"
            }
        }),
        json!({
            "id": 5,
            "method": "textDocument/rename",
            "params": {
                "textDocument": { "uri": uri },
                "position": { "line": 3, "character": 6 },
                "newName": "x"
            }
        }),
        json!({ "id": 4, "method": "shutdown", "params": null }),
        json!({ "method": "exit", "params": null }),
    ]);

    let apply_edits = |src: &str, id: i64| -> String {
        let resp = answers.iter().find(|m| m["id"] == id).unwrap();
        let edits = resp["result"]["changes"][&uri]
            .as_array()
            .unwrap_or_else(|| panic!("rename id={id} failed: {resp}"));
        let line_offsets: Vec<usize> = std::iter::once(0)
            .chain(src.match_indices('\n').map(|(i, _)| i + 1))
            .collect();
        let mut ranges: Vec<(usize, usize, &str)> = edits
            .iter()
            .map(|e| {
                let s = line_offsets[e["range"]["start"]["line"].as_u64().unwrap() as usize]
                    + e["range"]["start"]["character"].as_u64().unwrap() as usize;
                let end = line_offsets[e["range"]["end"]["line"].as_u64().unwrap() as usize]
                    + e["range"]["end"]["character"].as_u64().unwrap() as usize;
                (s, end, e["newText"].as_str().unwrap())
            })
            .collect();
        ranges.sort_by_key(|a| std::cmp::Reverse(a.0));
        let mut out = src.to_owned();
        for (s, end, text) in ranges {
            out.replace_range(s..end, text);
        }
        out
    };

    let renamed_lit = apply_edits(source, 2);
    assert!(
        renamed_lit.contains("let val = 1") && renamed_lit.contains("Point { x: val, y: 2 }"),
        "expected shorthand literal expansion:\n{renamed_lit}"
    );
    fs::write(&file, &renamed_lit).unwrap();
    let check1 = shiki(&["check", file.to_str().unwrap()]);
    assert!(
        check1.status.success(),
        "renamed struct literal should check:\n{}\n{}",
        renamed_lit,
        String::from_utf8_lossy(&check1.stderr)
    );

    let renamed_pat = apply_edits(source, 3);
    assert!(
        renamed_pat.contains("Point { x: px, y: _ } =>") && renamed_pat.contains("let _ = px"),
        "expected shorthand pattern expansion:\n{renamed_pat}"
    );
    fs::write(&file, &renamed_pat).unwrap();
    let check2 = shiki(&["check", file.to_str().unwrap()]);
    assert!(
        check2.status.success(),
        "renamed struct pattern should check:\n{}\n{}",
        renamed_pat,
        String::from_utf8_lossy(&check2.stderr)
    );

    // Renaming to the same name is a no-op (does not expand shorthand to `x: x`) (Opus P2-14)
    let noop_resp = answers.iter().find(|m| m["id"] == 5).unwrap();
    assert_eq!(
        noop_resp["result"]["changes"][&uri]
            .as_array()
            .unwrap()
            .len(),
        0,
        "{noop_resp}"
    );
}

#[test]
fn js_narrow_array_compound_assign_417() {
    if !has_node() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("narrow_assign.shiki");
    fs::write(
        &src,
        r#"
struct Boxed { d: Array[Quantity[F64, Meter]] }

fn main() effects { Console } {
  let mut a: Array[F16] = [1.0f16]
  a[0] += 0.0001f16
  println(a[0].to_f64().to_string())

  let mut b: Array[BF16] = [1.0bf16]
  b[0] += 0.001bf16
  println(b[0].to_f64().to_string())

  let mut c: Array[F32] = [1.0f32]
  c[0] += 0.00000001f32
  println(c[0].to_f64().to_string())

  let mut m: Array[Array[F16]] = [[1.0f16]]
  m[0][0] += 0.0001f16
  println(m[0][0].to_f64().to_string())

  let mut bx = Boxed { d: [Quantity[F64, Meter](4.0)] }
  bx.d *= Quantity[F64, One](5.0)
  println(bx.d)
}
"#,
    )
    .unwrap();

    let interp = shiki(&["run", src.to_str().unwrap()]);
    assert!(
        interp.status.success(),
        "{}",
        String::from_utf8_lossy(&interp.stderr)
    );
    let js_out = dir.path().join("narrow_assign.mjs");
    let build = shiki(&[
        "build",
        "--target",
        "js",
        "-o",
        js_out.to_str().unwrap(),
        src.to_str().unwrap(),
    ]);
    assert!(
        build.status.success(),
        "{}",
        String::from_utf8_lossy(&build.stderr)
    );
    let run_js = Command::new("node").arg(&js_out).output().unwrap();
    assert!(
        run_js.status.success(),
        "{}",
        String::from_utf8_lossy(&run_js.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&run_js.stdout),
        String::from_utf8_lossy(&interp.stdout)
    );
}

#[test]
fn wit_bindings_escaping_and_deduplication_430() {
    let dir = tempfile::tempdir().unwrap();

    // #430: shiki wit-bindings escapes prelude/keyword record names and deduplicates colliding names
    let wit_file = dir.path().join("tricky.wit");
    fs::write(
        &wit_file,
        r#"
package demo:tricky@0.1.0;

world host {
  record int {
    %for: s64,
    wit-for: s64,
  }
  record %result {
    value: int,
  }
  export %for: func(x: int) -> %result;
  export wit-for: func(x: %result) -> s64;
}
"#,
    )
    .unwrap();
    let out_file = dir.path().join("tricky.shiki");
    let bind = shiki(&[
        "wit-bindings",
        wit_file.to_str().unwrap(),
        "-o",
        out_file.to_str().unwrap(),
    ]);
    assert!(
        bind.status.success(),
        "wit-bindings failed:\n{}",
        String::from_utf8_lossy(&bind.stderr)
    );
    let generated = fs::read_to_string(&out_file).unwrap();
    let check = shiki(&["check", out_file.to_str().unwrap()]);
    assert!(
        check.status.success(),
        "generated WIT bindings failed `shiki check`:\n{}\n{}",
        generated,
        String::from_utf8_lossy(&check.stderr)
    );
}
