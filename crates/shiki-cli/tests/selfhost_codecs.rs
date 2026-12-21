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
        .args(["--target=native", "--pipeline=core", "-o"])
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
    verify_source_parity(dir, stage, "stdlib_modules_probe", stdlib_probe);
}
