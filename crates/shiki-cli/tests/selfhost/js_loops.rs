//! Issue #858. Test the optimized self-hosted emitter, including its
//! generated JS, independently of the Rust bootstrap emitter.
use super::{build_js_core, has_stage2, observed, run_node_module, shiki_cmd, stage2_bin};
use std::{fs, path::Path, process::Command};

fn compare(dir: &Path, source: &str, trap: Option<&str>) -> String {
    compare_pipeline(dir, source, trap, "core")
}

fn compare_pipeline(dir: &Path, source: &str, trap: Option<&str>, pipeline: &str) -> String {
    fs::write(dir.join("main.shiki"), source).unwrap();
    let stage = stage2_bin();
    // Spread is Stage 2 syntax, including on the interpreter route.
    let frontend = if source.contains("[..") {
        stage.as_deref()
    } else {
        None
    };
    let reference = shiki_cmd(dir, frontend)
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
    let module = build_js_core(dir, stage.as_deref(), pipeline, "loops.mjs");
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
    assert!(functions.contains("=isub("));
    assert!(functions.contains("=norm($f"));
    assert!(functions.contains("=false,$r"));
    // Count elements copied, not wall time. The same check runs on slow CI
    // hosts and catches a quadratic copy inside a nominally owned loop.
    let instrumented = format!(
        "{code}\n{}",
        r#"
let copied = 0, pushes = 0, writes = 0, scanned = 0;
const histogram = countDepths, originalAggregate = aggregate;
countDepths = a => { scanned += a.length; return histogram(a); };
aggregate = (v,parts,s) => { scanned += parts.length; return originalAggregate(v,parts,s); };
const buffer = coreBuffer, append = corePush, put = coreUpdate, make = array;
coreBuffer = a => { copied += a.length; return buffer(a); };
array = (a,s) => { copied += a.length; return make(a,s); };
corePush = (...args) => { pushes++; return append(...args); };
coreUpdate = (...args) => { writes++; return put(...args); };
export function counts() {
  const result = [copied, pushes, writes, scanned];
  copied = pushes = writes = scanned = 0;
  return result;
}
export function checks(assert) {
  const s = "0:1:2";
  const none = variant("None", [], s);
  let deep = none;
  for (let i = 1; i < VALUE_LIMIT - 1; i++) deep = variant("Some", [deep], s);
  const a = array([deep, deep], s);
  const tooDeep = () => variant("Some", [a], s);
  coreUpdate(a, 0, none, s, true);
  assert.throws(tooDeep, { code: "SHK-R005", span: s });
  coreUpdate(a, 1, none, s, true);
  assert.equal(tooDeep()[depth], 3);
  corePush(a, deep, s, true);
  assert.throws(tooDeep, { code: "SHK-R005", span: s });
  coreUpdate(a, 2, none, s, true);
  assert.equal(tooDeep()[depth], 3);
  const xs = array([1.0], s);
  const ys = coreUpdate(xs, 0, 1.01, s, false);
  assert.equal(xs[0], 1);
  assert.equal(ys[0], 1.01);
  assert.equal(at(ys, 0n, s), 1.01);
  for (const i of [-1, 0.5, 1n, 9007199254740993n]) {
    assert.throws(() => coreUpdate(ys, i, 0, s, true), { code: "SHK-R007" });
    assert.throws(() => at(ys, i, s), { code: "SHK-R007" });
  }
  assert.equal(coreInt(7n, s), 7);
  assert.equal(coreInt(9007199254740993n, s), 9007199254740993n);
  assert.equal(idiv(-1, 2, s), 0);
  assert.equal(ineg(0, s), 0);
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
for (const n of [8000, 32000]) {
  assert.equal(await m.lookups(BigInt(n)), BigInt(n+2));
  const [reads, , writes] = m.counts();
  assert.equal(writes, 1);
  assert.ok(reads <= 2*n, String(reads));
  assert.equal(await m.conditional(BigInt(n)), BigInt(4*n+n/1000));
  const [copies, pushes] = m.counts();
  assert.equal(pushes, n+n/1000);
  assert.ok(copies <= (1+n/1000)*(n+n/1000), String(copies));
  assert.equal(await m.shrinks(BigInt(n)), BigInt(n));
  const [buffers, , replacements, scanned] = m.counts();
  assert.equal(replacements, n);
  assert.ok(buffers <= 2*n && scanned <= 3*n, String([buffers, scanned]));
}
assert.equal(await m.soa(4000n), 57.25);
const [soa, , updates] = m.counts();
assert.equal(updates, 2*4000*150);
assert.ok(soa <= 3*4000, String(soa));
assert.equal(await m.lcg(2000000n), 998878813n);
m.checks(assert);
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

/// ADR 0464 §4. The join after `if` receives the old array in a parameter that
/// nothing reads. Only a real alias makes the next write copy the buffer.
#[test]
fn a_chosen_element_keeps_the_ownership_of_its_array() {
    if !has_stage2() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let code = compare(dir, include_str!("../fixtures/core-js-choices.shiki"), None);
    let counted = r#"
let copied = 0;
const buffer = coreBuffer;
coreBuffer = a => { copied += a.length; return buffer(a); };
export const count = () => { const n = copied; copied = 0; return n; };
"#;
    fs::write(dir.join("counted.mjs"), code + counted).unwrap();
    let out = Command::new("node")
        .current_dir(dir)
        .args([
            "--input-type=module",
            "-e",
            r#"
import assert from 'node:assert/strict';
import * as m from './counted.mjs';
for (const n of [400, 1600]) {
  for (const [name, limit] of [['choose', n], ['nested', 2 * n], ['saved', n * (n / 100 + 1)]]) {
    await m[name](BigInt(n));
    const copied = m.count();
    assert.ok(copied <= limit, `${name}(${n}) copied ${copied}`);
  }
}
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
        ("Int.MIN", "-x", Some("SHK-R001")),
        ("Int.MIN", "x - 1", Some("SHK-R001")),
        ("9007199254740993", "x - 2", None),
        ("-9007199254740991", "x / 7", None),
        ("Int.MIN", "x % -1", Some("SHK-R001")),
        ("Int.MAX", "x * 2", Some("SHK-R001")),
        ("Int.MAX", "(x * 2 + 1) % 7", Some("SHK-R001")),
        ("Int.MAX", "(x * 1 + 1) % 7", Some("SHK-R001")),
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
        let code = compare(tmp.path(), &src, trap);
        if expr == "-x" {
            assert!(code.contains("=ineg("));
        }
        if expr.contains(" / ") {
            assert!(code.contains("=idiv("));
        }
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

#[test]
fn large_recursive_loop_uses_a_register_array_on_the_default_node_stack() {
    if !has_stage2() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    // More than 64 values stay live across the loop and the recursive call, so
    // register recycling cannot bring the frame under the local-variable limit.
    let lets: String = (0..70).map(|i| format!("  let v{i} = n + {i}\n")).collect();
    let sum = (0..70)
        .map(|i| format!("v{i}"))
        .collect::<Vec<_>>()
        .join(" + ");
    let src = format!(
        "pub fn recurse(n: Int) -> Int {{
{lets}  let mut x = 0
  for i in 0..<2 {{
    x += n + i
  }}
  if n == 0 {{ return x + {sum} }}
  recurse(n - 1) + x + {sum}
}}
fn main() effects {{ Console }} {{ println(recurse(3)) }}"
    );
    let code = compare(tmp.path(), &src, None);
    let body = code.split_once("function $f0(").unwrap().1;
    assert!(
        body.split_once("ctx.name=")
            .unwrap()
            .0
            .contains("const r=[]")
    );
    let out = Command::new("node")
        .current_dir(tmp.path())
        .args([
            "--input-type=module",
            "-e",
            r#"
import assert from 'node:assert/strict';
import { recurse } from './loops.mjs';
// Each frame adds 2n + 1 from the loop and 70n + (0 + ... + 69) from the locals.
assert.equal(await recurse(1500n), 72n * 1500n * 1501n / 2n + 1501n * (1n + 2415n));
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
fn non_loop_scalar_calls_preserve_precision_overflow_and_return_abi() {
    if !has_stage2() {
        return;
    }
    for (arg, trap) in [
        ("9007199254740993", None),
        ("Int.MAX", Some("SHK-R001")),
        ("Int.MIN", Some("SHK-R001")),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let source = format!(
            r#"pub fn step(x: Int) -> Int {{
  if x < 0 {{ -x }} else {{ x * 3 + 1 }}
}}
fn recurse(n: Int, x: Int) -> Int {{
  if n == 0 {{ step(x) }} else {{ recurse(n - 1, x) + 1 }}
}}
fn main() effects {{ Console }} {{ println(recurse(2, {arg})) }}"#
        );
        let code = compare(temp.path(), &source, trap);
        assert!(code.contains("=imul($r"));
        assert!(code.contains("return leave(parent,$local?"));
    }
}

#[test]
fn prelude_search_and_scalar_float_intrinsics_match_interpreter() {
    if !has_stage2() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let code = compare(
        temp.path(),
        r#"pub fn check(x: F64, y: F64) effects { Console } {
  println((x.round(), x.min(y), x.max(y), x / y, x % y, x.is_finite(), x.is_nan()))
}
fn main() effects { Console } {
  for x in [-1.5, -0.5, -0.0, 0.0, 0.5, 1.5, 0.0 / 0.0] {
    check(x, 0.0)
    check(x, -0.0)
    check(x, 0.0 / 0.0)
  }
  let s = "a😀日本😀"
  println((s.contains("日"), s.split_once("😀"), s.replace("😀", "$&"), s.replace("", ".")))
  println(("abc".split_once(""), "abc".split_once("z"), s.find("本"), s.chars().collect()))
  println([5e-324, -5e-324, 2.2250738585072014e-308, -2.2250738585072014e-308, 1.7976931348623157e308, -1.7976931348623157e308])
}"#,
        None,
    );
    let functions = code.split_once("function $f0(").unwrap().1;
    for op in [
        "strByte(",
        "floatMin(",
        "floatMax(",
        "roundAway(",
        "canonF64(",
    ] {
        assert!(functions.contains(op), "{op}");
    }
    assert!(!functions.contains("floatFromBits("));
}

#[test]
fn default_js_compares_floats_with_ieee_partial_order() {
    if !has_stage2() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let source = r#"fn check(n: Int) effects { Console } {
  let x = -(n.to_f64())
  println((x < 0.0, x >= 0.0, 0.0 * -3.0 >= 0.0))
  let values = [0.0, -0.0, 1.0, 0.0 / 0.0]
  for a in values {
    for b in values {
      println((a < b, a <= b, a > b, a >= b, a == b, a != b))
    }
  }
}
fn main() effects { Console } { check(0) }
"#;
    let code = compare_pipeline(tmp.path(), source, None, "auto");
    let functions = code.split_once("function $f0(").unwrap().1;
    assert!(!functions.contains("=binary("));
}

#[test]
fn default_js_soa_edits_are_linear_and_preserve_snapshots() {
    if !has_stage2() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let source = include_str!("../fixtures/soa-consuming.shiki");
    let code = compare_pipeline(dir, source, None, "auto");
    // Count scanned elements, including persistent tree paths. The upper
    // bound allows eight nodes of 16 slots per column per edit, plus rows.
    let checks = r#"
import assert from 'node:assert/strict';
let scanned = 0;
const agg = aggregate, make = array, buffer = coreBuffer;
aggregate = (v, parts, ...args) => { scanned += parts.length; return agg(v, parts, ...args); };
array = (xs, span) => { scanned += xs.length; return make(xs, span); };
coreBuffer = xs => { scanned += xs.length; return buffer(xs); };
export function checkWork(edit) {
  for (const n of [2000n, 4000n, 8000n]) {
    scanned = 0;
    assert.equal(edit(n), n*(n+1n)/2n);
    assert.ok(scanned < 800 * Number(n), String(scanned));
  }
}
// Changing the only deepest element must lower the depth of the new
// column. The original column and projected array remain unchanged.
const shallow = variant("None", []);
const deep = variant("Some", [shallow]);
const base = array(Array(256).fill(shallow));
const full = columnPush(base, deep);
const snap = full.array();
const changed = columnSet(full, 256n, shallow);
const shorter = columnOwn(columnView(full, 0n, 256n));
assert.equal(full[depth], base[depth] + 1);
assert.equal(changed[depth], base[depth]);
assert.equal(shorter[depth], base[depth]);
assert.equal(snap[256], deep);
assert.equal(columnAt(changed, 256n), shallow);
assert.throws(() => columnAt(shorter, 256n), {code: "SHK-R007"});
"#;
    fs::write(dir.join("instrumented.mjs"), code + checks).unwrap();
    let out = Command::new("node")
        .current_dir(dir)
        .args([
            "--input-type=module",
            "-e",
            "import { edit, checkWork } from './instrumented.mjs'; checkWork(edit)",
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
fn field_wrapper_and_prefix_spread_keep_snapshots() {
    if !has_stage2() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let code = compare(
        tmp.path(),
        r#"struct Buf { xs: Array[Int] }
struct Log { lines: Array[Int], total: Int }
fn add(log: Log, n: Int) -> Log {
  let Log { lines, total } = log
  let mut lines = lines
  lines = lines.push(n)
  Log { lines, total: total + n }
}
pub fn logged(n: Int) -> Int {
  let mut log = Log { lines: [], total: 0 }
  for i in 0..<n { log = add(log, i) }
  log.lines.len() + log.total
}
fn append(xs: Array[Int], x: Int) -> Array[Int] { xs.push(x) }
fn four(xs: Array[Int], i: Int) -> Array[Int] { [..xs, i, i, i, i] }
fn sixteen(xs: Array[Int], i: Int) -> Array[Int] { [..xs, i, i, i, i, i, i, i, i, i, i, i, i, i, i, i, i] }
pub fn shared(n: Int) -> Int {
  let mut xs: Array[Int] = []
  for i in 0..<n { xs = xs.push(i) }
  let a = four(xs, 4)
  let b = sixteen(xs, 16)
  xs.len() + a.len() + b.len() + a[n + 3] + b[n + 15]
}
pub fn work(n: Int) -> Int {
  let mut b = Buf { xs: [] }
  let mut a: Array[Int] = []
  let mut c: Array[Int] = []
  for i in 0..<n {
    b = Buf { xs: b.xs.push(i) }
    a = append(a, i)
    c = [..c, i, i + 1]
  }
  a.len() + b.xs.len() + c.len()
}
fn main() effects { Console } {
  let mut b = Buf { xs: [1] }
  let mut a: Array[Int] = []
  let mut saved: Array[Buf] = []
  let mut fields: Array[Array[Int]] = []
  let mut copies: Array[Array[Int]] = []
  for i in 0..<5 {
    saved = saved.push(b)
    fields = fields.push(b.xs)
    copies = copies.push(a)
    b = Buf { xs: b.xs.push(i) }
    a = append(a, i)
  }
  let mut log = Log { lines: [9], total: 9 }
  let mut logs: Array[Log] = []
  for i in 0..<5 {
    logs = logs.push(log)
    log = add(log, i)
  }
  println((saved, fields, copies, work(10), logs, log, logged(10)))
}"#,
        None,
    );
    // Count full-size copies, excluding the small literal suffix buffers. A
    // shared prefix is cloned once at its own length, then extended in place.
    let counted = r#"
const sizes = [], buffer = coreBuffer, make = array;
coreBuffer = a => { if (a.length >= 128) sizes.push(a.length); return buffer(a); };
array = (a,s) => { if (a.length >= 128) sizes.push(a.length); return make(a,s); };
export { sizes };
"#;
    fs::write(tmp.path().join("checked.mjs"), code + counted).unwrap();
    let out = Command::new("node")
        .current_dir(tmp.path())
        .args([
            "--input-type=module",
            "-e",
            r#"import assert from 'node:assert/strict';
import {work,shared,logged,sizes} from './checked.mjs';
assert.equal(work(8000n),32000n);
assert.equal(logged(8000n),32004000n);
assert.deepEqual(sizes, []);
assert.equal(shared(20000n),60040n);
assert.deepEqual(sizes, [20000, 20000]);"#,
        ])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
}

#[test]
fn synchronous_imports_are_emitted_by_stage_two() {
    if !has_stage2() {
        return;
    }
    for (source, answer) in [
        (
            "import std.nanoid\nfn main() effects { Console } { println(nanoid.url_alphabet().len()); println(Ident.nanoid_step(\"abc\", 7)) }",
            "64\nOk(12)\n",
        ),
        (
            "import std.scpi\nfn main() effects { Console } { println(scpi.parse_identity(\"A,B,C,D\").unwrap().model); println(scpi.parse_array(\"1,2.5\").unwrap().len()); println(scpi.encode_binary_block([65]).unwrap()) }",
            "B\n2\n[35, 49, 49, 65]\n",
        ),
        (
            "import std.crystal\nfn main() effects { Console } { println(crystal.from_cif(\"data_test\").is_err()) }",
            "true\n",
        ),
        (
            "import std.nn\nfn main() effects { Console } { let xs = (0..<128).map(fn(i: Int) { i.to_f64() }).collect(); println(nn.step(nn.adam(xs), xs, 0.01).unwrap().weights.len()) }",
            "128\n",
        ),
        (
            "async fn unused() effects { Async } {}\nfn main() effects { Console } { println((1..=4).map(fn(i: Int) { i + 1 }).collect()) }",
            "[2, 3, 4, 5]\n",
        ),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        fs::write(dir.join("main.shiki"), source).unwrap();
        let module = build_js_core(dir, stage2_bin().as_deref(), "auto", "stdlib.mjs");
        let result = run_node_module(dir, &module, source);
        assert_eq!(result, (Some(0), answer.to_owned(), None), "{source}");
    }
}

#[test]
fn prefix_spread_runs_the_suffix_in_order_before_a_trap() {
    if has_stage2() {
        let tmp = tempfile::tempdir().unwrap();
        compare(
            tmp.path(),
            include_str!("../fixtures/wasm_opt/spread_trap.shiki"),
            Some("SHK-R002"),
        );
    }
}
