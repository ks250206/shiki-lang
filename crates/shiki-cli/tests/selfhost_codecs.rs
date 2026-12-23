//! Stage 2 static compile-time typed codecs (Phase 13.1, Issue #584).
//! Verifies Json, Toml, Yaml, and Csv codegen under `--target native --pipeline core`
//! (`frontend=stage2`, `actualRoute=core`) with byte-for-byte parity against the
//! reference interpreter and no runtime reflection or interpreter fallback.
#![cfg(not(target_family = "wasm"))]
#[path = "selfhost/stage1.rs"]
mod stage1;

use object::{Object, ObjectSymbol};
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

const RUST: &str = env!("CARGO_BIN_EXE_shiki");

fn success(output: Output) -> Output {
    assert!(
        output.status.success(),
        "command failed ({:?}):\nstdout:\n{}\nstderr:\n{}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap()
}

fn has_providers_archive() -> bool {
    let archive = if cfg!(target_env = "msvc") {
        "shiki_providers.lib"
    } else {
        "libshiki_providers.a"
    };
    repo_root().join("target/release").join(archive).is_file()
}

fn resolve_stage2(dir: &Path) -> Option<PathBuf> {
    if cfg!(shiki_embedded_stage2) {
        return None;
    }
    if let Some(stage) = std::env::var_os("SHIKI_TEST_STAGE2") {
        return Some(PathBuf::from(stage));
    }
    let seed = dir.join(format!("stage1{}", std::env::consts::EXE_SUFFIX));
    stage1::build(&seed);
    Some(seed)
}

fn build_core(dir: &Path, stage: Option<&Path>, src: &Path, exe: &Path, trace: &Path) -> Output {
    let _ = fs::remove_file(trace);
    let _ = fs::remove_file(exe);
    let mut cmd = Command::new(RUST);
    cmd.current_dir(dir)
        .env_remove("SHIKI_FRONTEND")
        .env_remove("SHIKI_TEST_FORCE_LEGACY_FALLBACK")
        .env_remove("SHIKI_STAGE2_BIN")
        .env("SHIKI_CACHE_DIR", dir.join("cache"))
        .env("SHIKI_PIPELINE", "core")
        .env("SHIKI_PIPELINE_TRACE", trace)
        .args(["build"])
        .arg(src)
        // Explanations need source paths for every injected provider too.
        .args(["--target=native", "--pipeline=core", "--explain", "-o"])
        .arg(exe);
    if let Some(s) = stage {
        cmd.env("SHIKI_STAGE2_BIN", s);
    }
    let out = success(cmd.output().unwrap());
    let rows: Vec<Value> = fs::read_to_string(trace)
        .unwrap()
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(rows.len(), 1, "expected 1 trace event, got {rows:?}");
    assert_eq!(rows[0]["frontend"], "stage2", "{}", rows[0]);
    assert_eq!(rows[0]["actualRoute"], "core", "{}", rows[0]);
    out
}

fn verify_file_parity(dir: &Path, stage: Option<&Path>, name: &str, src: &Path) -> PathBuf {
    let exe = dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
    let trace = dir.join(format!("{name}.trace.jsonl"));
    build_core(dir, stage, src, &exe, &trace);

    let expected = success(
        Command::new(RUST)
            .current_dir(dir)
            .args(["run"])
            .arg(src)
            .args(["--frontend", "stage0", "--target", "interpreter"])
            .output()
            .unwrap(),
    );
    let actual = success(Command::new(&exe).current_dir(dir).output().unwrap());
    assert_eq!(
        actual.status.code(),
        expected.status.code(),
        "{name}: exit code mismatch"
    );
    assert_eq!(
        String::from_utf8_lossy(&actual.stdout),
        String::from_utf8_lossy(&expected.stdout),
        "{name}: stdout parity mismatch"
    );
    assert_eq!(
        String::from_utf8_lossy(&actual.stderr),
        String::from_utf8_lossy(&expected.stderr),
        "{name}: stderr parity mismatch"
    );
    exe
}

fn verify_source_parity(dir: &Path, stage: Option<&Path>, name: &str, source: &str) -> PathBuf {
    let src = dir.join(format!("{name}.shiki"));
    fs::write(&src, source).unwrap();
    verify_file_parity(dir, stage, name, &src)
}

#[test]
fn stage2_static_typed_codecs_parity_and_stdlib() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let stage_buf = resolve_stage2(dir);
    let stage = stage_buf.as_deref();
    let providers = has_providers_archive();
    let root = repo_root();

    // 1. Conformance codec suites (pure JSON/CSV always; TOML/YAML/Regex when providers built).
    let pure_suites = [
        "codecs",
        "json-codec",
        "csv-serde",
        "csv-text-stream",
        "csv",
        "serde-parse-json",
    ];
    for suite in pure_suites {
        let path = root.join(format!("tests/conformance/{suite}.shiki"));
        verify_file_parity(dir, stage, suite, &path);
    }
    if providers {
        for suite in [
            "std-toml-codecs",
            "std-yaml-codecs",
            "std-yaml-text",
            "std-regex-json",
            "generic-codecs-only",
        ] {
            let path = root.join(format!("tests/conformance/{suite}.shiki"));
            verify_file_parity(dir, stage, suite, &path);
        }
    }

    // 2. Comprehensive edge-case parity (Option[Option[T]], strict vs lenient,
    //    duplicate keys, tagged/adjacent/untagged enums, recursive types & 128-level
    //    depth limit, generic T: Codec + function values, custom serde, flatten,
    //    Quantity, CSV edge cases, large numbers, 4/16 MiB size-limit boundaries).
    let edge_json_csv = r#"import std.csv as csv

@serde(rename_all = "camelCase")
struct Meta {
  @serde(rename = "site-id") site_id: String,
  batch: Int,
}

@serde(rename_all = "snake_case", unit = "string")
enum Kind {
  Voltage,
  @serde(rename = "temp_c") Temperature,
}

@serde(tag = "type", rename_all = "snake_case")
enum Event {
  Ping,
  Recorded(Meta),
}

@serde(tag = "k", content = "v")
enum Adj { Empty, One(Int), Two(Int, String) }

@serde(untagged, unit = "string")
enum AnyVal { NoneTag, I(Int), S(String) }

struct Patch {
  name: Option[Option[String]],
  age: Option[Int],
}

@serde(deny_unknown_fields)
struct StrictRec { a: Int }

@serde(allow_unknown_fields)
struct LooseRec { a: Int }

enum Tree { Leaf(Int), Node(Array[Tree]) }

fn level_enc(n: Int) -> String { n.to_string() }
fn level_dec(s: String) -> Result[Int, String] { s.parse[Int]() }
fn default_retries() -> Int { 3 }

@serde(rename_all = "camelCase", allow_unknown_fields)
struct Reading {
  @serde(flatten) meta: Meta,
  kind: Kind,
  @serde(unit = "ms") latency: Quantity[F64, Second],
  @serde(unit = "°C") temp: Quantity[F64, Kelvin],
  @serde(default = default_retries) retries: Int,
  @serde(serialize = level_enc, deserialize = level_dec) level: Int,
  @serde(skip_if_none) note: Option[String],
  @serde(skip) local_id: Int,
}

fn dec[T: Codec](s: String) -> Result[T, String] { Json.decode(s) }
fn apply(f: fn(String) -> Result[Meta, String]) -> Result[Meta, String] {
  f("{\"site-id\":\"fn\",\"batch\":9}")
}

struct CsvRow {
  @csv("id/no") id: Int,
  note: Option[String],
  val: F64,
}

fn main() effects { Console } {
  // Option[Option[T]] (ADR 0205)
  for s in ["{}", "{\"name\":null}", "{\"name\":\"x\",\"age\":4}"] {
    let p: Patch = Json.decode(s).unwrap()
    println((p, Json.encode(p).unwrap()))
  }
  // Strict vs lenient & duplicate keys
  let s1: Result[StrictRec, String] = Json.decode("{\"a\":1,\"b\":2}")
  let s2: Result[StrictRec, String] = Json.decode_lenient("{\"a\":1,\"b\":2}")
  let l1: Result[LooseRec, String] = Json.decode("{\"a\":1,\"b\":2}")
  let dup: Result[LooseRec, String] = Json.decode_lenient("{\"a\":1,\"a\":2}")
  let dup_ign: Result[LooseRec, String] = Json.decode_lenient("{\"a\":1,\"x\":1,\"x\":2}")
  println((s1, s2, l1, dup, dup_ign))

  // Flatten, unit, custom, default, skip, skip_if_none
  let r = Reading {
    meta: Meta { site_id: "lab-1", batch: 7 },
    kind: Kind.Temperature,
    latency: Quantity[F64, Second](0.025),
    temp: Quantity[F64, Kelvin](298.15),
    retries: 3,
    level: 9,
    note: None,
    local_id: 0,
  }
  let j = Json.encode(r).unwrap()
  let j_dec: Result[Reading, String] = Json.decode(j)
  println((j, Json.encode_declared(r), j_dec))
  println(Json.encode_pretty(r).unwrap())

  // Enums: internal, adjacent, untagged
  let ev1: Result[Event, String] = Json.decode("{\"type\":\"recorded\",\"site-id\":\"q\",\"batch\":5}")
  let ev2: Result[Event, String] = Json.decode("{\"type\":\"ping\"}")
  let adj1: Result[Adj, String] = Json.decode("{\"k\":\"Two\",\"v\":[1,\"ok\"]}")
  let any1: Result[AnyVal, String] = Json.decode("\"NoneTag\"")
  println((ev1, ev2, adj1, any1))

  // Generic Codec function value
  println(apply(dec))

  // Recursive types & exact 128-level recursion limit
  let mut deep = Tree.Leaf(0)
  for _ in 0..<127 { deep = Tree.Node([deep]) }
  println(Json.encode(deep).is_ok())
  println(Json.encode(Tree.Node([deep])))
  let mut nested = ""
  for _ in 0..<135 { nested = nested + "{\"Node\":[[" }
  let bad_tree: Result[Tree, String] = Json.decode(nested)
  println(bad_tree)

  // Large numbers & non-finite floats
  println(Json.encode([Int.MIN, Int.MAX]))
  let ovf: Result[Array[Int], String] = Json.decode("[9223372036854775808]")
  let sub: Result[Array[F64], String] = Json.decode("[5e-324,1.7976931348623157e308,-0.0]")
  println((ovf, sub, Json.encode([0.0 / 0.0])))

  // CSV edge cases: empty vs quoted empty, embedded newlines, BOM, decimal comma, streaming
  let csv_text = "\u{feff}id/no;note;val\r\n1;;1,25\r\n2;\"a\nb\"\"c\";-0,5\r\n3;\"\";0,0\r\n"
  let opts = csv.options().with_delimiter(';').with_decimal(',')
  let rows: Array[CsvRow] = Csv.decode_options(csv_text, opts).unwrap()
  println(rows)
  println(Csv.encode_options(rows, opts).unwrap())
  let mut rd = csv.open_text("id/no,note,val\n1,,2.5\n2,\"\",3.0\n", csv.options()).unwrap()
  loop {
    match csv.next_text(rd).unwrap() {
      None => break,
      Some((cells, next)) => {
        let row: CsvRow = Csv.decode_record(rd.header, cells, rd.options).unwrap()
        println(row)
        rd = next
      },
    }
  }

  // Size-limit boundaries (16 MiB JSON & CSV)
  let mut s16 = "a".repeat(65536)
  for _ in 0..<8 { s16 = s16 + s16 }
  let bad_json: Result[String, String] = Json.decode("\"" + s16 + "\"")
  let bad_csv: Result[Array[CsvRow], String] = Csv.decode("id/no,note,val\n1," + s16 + ",1\n")
  println((bad_json, bad_csv))
}
"#;
    let json_exe = verify_source_parity(dir, stage, "edge_json_csv", edge_json_csv);

    // 3. Dead-stripping & no-interpreter-fallback check on JSON/CSV-only binary
    let bytes = fs::read(&json_exe).unwrap();
    let obj = object::File::parse(bytes.as_slice()).unwrap();
    for sym in obj.symbols().chain(obj.dynamic_symbols()) {
        let name = sym.name().unwrap_or("").to_lowercase();
        for forbidden in [
            "cranelift",
            "regalloc2",
            "shiki_emit",
            "shiki_compiler",
            "shiki_jit",
            "shiki_provider_v1_formats",
        ] {
            assert!(
                !name.contains(forbidden),
                "unexpected symbol `{name}` in pure JSON/CSV Stage 2 binary"
            );
        }
    }

    // 4. TOML & YAML edge cases + 4 MiB boundaries (when providers archive exists)
    if providers {
        let edge_toml_yaml = r#"import std.bytes as bytes

struct Patch {
  name: Option[Option[String]],
  age: Option[Int],
}
struct Comment {
  text: String,
  replies: Array[Comment],
}
fn main() effects { Console } {
  for s in ["{}", "{\"name\":null}", "{\"name\":\"x\",\"age\":4}"] {
    let p: Patch = Json.decode(s).unwrap()
    println((p, Yaml.encode(p).unwrap()))
  }
  println(Toml.encode(Patch { name: Some(None), age: None }))
  println(Toml.encode(Patch { name: None, age: Some(1) }))
  let y_null: Result[Patch, String] = Yaml.decode("name: ~\n")
  let y_miss: Result[Patch, String] = Yaml.decode("age: 2\n")
  let y_plain: Result[Comment, String] = Yaml.decode("text: 0123\nreplies:\n  - text: no\n    replies: []\n")
  let t_dup: Result[Patch, String] = Toml.decode("age = 1\nage = 2\n")
  let y_dup: Result[Patch, String] = Yaml.decode("age: 1\nage: 2\n")
  println((y_null, y_miss, y_plain, t_dup.is_err(), y_dup.is_err()))

  // 4 MiB TOML/YAML boundaries & invalid UTF-8
  let mut s4 = "x".repeat(65536)
  for _ in 0..<6 { s4 = s4 + s4 }
  let over = s4 + "x"
  let t_big: Result[Patch, String] = Toml.decode(over)
  let y_big: Result[String, String] = Yaml.decode(over)
  let bad_utf8 = bytes.from_utf8([255, 254])
  println((t_big, y_big, bad_utf8.is_err()))
}
"#;
        let toml_exe = verify_source_parity(dir, stage, "edge_toml_yaml", edge_toml_yaml);
        let bytes = fs::read(&toml_exe).unwrap();
        let obj = object::File::parse(bytes.as_slice()).unwrap();
        for sym in obj.symbols().chain(obj.dynamic_symbols()) {
            let name = sym.name().unwrap_or("").to_lowercase();
            for forbidden in [
                "cranelift",
                "regalloc2",
                "shiki_emit",
                "shiki_compiler",
                "shiki_jit",
            ] {
                assert!(
                    !name.contains(forbidden),
                    "unexpected compiler symbol `{name}` in TOML/YAML Stage 2 binary"
                );
            }
        }
    }

    // 5. Representative tests across target std modules under Stage 2 Core
    let stdlib_probe = r##"import std.serde as serde
import std.csv as csv
import std.data as data
import std.ui as ui
import std.plot as plot
import std.nn as nn
import std.ml as ml
import std.vector as vector

fn main() -> Result[Unit, String] effects { Console } {
  // std.serde
  let v = serde.parse_json("{\"k\":[1,2.5,true,null,\"hi\"]}")?
  println(v.to_json())

  // std.csv + std.data
  let csv_in = "name,score\na,10\nb,20\n"
  let df = data.read_csv(csv_in)?
  let df_json = data.to_json(df)?
  let df2 = data.from_json(df_json)?
  println(data.ints(df2, "score")?.values)
  let rd = csv.open_text(csv_in, csv.options())?
  let (row1, _) = csv.next_text(rd)?.unwrap()
  println(row1)

  // std.ui
  println(ui.table(["c1", "c2"], [["x", "1"]])?)
  println(ui.markdown("# title")?)

  // std.plot
  let ax = plot.Axis { label: "x", low: 0.0, high: 1.0, intervals: 2 }
  let ay = plot.Axis { label: "y", low: 0.0, high: 2.0, intervals: 2 }
  let panel = plot.panel(ax, ay, [plot.line("s", ("", [0.0, 1.0]), ("", [1.0, 2.0]))])?
  println(plot.show("demo", [panel])?.starts_with("{\"panels\":"))

  // std.nn
  let nn_json = nn.encode([0.5, -0.25], [1, 1])?
  println(nn.decode(nn_json, [1, 1])?)

  // std.ml
  let mdl = ml.linear([1.0, 2.0, 3.0], [2.0, 4.0, 6.0])?
  let mdl_json = ml.encode_model(mdl)?
  let mdl2 = ml.decode_model(mdl_json)?
  println(ml.predict(mdl2, 4.0))

  // std.vector
  let idx = vector.index(2, vector.Metric.Cosine)?.add("a", [1.0, 0.0])?.add("b", [0.0, 1.0])?
  let idx_json = idx.to_json()?
  let idx2 = vector.from_json(idx_json)?
  println(idx2.dim)
  Ok(())
}
"##;
    // 6. Adversarial review regression tests (B2, B3, B4, B5)
    // B2: @serde(default) / @serde(skip) honors field defaults, user impl Default,
    //     @derive(Default) enums, and rejects types without Default.
    let b2_defaults_json = r#"@derive(Eq)
struct Limits {
  max: Int = 100,
  label: String = "default-limit",
}
@derive(Eq)
struct CustomDef {
  tag: String,
  n: Int,
}
impl Default for CustomDef {
  fn default() -> Self { CustomDef { tag: "custom", n: 42 } }
}
impl CustomDef {
  fn default() -> Self { CustomDef { tag: "inherent", n: -1 } }
}
@derive(Default, Eq)
enum Mode {
  Fast,
  Slow,
}
@derive(Default, Eq)
struct MixedDef {
  count: Int = 7,
  label: String,
  inner: Limits,
  flag: Bool = true,
}
@derive(Eq)
struct Page[T] {
  items: Array[T] = [],
  total: Int = 0,
}
@derive(Eq)
struct Boxed[T] {
  value: T,
  tag: String,
}
impl[T: Default] Default for Boxed[T] {
  fn default() -> Self { Boxed { value: T.default(), tag: "boxed" } }
}
impl[T: Default] Boxed[T] {
  fn default() -> Self { Boxed { value: T.default(), tag: "inherent" } }
}
@derive(Eq)
struct Wrap[T] {
  items: Array[T],
  label: String,
}
impl[T] Default for Wrap[T] {
  fn default() -> Self { Wrap { items: [], label: "wrap" } }
}
@derive(Eq)
struct Cfg {
  @serde(default) limits: Limits,
  @serde(default) custom: CustomDef,
  @serde(skip) skipped_limits: Limits,
  @serde(skip) skipped_custom: CustomDef,
  @serde(default) mode: Mode,
  @serde(default) mixed: MixedDef,
  @serde(default) page: Page[Int],
  @serde(default) boxed: Boxed[Int],
  @serde(default) wrap: Wrap[String],
  name: String,
}
fn main() effects { Console } {
  let j: Cfg = Json.decode("{\"name\":\"svc\"}").unwrap()
  println(j)
  assert j.limits.max == 100 && j.limits.label == "default-limit"
  assert j.custom.tag == "custom" && j.custom.n == 42
  assert j.skipped_limits.max == 100 && j.skipped_custom.n == 42
  assert j.mode == Mode.Fast
  assert j.mixed.count == 7 && j.mixed.label == "" && j.mixed.inner.max == 100 && j.mixed.flag
  assert j.page.items.len() == 0 && j.page.total == 0
  assert j.boxed.value == 0 && j.boxed.tag == "boxed"
  assert j.wrap.items.len() == 0 && j.wrap.label == "wrap"
}
"#;
    verify_source_parity(dir, stage, "b2_default_impls_json", b2_defaults_json);
    // R5-B1: user-declared `struct T` with inherent `fn default() -> Self` must
    // not collide with the generated `<prefix>_default` helper's type parameter.
    let r5_struct_t_default = r#"@derive(Eq)
struct T {
  x: Int,
}
impl T {
  fn default() -> Self { T { x: 99 } }
}
@derive(Default, Eq)
struct Limits {
  max: Int = 100,
  label: String = "default-limit",
}
@derive(Eq)
struct Holder {
  @serde(default) limits: Limits,
  name: String,
}
fn main() effects { Console } {
  let h: Holder = Json.decode("{\"name\":\"ok\"}").unwrap()
  println((T.default().x, h))
  assert T.default().x == 99
  assert h.limits.max == 100 && h.limits.label == "default-limit"
}
"#;
    verify_source_parity(dir, stage, "r5_b1_struct_t_default", r5_struct_t_default);
    if providers {
        let b2_defaults_ty = r#"@derive(Eq)
struct Limits {
  max: Int = 100,
  label: String = "default-limit",
}
@derive(Eq)
struct CustomDef {
  tag: String,
  n: Int,
}
impl Default for CustomDef {
  fn default() -> Self { CustomDef { tag: "custom", n: 42 } }
}
impl CustomDef {
  fn default() -> Self { CustomDef { tag: "inherent", n: -1 } }
}
@derive(Default, Eq)
enum Mode {
  Fast,
  Slow,
}
@derive(Eq)
struct Page[T] {
  items: Array[T] = [],
  total: Int = 0,
}
@derive(Eq)
struct Boxed[T] {
  value: T,
  tag: String,
}
impl[T: Default] Default for Boxed[T] {
  fn default() -> Self { Boxed { value: T.default(), tag: "boxed" } }
}
impl[T: Default] Boxed[T] {
  fn default() -> Self { Boxed { value: T.default(), tag: "inherent" } }
}
@derive(Eq)
struct Cfg {
  @serde(default) limits: Limits,
  @serde(default) custom: CustomDef,
  @serde(skip) skipped_limits: Limits,
  @serde(skip) skipped_custom: CustomDef,
  @serde(default) mode: Mode,
  @serde(default) page: Page[Int],
  @serde(default) boxed: Boxed[Int],
  name: String,
}
fn main() effects { Console } {
  let j: Cfg = Json.decode("{\"name\":\"svc\"}").unwrap()
  let t: Cfg = Toml.decode("name = \"svc\"\n").unwrap()
  let y: Cfg = Yaml.decode("name: svc\n").unwrap()
  println((t, y))
  assert j == t && t == y
}
"#;
        verify_source_parity(dir, stage, "b2_default_impls_ty", b2_defaults_ty);
    }

    // B2 negative: type without Default must be rejected at compile time.
    {
        let bad_src = dir.join("b2_no_default.shiki");
        let bad_exe = dir.join("b2_no_default.exe");
        fs::write(
            &bad_src,
            "struct NoDef { x: Int }\nstruct Bad { @serde(default) d: NoDef, name: String }\nfn main() effects { Console } { let r: Result[Bad, String] = Json.decode(\"{\\\"name\\\":\\\"a\\\"}\"); println(r) }\n",
        )
        .unwrap();
        let compiler = stage.unwrap_or_else(|| Path::new(RUST));
        let build = Command::new(compiler)
            .args([
                "build",
                "--target",
                "native",
                "--pipeline",
                "core",
                "-o",
                bad_exe.to_str().unwrap(),
                bad_src.to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert!(
            !build.status.success(),
            "expected Stage 2 compile rejection for @serde(default) on NoDef"
        );
        let stderr = String::from_utf8_lossy(&build.stderr);
        assert!(
            stderr.contains("does not implement Default"),
            "unexpected diagnostic for B2 NoDef: {stderr}"
        );

        let inh_src = dir.join("b2_inherent_default.shiki");
        let inh_exe = dir.join("b2_inherent_default.exe");
        fs::write(
            &inh_src,
            "struct InherentDef { x: Int }\nimpl InherentDef { fn default(self: Self) -> Int { self.x } }\nstruct BadInherent { @serde(default) d: InherentDef, name: String }\nfn main() effects { Console } { let r: Result[BadInherent, String] = Json.decode(\"{\\\"name\\\":\\\"a\\\"}\"); println(r) }\n",
        )
        .unwrap();
        let inh_build = Command::new(compiler)
            .args([
                "build",
                "--target",
                "native",
                "--pipeline",
                "core",
                "-o",
                inh_exe.to_str().unwrap(),
                inh_src.to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert!(
            !inh_build.status.success(),
            "expected Stage 2 compile rejection for @serde(default) on InherentDef"
        );
        let inh_stderr = String::from_utf8_lossy(&inh_build.stderr);
        assert!(
            inh_stderr.contains("does not implement Default"),
            "unexpected diagnostic for B2 InherentDef: {inh_stderr}"
        );

        let inh0_src = dir.join("b2_inherent_zero_default.shiki");
        let inh0_exe = dir.join("b2_inherent_zero_default.exe");
        fs::write(
            &inh0_src,
            "struct InherentZero { x: Int }\nimpl InherentZero { fn default() -> Self { InherentZero { x: 9 } } }\nstruct BadInherentZero { @serde(default) d: InherentZero, name: String }\nfn main() effects { Console } { let r: Result[BadInherentZero, String] = Json.decode(\"{\\\"name\\\":\\\"a\\\"}\"); println(r) }\n",
        )
        .unwrap();
        let inh0_build = Command::new(compiler)
            .args([
                "build",
                "--target",
                "native",
                "--pipeline",
                "core",
                "-o",
                inh0_exe.to_str().unwrap(),
                inh0_src.to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert!(
            !inh0_build.status.success(),
            "expected Stage 2 compile rejection for @serde(default) on InherentZero"
        );
        let inh0_stderr = String::from_utf8_lossy(&inh0_build.stderr);
        assert!(
            inh0_stderr.contains("does not implement Default"),
            "unexpected diagnostic for B2 InherentZero: {inh0_stderr}"
        );
    }

    // B3: Cross-module custom-serde helper cache isolation (mod_a.Rec vs mod_b.Rec)
    {
        let b3_dir = dir.join("b3_cross_mod");
        fs::create_dir_all(&b3_dir).unwrap();
        fs::write(
            b3_dir.join("mod_a.shiki"),
            r#"module mod_a
pub fn enc_a(v: Int) -> Int { v - 10 }
pub fn dec_a(w: Int) -> Int { w + 10 }
pub struct Rec {
  @serde(serialize = "enc_a", deserialize = "dec_a")
  pub v: Int,
}
"#,
        )
        .unwrap();
        fs::write(
            b3_dir.join("mod_b.shiki"),
            r#"module mod_b
pub fn enc_b(v: Int) -> Int { v - 200 }
pub fn dec_b(w: Int) -> Int { w + 200 }
pub struct Rec {
  @serde(serialize = "enc_b", deserialize = "dec_b")
  pub v: Int,
}
"#,
        )
        .unwrap();
        let b3_main = b3_dir.join("main.shiki");
        let body = if providers {
            r#"import mod_a
import mod_b
fn main() effects { Console } {
  let ja: mod_a.Rec = Json.decode("{\"v\":5}").unwrap()
  let jb: mod_b.Rec = Json.decode("{\"v\":5}").unwrap()
  let ta: mod_a.Rec = Toml.decode("v = 5\n").unwrap()
  let tb: mod_b.Rec = Toml.decode("v = 5\n").unwrap()
  let ya: mod_a.Rec = Yaml.decode("v: 5\n").unwrap()
  let yb: mod_b.Rec = Yaml.decode("v: 5\n").unwrap()
  println((ja.v, jb.v, ta.v, tb.v, ya.v, yb.v))
  assert ja.v == 15 && jb.v == 205
  assert ta.v == 15 && tb.v == 205
  assert ya.v == 15 && yb.v == 205
}
"#
        } else {
            r#"import mod_a
import mod_b
fn main() effects { Console } {
  let ja: mod_a.Rec = Json.decode("{\"v\":5}").unwrap()
  let jb: mod_b.Rec = Json.decode("{\"v\":5}").unwrap()
  println((ja.v, jb.v))
  assert ja.v == 15 && jb.v == 205
}
"#
        };
        fs::write(&b3_main, body).unwrap();
        verify_file_parity(&b3_dir, stage, "b3_cross_mod_custom", &b3_main);
    }

    // B4: Untagged-enum decoding threads the value budget across failed attempts
    //     so deeply nested backtracking fails fast instead of taking O(2^n).
    let b4_untagged_dos = if providers {
        r#"@serde(untagged)
enum U {
  A(Array[U]),
  B(Array[U]),
}
fn main() effects { Console } {
  let input = "[".repeat(80) + "1" + "]".repeat(80)
  let j: Result[U, String] = Json.decode(input)
  let y: Result[U, String] = Yaml.decode(input)
  println((j, y))
  assert j.is_err() && y.is_err()
}
"#
    } else {
        r#"@serde(untagged)
enum U {
  A(Array[U]),
  B(Array[U]),
}
fn main() effects { Console } {
  let input = "[".repeat(80) + "1" + "]".repeat(80)
  let j: Result[U, String] = Json.decode(input)
  println(j)
  assert j.is_err()
}
"#
    };
    let t_b4 = std::time::Instant::now();
    verify_source_parity(dir, stage, "b4_untagged_budget", b4_untagged_dos);
    assert!(
        t_b4.elapsed().as_secs() < 30,
        "untagged-enum budget test took too long: {:?}",
        t_b4.elapsed()
    );

    // B5: Linear O(n) scaling of csv.open_text / csv.next_text on 3,000 rows
    let b5_csv_linear = r#"import std.csv as csv
struct Item { id: Int, name: String }
fn main() -> Result[Unit, String] effects { Console } {
  let mut rows: Array[String] = ["id,name"]
  for i in 0..<3000 {
    rows = rows.push(i.to_string() + ",row_" + i.to_string())
  }
  let text = rows.join("\n") + "\n"
  let mut rd = csv.open_text(text, csv.options())?
  let mut count = 0
  let mut sum = 0
  let mut last = ""
  loop {
    match csv.next_text(rd)? {
      Some((cells, next)) => {
        let item: Item = Csv.decode_record(next.header, cells, next.options)?
        count += 1
        sum += item.id
        last = item.name
        rd = next
      },
      None => break,
    }
  }
  println((count, sum, last))
  assert count == 3000 && sum == 4498500 && last == "row_2999"
  Ok(())
}
"#;
    verify_source_parity(dir, stage, "b5_csv_linear_stream", b5_csv_linear);

    verify_source_parity(dir, stage, "stdlib_modules_probe", stdlib_probe);

    // 6. Typed JSON over a generated corpus, and its allocations (Issue #661).
    json_decode_parity(dir, stage, "json_decode", 20_000, |s| s);
    json_decode_parity(dir, stage, "json_decode_recursive", 300, |s| s);
    json_decode_parity(dir, stage, "json_decode_names", 13, |s| {
        ["a", "b", "c", "d"].iter().fold(s, |s, name| {
            s.replace(
                &format!("NAME_{}", name.to_uppercase()),
                &name.repeat(40_000),
            )
        })
    });
    json_reader_is_private(dir, stage);
    json_key_index_limit(dir, stage);
    json_key_tables_are_written_once(dir);
    json_decode_allocations(dir, stage);
}

/// Values, messages and positions equal the interpreter's, byte for byte.
fn json_decode_parity(
    dir: &Path,
    stage: Option<&Path>,
    name: &str,
    least: usize,
    edit: impl Fn(String) -> String,
) {
    let source = match name {
        "json_decode" => include_str!("selfhost/json_decode.shiki"),
        "json_decode_recursive" => include_str!("selfhost/json_decode_recursive.shiki"),
        "json_decode_names" => include_str!("selfhost/json_decode_names.shiki"),
        _ => unreachable!(),
    };
    let src = dir.join(format!("{name}.shiki"));
    fs::write(&src, edit(source.to_owned())).unwrap();
    let exe = dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
    build_core(
        dir,
        stage,
        &src,
        &exe,
        &dir.join(format!("{name}.trace.jsonl")),
    );
    let expected = success(
        Command::new(RUST)
            .current_dir(dir)
            .arg("run")
            .arg(&src)
            .args(["--frontend", "stage0", "--target", "interpreter"])
            .output()
            .unwrap(),
    )
    .stdout;
    let actual = success(Command::new(&exe).current_dir(dir).output().unwrap()).stdout;
    if expected != actual {
        // The whole output can be over 1 MB, so show the first differences only.
        let (want, got) = (
            String::from_utf8_lossy(&expected),
            String::from_utf8_lossy(&actual),
        );
        let different: Vec<_> = want
            .split('\n')
            .zip(got.split('\n'))
            .enumerate()
            .filter(|(_, (want, got))| want != got)
            .take(10)
            .collect();
        panic!(
            "{name}: {} and {} bytes; first (line, (interpreter, native)): {different:#?}",
            expected.len(),
            actual.len()
        );
    }
    let lines = expected.iter().filter(|&&b| b == b'\n').count();
    assert!(lines >= least, "{name}: only {lines} results");
}

/// The readers trust their offsets, so a program that could call them could
/// cut a character in half. Only generated decoders may.
fn json_reader_is_private(dir: &Path, stage: Option<&Path>) {
    // Whatever is public takes whole strings and values, never a position.
    let provider = include_str!("../src/providers/serde.shiki");
    for line in provider.lines().filter(|l| l.starts_with("pub ")) {
        assert!(
            line.starts_with("pub fn native_") || line.starts_with("pub fn v_"),
            "public in std.serde: {line}"
        );
        assert!(!line.contains("JsonCursor"), "{line}");
    }
    for (n, call) in [
        "serde.js_text(\"é\", 1)",
        "serde.js_key(\"\", 0, \"\", 1, 0, 0)",
        "serde.js_want(\"a\", 33554432, \"\", 1)",
        "serde.j_find(\"\", 1, \"a\")",
        "serde.raw_text(\"é\", 0, 1)",
        "serde.json_cursor(\"é\", false)",
        "serde.JsonCursor { text: \"é\", pos: 1, end: 9, remaining: 9, lenient: false }",
    ]
    .iter()
    .enumerate()
    {
        // The decoder in the same program makes the compiler open the readers.
        let source = format!(
            "import std.serde as serde\nfn main() effects {{ Console }} {{\n  let ok: Result[Array[Int], String] = Json.decode(\"[1]\")\n  println(ok)\n  let bad = {call}\n}}\n"
        );
        let src = dir.join(format!("json_private_{n}.shiki"));
        fs::write(&src, source).unwrap();
        let exe = dir.join(format!("json_private_{n}{}", std::env::consts::EXE_SUFFIX));
        let mut cmd = Command::new(RUST);
        cmd.current_dir(dir)
            .env_remove("SHIKI_FRONTEND")
            .env_remove("SHIKI_STAGE2_BIN")
            .env("SHIKI_CACHE_DIR", dir.join("cache"))
            .arg("build")
            .arg(&src)
            .args(["--target=native", "--pipeline=core", "-o"])
            .arg(&exe);
        if let Some(s) = stage {
            cmd.env("SHIKI_STAGE2_BIN", s);
        }
        let out = cmd.output().unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "accepted {call}");
        assert!(
            err.contains("SHK-N004") && err.contains("is private"),
            "{call}: {err}"
        );
        assert!(!exe.exists());
    }
}

/// js_key packs the index above 46 bits of state, so 2^17 does not fit. A type
/// with that many names takes too long to compile. Instead, run the source of
/// the lookup itself over byte arrays, as only std.serde has the byte leaves.
fn json_key_index_limit(dir: &Path, stage: Option<&Path>) {
    let provider = include_str!("../src/providers/serde.shiki").replace("\r\n", "\n");
    let mut source = String::from(
        "const POS: Int = 33554431\nconst ONE: Int = 33554432\nfn raw_byte(text: Array[Int], i: Int) -> Int { text[i] }\nfn raw_text(text: Array[Int], start: Int, end: Int) -> Array[Int] { Array.from_fn(end - start, fn(i: Int) { text[start + i] }) }\n",
    );
    for name in [
        "skip_ws",
        "spaced",
        "name_at",
        "js_key",
        "same_name",
        "j_find",
    ] {
        let start = provider.find(&format!("\nfn {name}(")).unwrap();
        let len = provider[start..].find("\n}\n").unwrap() + 3;
        source += &provider[start..start + len]
            .replace(": String", ": Array[Int]")
            .replace(".byte_len()", ".len()");
    }
    source += r#"
fn main() effects { Console } {
  // Names 131071, 131072 and 131073 are x, y and z. All before are empty.
  let n = 131074
  let base = (n + 1) * 5
  let table = Array.from_fn(base + 3, fn(i: Int) {
    if i >= base { 120 + i - base } else {
      let at = base + (i / 5 - 131071).max(0)
      48 + (at >> (24 - i % 5 * 6)) % 64
    }
  })
  for (name, index) in [(120, 131071), (121, 131072), (122, 131073)] {
    assert j_find(table, n, [name]) == index
    for hint in [0, 131071, 131072] {
      let r = js_key([34, name, 34, 58, 49], 1048576 * ONE, table, n, hint, 58)
      if index < 131072 {
        assert r >> 46 == index && r & 70368744177663 == 1048576 * ONE + 4
      } else {
        assert r == -1
      }
    }
  }
  assert j_find(table, n, [119]) == -1
  println("limit holds")
}
"#;
    verify_source_parity(dir, stage, "json_key_index_limit", &source);
}

/// Names have no length limit of their own, so a second copy of a table could
/// push the generated source over the 16 MiB limit of a file.
fn json_key_tables_are_written_once(dir: &Path) {
    let dir = dir.join("json_tables");
    fs::create_dir_all(&dir).unwrap();
    for entry in fs::read_dir(repo_root().join("compiler")).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|e| e == "shiki") {
            fs::copy(&path, dir.join(path.file_name().unwrap())).unwrap();
        }
    }
    let src = dir.join("json_tables.shiki");
    // The names of one table follow each other nowhere else. Each generic
    // instance has its own decoder and so its own table.
    let source = r#"import check
import native_formats

fn main() effects { Console } {
  let source = "enum Shape[T] { @serde(rename = \"left_\") A(T), @serde(rename = \"right\") B }\n@serde(unit = \"string\") enum Mixed { @serde(rename = \"unit_\") C, @serde(rename = \"plain\") D, @serde(rename = \"load_\") E(Int), @serde(rename = \"more\") F(Int) }\nstruct Row { @serde(rename = \"first_\") a: Int, @serde(rename = \"last\") b: Int }\nfn main() {\n  let a: Result[Array[Shape[Int]], String] = Json.decode(\"[]\")\n  let b: Result[Array[Shape[String]], String] = Json.decode(\"[]\")\n  let c: Result[Array[Mixed], String] = Json.decode(\"[]\")\n  let d: Result[Array[Row], String] = Json.decode(\"[]\")\n}\n"
  match check.check_package([("@", source)]) {
    Ok(c) => {
      let made = native_formats.specialize(c, [("@", source)])[0].1
      for names in ["left_right", "unit_plain", "load_more", "first_last"] {
        println(names + " " + (made.split(names).len() - 1).to_string())
      }
    },
    Err(e) => println(e.message),
  }
}
"#;
    fs::write(&src, source).unwrap();
    let out = success(
        Command::new(RUST)
            .current_dir(&dir)
            .arg("run")
            .arg(&src)
            .args(["--frontend", "stage0", "--target", "interpreter"])
            .output()
            .unwrap(),
    );
    let text = String::from_utf8(out.stdout).unwrap();
    assert_eq!(
        text.lines().collect::<Vec<_>>(),
        [
            "left_right 2",
            "unit_plain 1",
            "load_more 1",
            "first_last 1"
        ]
    );
}

/// Counts are exact and repeatable, unlike times. The difference of two sizes
/// leaves only what one more record costs.
fn json_decode_allocations(dir: &Path, stage: Option<&Path>) {
    let src = dir.join("json_allocs.shiki");
    fs::write(&src, include_str!("selfhost/json_decode_allocs.shiki")).unwrap();
    let exe = dir.join(format!("json_allocs{}", std::env::consts::EXE_SUFFIX));
    build_core(dir, stage, &src, &exe, &dir.join("json_allocs.trace.jsonl"));
    let run = |shape: &str, records: usize, decodes: usize| -> usize {
        let out = success(
            Command::new(&exe)
                .args([&records.to_string(), &decodes.to_string(), shape])
                .env("SHIKI_NATIVE_COUNTS", "1")
                .output()
                .unwrap(),
        );
        let last = records - 1;
        let name = match shape {
            "escaped" => format!("a\\né\\\"{last}"),
            _ => format!("user{last}"),
        };
        let line = format!("({records}, {last}, \"{name}\", [1.5, 2.25, {last}])");
        let text = String::from_utf8(out.stdout).unwrap();
        assert_eq!(text.lines().collect::<Vec<_>>(), vec![line; decodes]);
        let err = String::from_utf8(out.stderr).unwrap();
        let count = |key: &str| -> usize {
            let rest = err.split_once(key).unwrap().1;
            rest.split_whitespace().next().unwrap().parse().unwrap()
        };
        assert_eq!(count("alloc_count="), count("free_count="), "{err}");
        count("alloc_count=")
    };
    // A record, its name, two results, the key table and two for the array (the
    // empty one and the first push) are 7. The name is a view of an input up to
    // 4 KiB. These inputs are larger, so a short name has its own bytes (#660).
    // Before #661 the first was 127. Three escapes add 7 pieces of the name.
    for (shape, most) in [("plain", 7), ("escaped", 13), ("reordered", 7)] {
        let decode = |records| {
            run(shape, records, 2)
                .checked_sub(run(shape, records, 1))
                .filter(|&n| n > 0)
                .expect("a second decode allocates")
        };
        let more = decode(2000)
            .checked_sub(decode(1000))
            .filter(|&n| n >= 1000)
            .expect("more records allocate more");
        assert!(
            more <= most * 1000,
            "{shape}: 1,000 more records cost {more}"
        );
    }
}
