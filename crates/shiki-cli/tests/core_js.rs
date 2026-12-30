//! End-to-end Core ESM comparisons (ADR 0271).
use serde_json::Value;
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

fn cli(dir: &Path, text: &str, target: &str, pipeline: &str, command: &str) -> Output {
    fs::write(dir.join("case.shiki"), text).unwrap();
    Command::new(env!("CARGO_BIN_EXE_shiki"))
        .current_dir(dir)
        .env("SHIKI_BACKTRACE", "1")
        .env("SHIKI_PIPELINE_TRACE", "trace")
        .args([
            command,
            "case.shiki",
            "--format=json",
            "--target",
            target,
            "--pipeline",
            pipeline,
        ])
        .output()
        .unwrap()
}
fn compare(text: &str, stdout: &str, trap: Option<(&str, &str)>) {
    let tmp = tempfile::tempdir().unwrap();
    let run = |t| cli(tmp.path(), text, t, "core", "run");
    let js = run("js");
    let reference = run("interpreter");
    assert_eq!(js.stdout, stdout.as_bytes(), "{js:?}");
    assert_eq!(reference.stdout, js.stdout);
    assert_eq!(reference.stderr, js.stderr);
    assert_eq!(js.status.success(), trap.is_none(), "{js:?}");
    if let Some((code, needle)) = trap {
        let d: Value = serde_json::from_slice(&js.stderr).unwrap();
        let start = text.find(needle).unwrap();
        assert_eq!(d["code"], code);
        assert_eq!(d["span"]["startByte"], start);
        assert_eq!(d["span"]["endByte"], start + needle.len());
        assert!(d["backtrace"].is_array());
    }
}
#[test]
fn scalar_assertions_keep_operands_with_and_without_the_collection_prelude() {
    let tmp = tempfile::tempdir().unwrap();
    for source in [
        "fn main() { let z = Complex.one(); assert 2 == 3 }",
        "fn main() { let z = Complex.one(); let b = Bytes.empty(); assert 2 == 3 }",
    ] {
        for target in ["interpreter", "js"] {
            let result = cli(tmp.path(), source, target, "core", "run");
            assert!(!result.status.success(), "{target}: {result:?}");
            let diagnostic: Value = serde_json::from_slice(&result.stderr).unwrap();
            assert_eq!(diagnostic["code"], "SHK-R003", "{target}: {diagnostic}");
            assert_eq!(
                diagnostic["message"], "assertion failed: left == right; left: 2, right: 3",
                "{target}: {diagnostic}"
            );
        }
    }
}

#[test]
fn arguments_and_unwind_keep_first_fault() {
    let src = format!("\u{feff}// 式\r\n{}", FAULT.replace('\n', "\r\n"));
    compare(&src, "1\n7\n6\n8\n", Some(("SHK-R007", "i + 2")));
}
#[test]
fn postcondition_after_early_return() {
    compare(CONTRACT, "6\n3\n2\n", Some(("SHK-R004", "result > x")));
    compare(
        &CONTRACT.replace("return x", "return x + 1"),
        "6\n6\n2\n",
        None,
    );
}
#[test]
fn arguments_dyn_captures_views_and_question_mark() {
    compare(ORDER, "1\n2\n1\n2\n7\nOk(10)\n8\n7\nErr(0)\n", None);
}
#[test]
fn depth_and_checked_arithmetic() {
    compare(
        "fn recur() -> Int { recur() }\nfn main() { let x = recur() }",
        "",
        Some(("SHK-R005", "recur")),
    );
    for (expr, code) in [("Int.MAX + 1", "SHK-R001"), ("1 / 0", "SHK-R002")] {
        compare(
            &format!("fn main() {{ let x = {expr} }}"),
            "",
            Some((code, expr)),
        );
    }
}
#[test]
fn autodiff_is_selected_before_execution() {
    let tmp = tempfile::tempdir().unwrap();
    for (target, pipeline) in [
        ("interpreter", "legacy"),
        ("native", "legacy"),
        ("js", "auto"),
        ("js", "legacy"),
    ] {
        let result = cli(tmp.path(), AD, target, pipeline, "run");
        assert!(result.status.success(), "{result:?}");
        // All four analytic results are exactly representable (zero error).
        assert_eq!(
            result.stdout,
            b"Ok([12, 10])\nOk((21, [12, 10]))\nOk([2, 2])\nOk(12)\n"
        );
    }
    let build = cli(tmp.path(), AD, "js", "auto", "build");
    assert!(build.status.success(), "{build:?}");
    assert_eq!(
        node(tmp.path(), "await (await import('./case.js')).main()"),
        "Ok([12, 10])\nOk((21, [12, 10]))\nOk([2, 2])\nOk(12)\n"
    );
    let refused = cli(tmp.path(), AD, "js", "core", "run");
    assert!(!refused.status.success() && refused.stdout.is_empty());
    assert_eq!(
        serde_json::from_slice::<Value>(&refused.stderr).unwrap()["code"],
        "SHK-B001"
    );
    let trace = fs::read_to_string(tmp.path().join("trace")).unwrap();
    assert!(trace.lines().any(|l| l.contains("js")
        && l.contains("legacy_fallback")
        && l.contains("core_unsupported")));
}
fn node(dir: &Path, script: &str) -> String {
    let o = Command::new("node")
        .current_dir(dir)
        .args(["--input-type=module", "-e", script])
        .output()
        .unwrap();
    assert!(o.status.success() && o.stderr.is_empty(), "{o:?}");
    String::from_utf8(o.stdout).unwrap()
}
#[test]
fn esm_import_and_v3_mappings() {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    let src = "\u{feff}// 式\r\nfn main() effects { Console } {\r\n  println(\"式🌏\"); println(4 + 2)\r\n}\r\n";
    let o = cli(d, src, "js", "core", "build");
    assert!(o.status.success(), "{o:?}");
    assert_eq!(node(d, "await import('./case.js')"), "");
    assert_eq!(
        node(d, "await (await import('./case.js')).main()"),
        "式🌏\n6\n"
    );
    assert_eq!(
        node(
            d,
            r#"
import {SourceMap} from 'node:module';
import {readFileSync} from 'node:fs';
const payload=JSON.parse(readFileSync('case.js.map'));
const line=readFileSync('case.js','utf8').split('\n').findIndex(l=>l.includes('=binary('));
const entry=new SourceMap(payload).findEntry(line,0);
if(payload.version!==3 || entry.generatedLine!==line || !entry.originalSource.endsWith('/case.shiki')
   || entry.originalLine!==2 || entry.originalColumn!=='  println("式🌏"); println('.length)
  throw Error(JSON.stringify(entry));
"#
        ),
        ""
    );
}
#[test]
fn parallel_copy_size_and_time() {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    for pipeline in ["core", "legacy"] {
        let o = cli(d, SWAP, "js", pipeline, "build");
        assert!(o.status.success(), "{o:?}");
        let bytes = fs::metadata(d.join("case.js")).unwrap().len();
        let output = node(
            d,
            r#"
const {main}=await import('./case.js');
const start=performance.now();
for(let i=0;i<100;i++) main();
console.log(performance.now()-start);
"#,
        );
        let elapsed = output
            .strip_prefix(&"[3, 4]\n[1, 2]\n".repeat(100))
            .unwrap()
            .trim()
            .parse::<f64>()
            .unwrap();
        eprintln!("{pipeline}: {bytes} bytes, 100 calls {elapsed:.3} ms");
    }
}
const FAULT: &str = r#"fn mark(n: Int) -> Int effects { Console } { println(n); n }
fn add(a: Int, b: Int) -> Int { a + b }
fn boom(i: Int) -> Int effects { Console } {
  defer { println(6) }
  errdefer { println(7); let z = 1 / i }
  [1][i + 2]
}
fn main() effects { Console } {
  defer { println(8) }
  println(add(mark(1), add(boom(0), mark(9))))
}
"#;
const CONTRACT: &str = include_str!("fixtures/core-js-ensures.shiki");
const ORDER: &str = include_str!("fixtures/core-js-order.shiki");
const AD: &str = r#"fn loss(p: Array[F64]) -> F64 {
  let x = p[0]
  let y = p[1]
  x * x * y + y * y
}
fn main() effects { Console } {
  let p = [2.0, 3.0]
  println(p.grad(loss))
  println(p.value_and_grad(loss))
  println(p.hvp(loss, [1.0, -1.0]))
  println(2.0.second_derivative(fn(t: F64) { t * t * t }))
}
"#;
const SWAP: &str = r#"fn main() effects { Console } {
  let mut a = [1, 2]
  let mut b = [3, 4]
  let mut n = 0
  while n < 101 {
    let c = a
    a = b
    b = c
    n = n + 1
  }
  println(a)
  println(b)
}
"#;

#[test]
fn package_exports_and_jsdoc() {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    fs::write(
        d.join("lib.shiki"),
        "/// Double an integer.\npub fn twice(x: Int) -> Int { x + x }\n",
    )
    .unwrap();
    let o = Command::new(env!("CARGO_BIN_EXE_shiki"))
        .current_dir(d)
        .args([
            "build",
            "lib.shiki",
            "--target",
            "js",
            "--pipeline",
            "core",
            "--bindings",
            "typescript",
            "-o",
            "pkg",
        ])
        .output()
        .unwrap();
    assert!(o.status.success(), "{o:?}");
    let ts = fs::read_to_string(d.join("pkg/index.d.ts")).unwrap();
    assert!(ts.contains("Double an integer.") && ts.contains("as \"twice\""));
    assert_eq!(
        node(
            d,
            "console.log(String((await import('./pkg/index.js')).twice(21n)))"
        ),
        "42\n"
    );
}
#[test]
fn aggregates_and_view_snapshots() {
    compare(
        r#"
struct Point { x: Int, y: Int }
enum Choice { Pick(Point), Empty }
fn main() effects { Console } {
  let p = Point { y: 3, x: 1 }
  println(p)
  let c = Pick(p)
  println(match c { Pick(q) => (q.x, q.y), Empty => (0, 0) })
  let mut a = [1, 2]
  let v = a.view(0, 1)
  a = a.push(3)
  a[0] = 9
  println(v.to_array())
  println(a)
  let t = "式🌏a".view(1, 2)
  println(t.byte_len())
  println(t.to_string())
}
"#,
        "Point { x: 1, y: 3 }\n(1, 3)\n[1]\n[9, 2, 3]\n4\n🌏\n",
        None,
    );
}

#[test]
fn closure_abi_and_callback_exceptions() {
    let src = r#"
pub fn apply(f: fn(Int) -> Int, x: Int) -> Int { f(x) }
pub fn make_adder(a: Int) -> fn(Int) -> Int { fn(x: Int) { x + a } }
pub fn optional(a: Int) -> Option[fn(Int) -> Int] { Some(make_adder(a)) }
pub fn inc() -> fn(Int) -> Int { fn(x: Int) { x + 1 } }
fn main() effects { Console } { println(fn(x: Int) { x + 1 }) }
"#;
    for pipeline in ["core", "auto"] {
        let tmp = tempfile::tempdir().unwrap();
        let d = tmp.path();
        let o = cli(d, src, "js", pipeline, "build");
        assert!(o.status.success(), "{o:?}");
        let path = d.join("case.js");
        let mut module = fs::read_to_string(&path).unwrap();
        module.push_str("\nexport { entered };\n");
        fs::write(path, module).unwrap();
        assert_eq!(
            node(
                d,
                r#"
import assert from 'node:assert/strict';
import {apply, make_adder, optional, inc, main, entered} from './case.js';
assert.equal(apply(x => x + 1n, 41n), 42n);
assert.equal(make_adder(2n)(40n), 42n);
assert.equal(optional(3n).value(39n), 42n);
assert.equal(inc()(41n), 42n);
for (const value of [null, "str"]) {
  assert.throws(() => apply(() => {throw value}, 1n), e => e === value);
  assert.equal(entered, "0:0:0");
}
main();
"#
            ),
            "<function>\n"
        );
    }
}

#[test]
fn closure_depth_counts_each_snapshot_once() {
    let tmp = tempfile::tempdir().unwrap();
    let src = r#"fn main() {
  let mut f = fn() { 0 }
  let mut i = 0
  while i < 99999 {
    let old = f
    f = fn() { old() }
    i = i + 1
  }
  let last = f
  let deep = fn() { last() }
}"#;
    let o = cli(tmp.path(), src, "js", "core", "run");
    let d: Value = serde_json::from_slice(&o.stderr).unwrap();
    assert_eq!(d["code"], "SHK-R005", "{o:?}");
    assert_eq!(d["span"]["startByte"], src.find("fn() { last() }").unwrap());
}

#[test]
fn dyn_console_is_transparent() {
    let tmp = tempfile::tempdir().unwrap();
    let src = r#"trait Score { fn score(self: Self) -> Int }
impl Score for Int { fn score(self: Self) -> Int { self * 2 } }
fn via(x: dyn Score) effects { Console } { println(x); println(Some(x)) }
fn main() effects { Console } { via(5) }"#;
    for (target, pipeline) in [("interpreter", "auto"), ("js", "legacy"), ("js", "core")] {
        let o = cli(tmp.path(), src, target, pipeline, "run");
        assert!(o.status.success(), "{target} {pipeline} {o:?}");
        assert_eq!(o.stdout, b"5\nSome(5)\n");
    }
}

#[test]
fn function_items_forward_without_extra_frames() {
    compare(
        "fn boom() -> Int { 1 / 0 }\nfn main() { let f = boom; let x = f() }",
        "",
        Some(("SHK-R002", "1 / 0")),
    );
    compare(
        "fn count(n: Int) -> Int { let f = count; if n == 0 { 42 } else { f(n - 1) } }\nfn main() effects { Console } { println(count(9998)) }",
        "42\n",
        None,
    );
}

#[test]
fn invalid_main_keeps_the_export_diagnostic() {
    let tmp = tempfile::tempdir().unwrap();
    let o = cli(tmp.path(), "fn main(x: Int) {}", "js", "core", "build");
    assert!(!o.status.success());
    let d: Value = serde_json::from_slice(&o.stderr).unwrap();
    assert_eq!(d["code"], "SHK-T002", "{o:?}");
    assert_eq!(d["message"], "main must take no arguments");
}

#[test]
fn only_root_functions_are_exported() {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    fs::write(d.join("math.shiki"), "pub fn value() -> Int { 1 / 0 }").unwrap();
    let o = cli(
        d,
        "import math\npub fn value() -> Int { 42 }\npub fn other() -> Int { math.value() }",
        "js",
        "core",
        "build",
    );
    assert!(o.status.success(), "{o:?}");
    node(
        d,
        r#"
import assert from 'node:assert/strict';
import * as lib from './case.js';
assert.deepEqual(Object.keys(lib), ['other','value']);
assert.equal(lib.value(),42n);
assert.throws(lib.other, e => e.frames[0][0] === 'math.value');
"#,
    );
}

#[test]
fn resume_follows_outer_handler_and_restores_entered() {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    let src = "pub fn boom(x: Int) -> Int effects { Console } { defer { println(1) }; 1 / x }";
    let o = cli(d, src, "js", "core", "build");
    assert!(o.status.success(), "{o:?}");
    // Lowering usually flattens cleanups. Give the emitted Resume block
    // an outer successor to exercise the more general Core control flow.
    let path = d.join("case.js");
    let module = fs::read_to_string(&path).unwrap();
    let resume = module.find("throw pending;").unwrap();
    let handler = module[..resume].rfind("case ").unwrap();
    let mut code = module[..handler].to_owned();
    code.push_str("case 999: handler=-1; console.log(2); throw pending;\n");
    code.push_str(&module[handler..].replacen("handler=-1;", "handler=999;", 1));
    code.push_str("\nexport { entered };\n");
    fs::write(path, code).unwrap();
    assert_eq!(
        node(
            d,
            r#"
import assert from 'node:assert/strict';
import {boom, entered} from './case.js';
assert.throws(() => boom(0n), e => e.code === 'SHK-R002');
assert.equal(entered, "0:0:0");
"#
        ),
        "1\n2\n"
    );
}

#[test]
fn dyn_depth_preserves_the_payload_without_adding_a_layer() {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    let src = r#"trait Score { fn score(self: Self) -> Int }
struct Point { n: Int }
impl Score for Point { fn score(self: Self) -> Int { self.n } }
fn via(x: dyn Score) effects { Console } {
  println(Some(x))
  println(Some(Some(x)))
}
fn main() effects { Console } { via(Point { n: 5 }) }"#;
    let o = cli(d, src, "js", "core", "build");
    assert!(o.status.success(), "{o:?}");
    // Keep the boundary small enough to print the last valid value.
    let path = d.join("case.js");
    let code = fs::read_to_string(&path)
        .unwrap()
        .replace("const VALUE_LIMIT = 100000;", "const VALUE_LIMIT = 2;");
    fs::write(path, code).unwrap();
    assert_eq!(
        node(
            d,
            r#"
import assert from 'node:assert/strict';
import {main} from './case.js';
assert.throws(main, e => e.code === 'SHK-R005');
"#
        ),
        "Some(Point { n: 5 })\n"
    );
}

#[test]
fn async_main_requires_the_promise_backend() {
    let tmp = tempfile::tempdir().unwrap();
    let src = include_str!("../../../examples/concurrency.shiki");
    let refused = cli(tmp.path(), src, "js", "core", "run");
    assert!(!refused.status.success() && refused.stdout.is_empty());
    let diagnostic: Value = serde_json::from_slice(&refused.stderr).unwrap();
    assert_eq!(diagnostic["code"], "SHK-B001");
    assert!(
        diagnostic["message"]
            .as_str()
            .unwrap()
            .contains("async function")
    );

    let auto = cli(tmp.path(), src, "js", "auto", "run");
    assert!(auto.status.success(), "{auto:?}");
    assert_eq!(auto.stdout, b"Some(\"A\")\nSome(\"B\")\nNone\n");
}
