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
        ("js", "core"),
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
    let trace = fs::read_to_string(tmp.path().join("trace")).unwrap();
    for line in trace.lines() {
        let row: Value = serde_json::from_str(line).unwrap();
        if row["target"] == "js" && row["requestedPipeline"] != "legacy" {
            assert_eq!(row["actualRoute"], "core", "{row}");
        }
    }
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
    // An exported parameter keeps the mapped addition live under constant folding.
    let src = "\u{feff}// 式\r\npub fn show(n: Int) effects { Console } {\r\n  println(\"式🌏\"); println(n + 2)\r\n}\r\nfn main() effects { Console } { show(4) }\r\n";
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
const line=readFileSync('case.js','utf8').split('\n').findIndex(l=>l.includes('=binary(') || l.includes('=coreAdd('));
const entry=new SourceMap(payload).findEntry(line,0);
if(payload.version!==3 || entry.generatedLine!==line || !entry.originalSource.endsWith('/case.shiki')
   || entry.originalLine!==2 || entry.originalColumn!=='  println("式🌏"); println('.length)
  throw Error(JSON.stringify(entry));
"#
        ),
        ""
    );
}
/// #1143, #1144: swaps, rotations, chains and the payload of a value whose
/// own register is a target keep the meaning of one parallel assignment.
#[test]
fn moves_and_jump_tables() {
    let source = "enum List { Nil, Cons(Int, List), Skip(List), Two(Int, Int) }
fn total(start: List) -> Int {
  let mut at = start
  let mut last = 0
  let mut sum = 0
  loop {
    match at {
      List.Nil => break,
      List.Cons(n, rest) => { sum += n * last; last = n; at = rest },
      List.Skip(rest) => { at = rest; last = sum },
      List.Two(a, b) => return a * 100 + b,
    }
  }
  sum * 10 + last
}
fn kind(x: List) -> Int { match x { List.Nil => 0, List.Skip(_) => 1, List.Cons(n, _) if n > 1 => n, _ => 9 } }
fn permute(n: Int) -> Array[Int] {
  let mut a = 1
  let mut b = 2
  let mut c = 3
  let mut d = 4
  let mut e = 5
  let mut f = 6
  let mut i = 0
  while i < n {
    let t = a
    a = b
    b = t
    let u = c
    c = d
    d = e
    e = u
    f = a
    i += 1
  }
  [a, b, c, d, e, f]
}
fn main() effects { Console } {
  for n in 0..<4 { println(permute(n)) }
  println(total(List.Cons(3, List.Skip(List.Cons(5, List.Cons(7, List.Nil))))))
  println(total(List.Two(4, 2)))
  for x in [List.Nil, List.Skip(List.Nil), List.Cons(5, List.Nil), List.Cons(1, List.Nil), List.Two(1, 2)] { println(kind(x)) }
}
";
    compare(
        source,
        "[1, 2, 3, 4, 5, 6]\n[2, 1, 4, 5, 3, 2]\n[1, 2, 5, 3, 4, 1]\n[2, 1, 3, 4, 5, 2]\n357\n402\n0\n1\n5\n9\n9\n",
        None,
    );
    let tmp = tempfile::tempdir().unwrap();
    let built = cli(tmp.path(), source, "js", "core", "build");
    assert!(built.status.success(), "{built:?}");
    let code = fs::read_to_string(tmp.path().join("case.js")).unwrap();
    let code = &code[code.find("function $f0(").unwrap()..];
    assert!(!code.contains("]=["));
    assert!(!code.contains(".fields,"));
    assert!(code.contains(".tag) {"));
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
fn async_main_uses_core_promises() {
    let tmp = tempfile::tempdir().unwrap();
    let src = include_str!("../../../examples/concurrency.shiki");
    for pipeline in ["core", "auto"] {
        let out = cli(tmp.path(), src, "js", pipeline, "run");
        assert!(out.status.success(), "{out:?}");
        assert_eq!(out.stdout, b"Some(\"A\")\nSome(\"B\")\nNone\n");
        let trace = fs::read_to_string(tmp.path().join("trace")).unwrap();
        let row: Value = serde_json::from_str(trace.lines().last().unwrap()).unwrap();
        assert_eq!(row["actualRoute"], "core", "{row}");
    }
}

/// A returned array must not keep the registers of the activation that wrote
/// it (#1040). Here each call also holds a buffer of 200,000 elements, about
/// 160 MB for all calls.
#[test]
fn returned_arrays_release_the_activation_that_wrote_them() {
    let text = r#"fn step(i: Int, xs: Array[Int]) -> (Int, Array[Int]) {
  let buf = Array.filled(200000, i)
  (i, xs.push(buf[i]))
}
fn set(i: Int, xs: Array[Int]) -> (Int, Array[Int]) {
  let buf = Array.filled(200000, i)
  let mut out = xs
  out[0] = buf[i] + 1
  (i, out)
}
fn main() effects { Console } {
  let mut all: Array[(Int, Array[Int])] = []
  for i in 0..<100 { all = all.push(if i % 2 == 0 { step(i, [i]) } else { set(i, [i, i]) }) }
  let mut t = 0
  for p in all { t += p.1.len() + p.1[0] }
  println(t + Bytes.from_array([1, 2]).unwrap().len())
}
"#;
    let tmp = tempfile::tempdir().unwrap();
    let (src, js) = (tmp.path().join("a.shiki"), tmp.path().join("a.mjs"));
    fs::write(&src, text).unwrap();
    // Frame tags belong to the unoptimized Rust emitter. Also exercise
    // optimized growth webs against the same live-heap bound.
    for raw in [true, false] {
        let mut command = Command::new(env!("CARGO_BIN_EXE_shiki"));
        if raw {
            command
                .env_remove("SHIKI_STAGE2_BIN")
                .env("SHIKI_FRONTEND", "stage0");
        } else if !cfg!(shiki_embedded_stage2) && std::env::var_os("SHIKI_STAGE2_BIN").is_none() {
            continue;
        }
        let build = command
            .arg("build")
            .arg(&src)
            .args(["--target", "js", "--pipeline", "core", "-o"])
            .arg(&js)
            .output()
            .unwrap();
        assert!(build.status.success(), "{build:?}");
        if raw {
            let code = fs::read_to_string(&js).unwrap();
            for write in ["=framePush(", "=frameUpdate("] {
                assert!(
                    code.lines()
                        .any(|l| l.contains(write) && l.ends_with(",frame);")),
                    "no {write}"
                );
            }
        }
        let run = Command::new("node")
            .arg("--max-old-space-size=96")
            .arg(&js)
            .output()
            .unwrap();
        assert!(run.status.success(), "{run:?}");
        assert_eq!(run.stdout, b"5202\n");
    }
}

/// Writes go to the array itself when this activation owns it (#1040). Every
/// snapshot, field, capture, payload and returned alias must keep its value.
#[test]
fn array_writes_in_place_keep_every_alias() {
    let text = r#"struct Held { xs: Array[Int], n: Int }

fn same(xs: Array[Int]) -> Array[Int] { xs }
fn total(xs: Array[Int]) -> Int { let mut t = 0; for x in xs { t += x }; t }
fn grow(xs: Array[Int], v: Int) -> Array[Int] {
  let mut out = xs
  out = out.push(v)
  out[0] = v
  out.push(v)
}
fn pick(c: Bool, a: Array[Int], b: Array[Int]) -> Option[Array[Int]] { if c { Some(a) } else if b.len() > 9 { None } else { Some(b) } }

// Every snapshot below must keep its elements while `a` is written.
fn snapshots(n: Int) -> Array[Array[Int]] {
  let mut a = Array.filled(3, 0)
  let mut all: Array[Array[Int]] = []
  for i in 0..<n {
    a[i % 3] = i + 1
    if i % 2 == 0 { all = all.push(a) }
    a = a.push(i)
  }
  all.push(a)
}
fn fields(n: Int) -> Array[Int] {
  let mut a = [0, 0]
  let mut h = Held { xs: a, n: 0 }
  for i in 0..<n {
    a[0] = a[0] + i
    if i == 1 { h = Held { xs: a, n: i } }
    let mut b = h.xs
    b[1] = i
    a[1] = b[1] * 10
  }
  a.concat(h.xs)
}
fn swaps(n: Int) -> (Array[Int], Array[Int]) {
  let mut a = [1, 2]
  let mut b = [3, 4]
  for i in 0..<n {
    let t = a
    a = b
    b = t
    a[0] = a[0] + 10
    if i == 2 { b = a }
    b = b.push(i)
  }
  (a, b)
}
fn returned(n: Int) -> Array[Int] {
  let mut a = [5]
  let mut old: Array[Int] = []
  for i in 0..<n {
    a = a.push(i)
    let back = same(a)
    a[0] = 100 + i
    old = old.push(back[0])
    let mut c = same(a)
    c[0] = -1
    old = old.push(a[0])
  }
  old
}
fn nested(n: Int) -> Array[Array[Int]] {
  let mut rows = [[0], [1]]
  let row = rows[0]
  for i in 0..<n {
    let mut r = rows[i % 2]
    r = r.push(i)
    rows[i % 2] = r
    r[0] = 99
    rows[1][0] = rows[1][0] + 1
  }
  rows.push(row)
}
fn options(n: Int) -> Array[Int] {
  let mut a = [0]
  let mut b = [0]
  let mut out: Array[Int] = []
  for i in 0..<n {
    match pick(i % 2 == 0, a, b) {
      Some(x) => {
        let mut y = x
        y = y.push(i)
        y[0] = 7
        out = out.push(y.len() * 10 + x[0])
        if i % 3 == 0 { a = y } else { b = y }
      },
      None => { b = [0] },
    }
    a[0] = a[0] + 1
  }
  out.concat(a).concat(b)
}
fn closures(n: Int) -> Array[Int] {
  let mut a = [1]
  let mut fs: Array[fn() -> Int] = []
  for i in 0..<n {
    let snap = a
    fs = fs.push(fn() { total(snap) })
    a[0] = a[0] * 2
    a = a.push(i)
  }
  fs.iter().map(fn(f: fn() -> Int) { f() }).collect()
}
fn twice(n: Int) -> Array[Int] {
  let mut a = [1, 2, 3]
  let mut b = a
  for i in 0..<n {
    if i % 2 == 0 { b = a } else { a[1] = i }
    b[2] = b[2] + a[2]
    a = a.push(b.len())
  }
  a.concat(b)
}

fn main() effects { Console } {
  println(Bytes.from_array([7]).unwrap().len())
  let base = [1, 2]
  println(grow(base, 9))
  println(base)
  println(snapshots(5))
  println(fields(4))
  println(swaps(5))
  println(returned(3))
  println(nested(5))
  println(options(7))
  println(closures(4))
  println(twice(5))
}
"#;
    compare(
        text,
        "1\n\
         [9, 2, 9, 9]\n\
         [1, 2]\n\
         [[1, 0, 0], [1, 2, 3, 0, 1], [4, 5, 3, 0, 1, 2, 3], [4, 5, 3, 0, 1, 2, 3, 4]]\n\
         [6, 30, 1, 0]\n\
         ([33, 4, 1, 3], [33, 4, 1, 2, 4])\n\
         [5, 100, 100, 101, 101, 102]\n\
         [[0, 0, 2, 4], [6, 1, 3], [0]]\n\
         [20, 20, 39, 47, 58, 67, 60, 8, 0, 2, 3, 6, 7, 0, 2, 3, 4, 5]\n\
         [1, 2, 5, 11]\n\
         [1, 3, 3, 3, 3, 5, 5, 7, 1, 3, 6, 3, 3, 5, 5]\n",
        None,
    );
}
