//! Issue #858. Test the optimized self-hosted emitter, including its
//! generated JS, independently of the Rust bootstrap emitter.
use super::{build_js_core, has_stage2, observed, run_node_module, shiki_cmd, stage2_bin};
use std::{fs, path::Path, process::Command};

fn compare(dir: &Path, source: &str, trap: Option<&str>) -> String {
    fs::write(dir.join("main.shiki"), source).unwrap();
    let stage = stage2_bin();
    let reference = shiki_cmd(dir, None)
        .args([
            "run",
            "main.shiki",
            "--target",
            "interpreter",
            "--format=json",
        ])
        .output()
        .unwrap();
    let expected = observed(&reference, "interpreter");
    assert_eq!(expected.2.as_ref().map(|x| x.0.as_str()), trap, "{source}");
    let module = build_js_core(dir, stage.as_deref(), "core", "loops.mjs");
    assert_eq!(
        run_node_module(dir, &module, "optimized JS"),
        expected,
        "{source}"
    );
    fs::read_to_string(module).unwrap()
}

#[test]
fn linear_array_work_and_exact_numeric_results() {
    if !has_stage2() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let source = include_str!("../fixtures/core-js-loops.shiki");
    let code = compare(dir, source, None);
    let functions = code.split_once("function $f0(").unwrap().1;
    assert!(functions.contains(": while (true) {"));
    assert!(functions.contains("continue L"));
    assert!(functions.contains("=coreAdd("));
    assert!(functions.contains("=coreInt(big("));
    assert!(functions.contains("=canonF64("));
    // Count elements copied, not wall time. The same check runs on slow CI
    // hosts and catches a quadratic copy inside a nominally owned loop.
    let instrumented = format!(
        "{code}\n{}",
        r#"
let copied = 0, pushes = 0, writes = 0;
const buffer = coreBuffer, append = corePush, put = coreUpdate, make = array;
coreBuffer = a => { copied += a.length; return buffer(a); };
array = (a,s) => { copied += a.length; return make(a,s); };
corePush = (...args) => { pushes++; return append(...args); };
coreUpdate = (...args) => { writes++; return put(...args); };
export function counts() {
  const result = [copied, pushes, writes];
  copied = pushes = writes = 0;
  return result;
}
"#
    );
    fs::write(dir.join("instrumented.mjs"), instrumented).unwrap();
    let out = Command::new("node")
        .current_dir(dir)
        .args([
            "--input-type=module",
            "-e",
            r#"
import assert from 'node:assert/strict';
import * as m from './instrumented.mjs';
for (const n of [8000, 32000]) {
  for (const run of [m.pushes, m.updates]) {
    assert.equal(await run(BigInt(n)), BigInt(n*2-1));
    const [copied, pushes, writes] = m.counts();
    assert.ok(copied < 8*n, String(copied));
    assert.equal(pushes, n);
    assert.equal(writes, run === m.updates ? n : 0);
  }
}
assert.equal(await m.lcg(2000000n), 998878813n);
"#,
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn snapshots_and_structured_exits() {
    if !has_stage2() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let code = compare(
        tmp.path(),
        include_str!("../fixtures/core-js-snapshots.shiki"),
        None,
    );
    assert!(code.contains("break B"));
    assert!(code.contains("continue L"));
    assert!(code.contains("=corePush("));
    assert!(code.contains("=coreUpdate("));
    assert!(!code.contains("switch (pc)"));
}

#[test]
fn standalone_float_loop_and_lane_widening() {
    if !has_stage2() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let code = compare(
        tmp.path(),
        r#"pub fn floats(n: Int) -> F64 {
  let mut a = [1.0]
  let mut x = 0.25
  for i in 0..<n {
    x = 3.99 * x * (1.0 - x)
    a = a.push(x)
    a[i] = x
  }
  a[0] + a[n]
}
fn main() effects { Console } { println(floats(100)) }"#,
        None,
    );
    assert!(code.contains("=canonF64("));
    assert!(code.contains("=coreUpdate("));
}

#[test]
fn loop_integer_boundaries_and_diagnostics() {
    if !has_stage2() {
        return;
    }
    let cases = [
        ("9007199254740991", "x + 1", None),
        ("-9007199254740991", "x + -1", None),
        ("Int.MAX", "x + 1", Some("SHK-R001")),
        ("Int.MIN", "x + -1", Some("SHK-R001")),
        ("Int.MIN", "x / -1", Some("SHK-R001")),
        ("Int.MIN", "x % -1", Some("SHK-R001")),
        ("Int.MAX", "x * 2", Some("SHK-R001")),
        ("-11", "x / 3", None),
        ("-11", "x % 3", None),
        ("7", "x / 0", Some("SHK-R002")),
        ("7", "x % 0", Some("SHK-R002")),
    ];
    for (initial, expr, trap) in cases {
        let tmp = tempfile::tempdir().unwrap();
        let src = format!(
            "pub fn calc(x0: Int, n: Int) -> Int {{
  let mut x = x0
  for _ in 0..<n {{ x = {expr} }}
  x
}}
fn main() effects {{ Console }} {{
  println((Int.MIN, Int.MAX, 9007199254740992, 9007199254740993))
  println(calc({initial}, 2))
}}"
        );
        compare(tmp.path(), &src, trap);
    }
}

#[test]
fn checked_update_and_contract_spans() {
    if !has_stage2() {
        return;
    }
    for (index, code) in [("-1", "SHK-R007"), ("2", "SHK-R007"), ("3", "SHK-R004")] {
        let tmp = tempfile::tempdir().unwrap();
        let source = r#"pub fn put(k: Int) -> Int requires k < 3 {
  let mut a = [1, 2]
  for i in 0..<2 { a[k] = i }
  a[1]
}
fn main() effects { Console } { println(put(INDEX)) }"#
            .replace("INDEX", index);
        let js = compare(tmp.path(), &source, Some(code));
        assert!(js.contains("=coreUpdate("));
    }
}

#[test]
fn unwind_and_effect_handlers_keep_snapshots() {
    if !has_stage2() {
        return;
    }
    for index in ["-1", "2", "9007199254740993"] {
        let tmp = tempfile::tempdir().unwrap();
        let src = r#"effect See(a: Array[Int]) -> Int
fn work() effects { See, Console } {
  let mut a = [11, 12]
  for i in 0..<2 {
    let old = a
    defer { println(old) }
    println(See(a))
    a[i] = i
    if i == 1 { a[INDEX] = 5 }
  }
}
fn main() effects { Console } {
  See.handle(work, fn(a: Array[Int]) { a[0] })
}"#
        .replace("INDEX", index);
        let code = compare(tmp.path(), &src, Some("SHK-R007"));
        assert!(code.contains("switch (pc)"));
    }
}
