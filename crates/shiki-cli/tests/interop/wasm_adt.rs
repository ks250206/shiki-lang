//! Exercise the actual WIT resolver, Wasmtime guest and browser adapter.
use super::*;

const SAMPLE: &str = r#"
pub newtype Positive = Int where self > 0

pub struct SampleData {
  pub label: String
  pub reading: Option[Positive]
  pub marks: Array[String]
  invariant !label.is_empty()
}

pub enum Reply {
  Missing
  Found(SampleData)
  Pair(Int, String)
  Named { b: Int, a: String }
  Offline
}

pub fn rows(xs: Array[SampleData]) -> Array[SampleData] { xs }
pub fn reflect(x: Reply) -> Reply { x }
pub fn choose(x: Option[String]) -> Result[String, String] {
  match x {
    Some(s) => Ok(s)
    None => Err("missing")
  }
}
pub fn require(x: SampleData, count: Int) -> SampleData
  requires count > 0
{ x }

pub enum Gauge {
  Quiet
  Exact(Int)
  Voltage(F64)
  Current(F32)
  Unicode(Char)
  Signal(Bool)
}
pub enum Toggle {
  Yes
  No
}

pub fn many(a: SampleData, b: SampleData, c: SampleData) -> Array[SampleData] { [c, b, a] }
pub fn one(x: Positive) -> Positive { x }
pub fn switch(x: Toggle) -> Toggle { x }
pub fn gauge(x: Gauge) -> Gauge { x }
pub fn gauges(xs: Array[Gauge]) -> Array[Gauge] { xs }
pub fn actions(xs: Array[Reply]) -> Array[Reply] { xs }
pub fn unit(x: Result[Unit, Unit]) -> Result[Unit, Unit] { x }
pub fn nested(x: Option[Option[String]]) -> Option[Option[String]] { x }
pub fn matrices(x: Array[Array[F64]]) -> Array[Array[F64]] { x }
pub fn comments(x: Array[String]) -> Array[String] { x }
pub fn chars(x: Array[Char]) -> Array[Char] { x }
pub fn mark(x: Char) -> Char { x }
pub fn handle(x: Result[Int, String]) -> Result[Int, String] { x }
pub fn success(x: Result[String, Unit]) -> Result[String, Unit] { x }
pub fn failure(x: Result[Unit, String]) -> Result[Unit, String] { x }
pub fn joined(x: Result[F32, I32]) -> Result[F32, I32] { x }
pub fn sixteen(a: String, b: String, c: String, d: String, e: String, f: String, g: String, h: String) -> String { a + h }
pub fn negative(x: I128) -> Bool { x < 0i128 }
pub fn certain() -> (I128, U128, U64, I8, F16) { (I128.MIN, U128.MAX, U64.MAX, -1i8, 2.0f16) }
pub fn under(x: U128, y: U128) -> Bool { x < y }
pub fn larger(x: U64, y: U64) -> Bool { x > y }
"#;

fn generate(dir: &Path, target: &str) {
    fs::write(dir.join("pack.shiki"), SAMPLE).unwrap();
    success(cli(dir, &["pack.shiki", "--target", target]));
}

#[test]
fn wit_describes_nested_records_and_variant_payloads() {
    let tmp = tempdir().unwrap();
    generate(tmp.path(), "wit");
    let wit = fs::read_to_string(tmp.path().join("pack.wit")).unwrap();
    for fragment in [
        "record sample-data {",
        "reading: option<positive>",
        "marks: list<string>",
        "variant reply {",
        "found(sample-data)",
        "pair(tuple<s64, string>)",
        "record reply-named {",
        "named(reply-named)",
        "export rows: func(xs: list<sample-data>) -> list<sample-data>",
        "export reflect: func(x: reply) -> reply",
    ] {
        assert!(wit.contains(fragment), "{fragment} missing from {wit}");
    }
    wit_parser::Resolve::default()
        .push_str("pack.wit", &wit)
        .unwrap();
}

#[test]
fn enum_layouts_build_for_both_component_adapters() {
    let tmp = tempdir().unwrap();
    let dir = tmp.path();
    fs::write(
        dir.join("app.shiki"),
        r#"
pub enum Dir { Up, Down }
pub enum Flag { Read, Write }
pub enum W { V { b: Int, a: String }, Single { d: Dir }, N }
pub fn echo(x: W) -> W { x }
pub fn directions(xs: Array[Dir]) -> Array[Dir] { xs }
pub fn flags(x: EnumSet[Flag]) -> EnumSet[Flag] { x }
"#,
    )
    .unwrap();
    for target in ["component", "browser"] {
        success(cli(dir, &["app.shiki", "--target", target]));
    }
}

#[test]
fn unsupported_wit_names_fail_before_codegen() {
    let tmp = tempdir().unwrap();
    for src in [
        "pub struct Guest { pub value: Int } pub fn relay(x: Guest) -> Guest { x }",
        "pub struct Item { pub mixedCase: String } pub fn relay(x: Item) -> Item { x }",
        "pub enum Packet { Broken_Name } pub fn relay(x: Packet) -> Packet { x }",
    ] {
        fs::write(tmp.path().join("pack.shiki"), src).unwrap();
        let output = cli(tmp.path(), &["pack.shiki", "--target", "wit"]);
        assert!(!output.status.success());
        let diagnostic: Value = serde_json::from_slice(&output.stderr).unwrap();
        assert_eq!(diagnostic["code"], "SHK-B001", "{src}: {diagnostic}");
    }
}

#[test]
#[ignore = "requires wasmtime Python component bindings"]
fn wasmtime_exchanges_records_and_variants_and_checks_invariants() {
    let tmp = tempdir().unwrap();
    let dir = tmp.path();
    generate(dir, "component");
    fs::write(
        dir.join("probe.py"),
        r#"
from wasmtime import Engine, Store, WasmtimeError, Trap
from wasmtime.component import Component, Linker, Record, Variant

engine = Engine()
component = Component.from_file(engine, "pack.component.wasm")
assert not component.type.imports(engine)
store = Store(engine)
instance = Linker(engine).instantiate(store, component)

def call(name, *args):
    function = instance.get_func(store, name)
    value = function(store, *args)
    function.post_return(store)
    return value

row = Record()
row.label = "日本🫖"
row.reading = Record()
row.reading.value = 42
row.marks = ["one", "", "🫖"]
other = Record()
other.label, other.reading, other.marks = "other", None, []
got = call("rows", [row, other])
assert got[0].label == row.label and got[0].reading.value == 42 and got[0].marks == row.marks
assert got[1].reading is None and got[1].marks == []
assert call("reflect", Variant("found", row)).payload.label == row.label
assert call("reflect", Variant("pair", (3, "ok"))) == Variant("pair", (3, "ok"))
named = Record()
named.b, named.a = 42, "named"
got = call("reflect", Variant("named", named))
assert got.tag == "named" and (got.payload.b, got.payload.a) == (42, "named")
assert call("reflect", Variant("missing")) == Variant("missing")
assert call("choose", None) == Variant("err", "missing")
assert call("choose", "tea") == Variant("ok", "tea")
assert call("many", row, row, other)[0].label == "other"
assert call("sixteen", *list("abcdefgh")) == "ah"
assert call("success", "value") == "value"
assert call("success", None) is None
assert call("failure", "error") == "error"
assert call("failure", None) is None
assert call("negative", (0, 1 << 63))
assert not call("negative", (2**64 - 1, 0))
assert call("under", (2**64 - 1, 0), (0, 1))
assert call("under", (0, 0), (0, 1 << 63))
assert call("larger", 1 << 63, (1 << 63) - 1)

def trap(name, *args):
    global store, instance
    # A failed canonical call leaves the instance unusable.
    store = Store(engine)
    instance = Linker(engine).instantiate(store, component)
    try:
        call(name, *args)
    except (Trap, WasmtimeError) as e:
        assert "unreachable" in str(e), str(e)
    else:
        raise AssertionError("expected a guest trap")

trap("require", row, 0)
other.label = ""
trap("rows", [other])
row.reading.value = -1
trap("reflect", Variant("found", row))
"#,
    )
    .unwrap();
    run(dir, "python3", &["-B", "probe.py"]);
}

#[test]
#[ignore = "requires Node.js 24"]
fn browser_roundtrips_nested_values_and_recovers_from_boundary_traps() {
    let tmp = tempdir().unwrap();
    let dir = tmp.path();
    generate(dir, "browser");
    fs::write(dir.join("probe.mjs"), r#"
import { instantiate, url } from "./pack.mjs";
import { readFileSync } from "node:fs";
import assert from "node:assert/strict";

const api = instantiate(readFileSync(url));
const some = value => ({ tag: "some", value });
const row = { label: "日本🫖", reading: some({ value: 42n }), marks: ["one", "", "🫖"] };
const rows = [row, { label: "bin", reading: null, marks: [] }];
const actions = [
  { tag: "Found", value: row },
  { tag: "Missing" },
  { tag: "Pair", value: [2n, "xyz"] },
  { tag: "Named", value: { b: 42n, a: "named" } },
];
assert.deepEqual(api.rows(rows), rows);
for (const v of actions) assert.deepEqual(api.reflect(v), v);
assert.deepEqual(api.actions(actions), actions);
assert.deepEqual(api.choose(null), { tag: "err", value: "missing" });
assert.deepEqual(api.choose(some("tea")), { tag: "ok", value: "tea" });
for (const v of [null, some(null), some(some("ok"))]) assert.deepEqual(api.nested(v), v);

// The first call lowers eighteen flattened slots through an indirect area.
// Each gauge then exercises a different encoding of the same variant slot.
assert.deepEqual(api.many(row, row, rows[1]), [rows[1], row, row]);
const gauges = [
  { tag: "Quiet" },
  { tag: "Exact", value: -(2n ** 63n) },
  { tag: "Voltage", value: -7.25 },
  { tag: "Current", value: -12.5 },
  { tag: "Unicode", value: "🫖" },
  { tag: "Signal", value: true },
];
for (const gauge of gauges) assert.deepEqual(api.gauge(gauge), gauge);
assert.deepEqual(api.gauges(gauges), gauges);
for (const tag of ["Yes", "No"]) assert.deepEqual(api.switch({ tag }), { tag });
for (const tag of ["ok", "err"]) assert.deepEqual(api.unit({ tag }), { tag });
assert.deepEqual(api.one({ value: 17n }), { value: 17n });
assert.equal(api.sixteen(..."abcdefgh"), "ah");
const raw = new WebAssembly.Instance(new WebAssembly.Module(readFileSync(url))).exports;
assert.equal(raw.sixteen.length, 16);
assert.equal(raw.many.length, 1);
assert.throws(() => raw.many(33), WebAssembly.RuntimeError);
assert.throws(() => raw.many(-8), WebAssembly.RuntimeError);
for (const v of [{ tag: "ok", value: -1.25 }, { tag: "err", value: -12 }])
  assert.deepEqual(api.joined(v), v);
for (const v of [{ tag: "ok", value: "🫖" }, { tag: "err" }])
  assert.deepEqual(api.success(v), v);
for (const v of [{ tag: "ok" }, { tag: "err", value: "🫖" }])
  assert.deepEqual(api.failure(v), v);
const max = 2n ** 64n - 1n;
assert.deepEqual(api.certain(), [[0n, 1n << 63n], [max, max], max, -1, 2]);
assert.equal(api.negative([max, max]), true);
assert.equal(api.under([max, 0n], [0n, 1n]), true);
assert.equal(api.larger(max, 1n), true);
const chars = ["🫖", "a", "字"];
assert.deepEqual(api.chars(chars), chars);
assert.equal(api.mark("🫖"), "🫖");

// Copy results before post-return, including across nested memory growth.
const grids = [Float64Array.of(3.25, 1), Float64Array.of(), Float64Array.of(1, -4.125)];
const result = api.matrices(grids);
const long = ["\uFEFFhello", "abc\0xyz", "x".repeat(220000), "日本語".repeat(25900)];
for (let i = 0; i < 12; i++) assert.deepEqual(api.comments(long), long);
assert.deepEqual(result, grids);

assert.throws(() => api.require(row, 0n), WebAssembly.RuntimeError);
assert.deepEqual(api.require(row, 1n), row);
assert.throws(() => api.one({ value: 0n }), WebAssembly.RuntimeError);
assert.throws(() => api.rows([{ ...row, reading: some({ value: -1n }) }]), WebAssembly.RuntimeError);
assert.throws(() => api.rows([{ ...row, label: "" }]), WebAssembly.RuntimeError);
assert.deepEqual(api.rows(rows), rows);
assert.throws(() => api.mark("xx"), TypeError);
assert.throws(() => api.mark("\udfff"), TypeError);
assert.throws(() => api.unit({ tag: "ok", value: [] }), TypeError);
assert.throws(() => api.nested({ tag: "none" }), TypeError);
assert.throws(() => api.handle({ tag: "ok", value: 42 }), TypeError);
assert.throws(() => api.reflect({ tag: "Other" }), TypeError);
assert.throws(() => api.reflect({ tag: "Pair", value: [2n] }), TypeError);
assert.throws(() => api.rows([{ ...row, marks: ["\ud800"] }]), TypeError);
assert.throws(() => api.rows([{ ...row, reading: undefined }]), TypeError);
assert.throws(() => api.rows([{ ...row, extra: true }]), TypeError);
assert.throws(() => api.rows([{ ...row, marks: [null] }]), TypeError);
assert.throws(() => api.gauges([{ tag: "Exact", value: 2n ** 63n }]), TypeError);
assert.throws(() => api.gauge({ tag: "Signal", value: 1 }), TypeError);
assert.deepEqual(api.rows([]), []);
"#).unwrap();
    run(dir, "node", &["probe.mjs"]);
}

#[test]
fn wit_escapes_keywords_and_reserves_explicit_labels_before_wildcards() {
    let tmp = tempdir().unwrap();
    let dir = tmp.path();
    fs::write(dir.join("entry.shiki"),"pub fn foo__bar(_x: Int, _: Int, arg0: Int) -> Int { _x + arg0 }\npub fn foo_(a_: Int) -> Int { a_ }").unwrap();
    success(cli(dir, &["entry.shiki", "--target", "wit"]));
    let wit = fs::read_to_string(dir.join("entry.wit")).unwrap();
    assert!(
        wit.contains("foo-bar: func(x: s64, arg1: s64, arg0: s64)"),
        "{wit}"
    );
    assert!(wit.contains("foo: func(a: s64)"), "{wit}");
}

#[test]
#[ignore = "requires Node.js 24"]
fn canonical_memory_reuses_input_and_result_pages() {
    let tmp = tempdir().unwrap();
    let dir = tmp.path();
    fs::write(
        dir.join("arena.shiki"),
        r#"
pub fn echo(x: String) -> String { x }
pub fn strings(x: Array[String]) -> Array[String] { x }
pub fn scalar(x: Char) -> Char { x }
pub fn unit() {}
"#,
    )
    .unwrap();
    success(cli(dir, &["arena.shiki", "--target", "browser"]));
    fs::write(dir.join("arena-test.mjs"), include_str!("arena.mjs")).unwrap();
    run(dir, "node", &["arena-test.mjs"]);
}

#[test]
#[ignore = "requires Node.js 24"]
fn canonical_discriminant_grows_after_256_cases() {
    let tmp = tempdir().unwrap();
    let dir = tmp.path();
    let cases = (0..257)
        .map(|i| format!("Case{i}"))
        .collect::<Vec<_>>()
        .join(", ");
    fs::write(
        dir.join("tags.shiki"),
        format!("pub enum Tag {{ {cases} }}\npub fn echo(xs: Array[Tag]) -> Array[Tag] {{ xs }}\n"),
    )
    .unwrap();
    success(cli(dir, &["tags.shiki", "--target", "browser"]));
    fs::write(
        dir.join("probe.mjs"),
        r#"
import { instantiate, url } from "./tags.mjs";
import { readFileSync } from "node:fs";
import assert from "node:assert/strict";
const api = instantiate(readFileSync(url));
const values = [0, 255, 256, 1].map(i => ({ tag: "Case" + i }));
assert.deepEqual(api.echo(values), values);
"#,
    )
    .unwrap();
    run(dir, "node", &["probe.mjs"]);
}
