//! ADR 0464 §2. Exercise both verified Core emitters against the interpreter.
#![cfg(not(target_family = "wasm"))]

use serde_json::{Value, json};
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

#[derive(Clone, Copy, Debug, PartialEq)]
enum Emitter {
    Rust,
    Stage2,
    Embedded,
}
use Emitter::*;

fn stage2() -> Option<PathBuf> {
    env::var_os("SHIKI_TEST_STAGE2")
        .or_else(|| env::var_os("SHIKI_STAGE2_BIN"))
        .map(|p| fs::canonicalize(p).unwrap())
}

fn available(emitter: Emitter) -> bool {
    match emitter {
        Stage2 => stage2().is_some(),
        Embedded => cfg!(shiki_embedded_stage2),
        Rust => true,
    }
}

fn shiki(dir: &Path, emitter: Emitter) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_shiki"));
    cmd.current_dir(dir)
        .env("SHIKI_CACHE_DIR", dir.join("cache"));
    for key in [
        "SHIKI_FRONTEND",
        "SHIKI_STAGE2_BIN",
        "SHIKI_STAGE2_HANDOFF",
        "SHIKI_TEST_EMITTER",
        "SHIKI_PIPELINE",
        "SHIKI_PIPELINE_TRACE",
        "SHIKI_TEST_FORCE_LEGACY_FALLBACK",
    ] {
        cmd.env_remove(key);
    }
    if emitter == Stage2 {
        cmd.env("SHIKI_STAGE2_BIN", stage2().unwrap());
    } else if emitter != Embedded {
        cmd.env("SHIKI_FRONTEND", "stage0");
    }
    cmd
}

fn node(dir: &Path, args: &[&str]) -> Output {
    Command::new("node")
        .current_dir(dir)
        .env("SHIKI_DIAGNOSTIC_FORMAT", "json")
        .args(args)
        .output()
        .unwrap()
}

fn build(dir: &Path, emitter: Emitter, package: bool) {
    let mut automatic = None;
    for pipeline in ["auto", "core"] {
        let trace = dir.join("trace.jsonl");
        let _ = fs::remove_file(&trace);
        let mut cmd = shiki(dir, emitter);
        cmd.env("SHIKI_PIPELINE_TRACE", &trace).args([
            "build",
            "main.shiki",
            "--target",
            "js",
            "--pipeline",
            pipeline,
            "--format=json",
        ]);
        if package {
            cmd.args(["--bindings", "typescript", "-o", "pkg"]);
        } else {
            cmd.args(["-o", "out.mjs"]);
        }
        let out = cmd.output().unwrap();
        if out.status.success() {
            let code =
                fs::read(dir.join(if package { "pkg/index.js" } else { "out.mjs" })).unwrap();
            if let Some(previous) = automatic.replace(code.clone()) {
                assert!(
                    previous == code,
                    "{emitter:?} emitted different modules for auto and core"
                );
            }
        }
        let row: Value = serde_json::from_slice(&fs::read(trace).unwrap_or_default())
            .unwrap_or_else(|_| panic!("missing trace for {emitter:?}: {out:?}"));
        assert_eq!(row["requestedPipeline"], pipeline, "{row}");
        // The host publishes the package, including the Stage 2 module.
        let direct = matches!(emitter, Stage2 | Embedded);
        assert_eq!(
            row["frontend"],
            if direct { "stage2" } else { "stage0" },
            "{row}"
        );
        let events = row["events"].as_array().unwrap();
        assert!(out.status.success(), "{emitter:?}: {out:?}");
        assert_eq!(row["actualRoute"], "core", "{row}");
        assert_eq!(events.len(), 1, "{row}");
        assert_eq!(events[0]["event"], "output", "{row}");
        assert_eq!(
            events[0]["by"],
            if direct && !package { "stage2" } else { "host" },
            "{row}"
        );
    }
}

// Compare exit, output and diagnostic (including the authored byte span)
// on all available paths.
fn parity(name: &str, stdout: &str, trap: Option<(&str, &str)>) {
    parity_on(name, stdout, trap, &[Rust, Stage2, Embedded]);
}

fn parity_on(name: &str, stdout: &str, trap: Option<(&str, &str)>, emitters: &[Emitter]) {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let source = fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("tests/fixtures/js_core/{name}.shiki")),
    )
    .unwrap()
    .replace("\r\n", "\n");
    fs::write(dir.join("main.shiki"), &source).unwrap();
    let args: &[&str] = if name == "async" {
        &["--", "a", "b c"]
    } else {
        &[]
    };
    let reference = shiki(dir, Rust)
        .args([
            "run",
            "main.shiki",
            "--target",
            "interpreter",
            "--format=json",
        ])
        .args(args)
        .output()
        .unwrap();
    assert_eq!(
        reference.status.code(),
        Some(i32::from(trap.is_some())),
        "{name}: {reference:?}"
    );
    assert_eq!(reference.stdout, stdout.as_bytes(), "{name}");
    if let Some((code, site)) = trap {
        let diag: Value = serde_json::from_slice(&reference.stderr).unwrap();
        let start = source.find(site).unwrap();
        assert_eq!(diag["code"], code, "{name}");
        assert_eq!(diag["span"]["startByte"], start);
        assert_eq!(diag["span"]["endByte"], start + site.len());
    } else {
        assert!(reference.stderr.is_empty(), "{reference:?}");
    }
    for &emitter in emitters {
        if !available(emitter) {
            continue;
        }
        let output = dir.join("out.mjs");
        let _ = fs::remove_file(&output);
        build(dir, emitter, false);
        let js = fs::read_to_string(output).unwrap();
        assert!(js.contains("import.meta.main"));
        let actual = node(dir, &[&["out.mjs"][..], args].concat());
        let context = format!("{name} {emitter:?}: {actual:?}");
        assert_eq!(actual.status.code(), reference.status.code(), "{context}");
        assert_eq!(actual.stdout, reference.stdout, "{context}");
        assert_eq!(actual.stderr, reference.stderr, "{context}");
        match name {
            "exports" | "unused" => {
                assert!(!js.contains("99137n"));
                for unused in [
                    "function differentiate(",
                    "function dataCodec(",
                    "function digestOp(",
                    "function exactOp(",
                    "function runHost(",
                    "function randomOp(",
                    "function calendarOp(",
                    "function regexOp(",
                    "function dbTask(",
                    "function cryptoOp(",
                    "function serdeParseJson(",
                    "function localInference(",
                    "function linearOp(",
                    "function compressOp(",
                ] {
                    assert!(!js.contains(unused), "{emitter:?} retained {unused}");
                }
                if name == "exports" {
                    check_import(dir, "./out.mjs", EXPORTS, "");
                }
            }
            "primitives" => {
                for used in [
                    "function serdeParseJson(",
                    "function localInference(",
                    "function linearOp(",
                ] {
                    assert!(js.contains(used), "{emitter:?} omitted {used}");
                }
                assert!(!js.contains("function dataCodec("));
            }
            "adapters" => {
                for used in [
                    "function digestOp(",
                    "function exactOp(",
                    "function randomOp(",
                    "function regexOp(",
                    "function calendarOp(",
                    "function cryptoOp(",
                    "function compressOp(",
                ] {
                    assert!(js.contains(used), "{emitter:?} omitted {used}");
                }
                assert!(!js.contains("TZ_DATA_BLOB ="));
                assert!(!js.contains("function differentiate("));
                assert!(!js.contains("function dbTask("));
            }
            "boundary" => check_import(dir, "./out.mjs", CONSTRUCTOR, ""),
            "cursors" => check_import(
                dir,
                "./out.mjs",
                r#"
const sequence = m.numbers();
for (let i=0; i<2; i++) {
  const it = sequence[Symbol.iterator]();
  assert.equal(it.next().value, 1n);
  assert.equal(it.next().value, 2n);
  assert.equal(it.return().done, true);
}
"#,
                "",
            ),
            "async" => check_import(dir, "./out.mjs", PROMISE, stdout),
            _ => {}
        }
    }
}

fn check_import(dir: &Path, path: &str, checks: &str, stdout: &str) {
    let script =
        format!("import assert from 'node:assert/strict'; import * as m from '{path}';\n{checks}");
    let out = node(dir, &["--input-type=module", "-e", &script]);
    assert!(out.status.success() && out.stderr.is_empty(), "{out:?}");
    assert_eq!(out.stdout, stdout.as_bytes(), "import must not invoke main");
}

const EXPORTS: &str = r#"
assert.deepEqual(Object.keys(m), ["adjust", "main"]);
assert.equal(m.adjust(21), 42n);
assert.throws(() => m.adjust(1n << 63n), RangeError);
"#;
const CONSTRUCTOR: &str = r#"
assert.equal(m.scale({value: 12}, 2, -1), 23n);
assert.throws(() => m.scale({value: 0}, 1, 0), /constructor rejected/);
assert.throws(() => m.scale({value: 1}, 256, 0), RangeError);
assert.throws(() => m.scale({value: 1}, 1, -32769), RangeError);
"#;
const PROMISE: &str = r#"
const result = m.main({args: ["a", "b c"]});
assert(result instanceof Promise);
assert.deepEqual(await result, {tag: "Ok", value: undefined});
"#;

#[test]
fn typed_json_does_not_rescan_the_output_prefix() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    // A Codec-bound method requires Stage 2 specialization on Core JS.
    fs::write(
        dir.join("main.shiki"),
        r#"struct Writer {}
impl Writer {
  fn encode[T: Codec](self: Self, value: T) -> String { Json.encode_declared(value).unwrap() }
}
struct Position { y: Int, x: Int }
struct Coordinate { name: String, @serde(flatten) pos: Position }
fn main() effects { Console } {
  let row = Coordinate { name: "雪", pos: Position { y: 34, x: 12 } }
  let mut rows: Array[Coordinate] = []
  for _ in 0..<1000 { rows = rows.push(row) }
  let text = Writer {}.encode(rows)
  println(text)
  println(text.byte_len())
  println(Json.encode(rows).unwrap())
}"#,
    )
    .unwrap();
    for emitter in [Stage2, Embedded].into_iter().filter(|&e| available(e)) {
        build(dir, emitter, false);
        // Count UTF-16 units presented to the UTF-8 length helper. The final
        // byte_len call also checks that the counter is live.
        let path = dir.join("out.mjs");
        let js = fs::read_to_string(&path).unwrap().replace(
            "function textSize(s) {",
            "export let scanned = 0; function textSize(s) { scanned += s.length;",
        );
        fs::write(path, js).unwrap();
        let array = |row: &str| format!("[{}]", vec![row; 1000].join(","));
        let declared = array(r#"{"name":"雪","y":34,"x":12}"#);
        let sorted = array(r#"{"name":"雪","x":12,"y":34}"#);
        check_import(
            dir,
            "./out.mjs",
            &format!(
                "m.main(); const units = {}; assert.ok(m.scanned >= units && m.scanned < 10 * units, m.scanned);",
                declared.encode_utf16().count()
            ),
            &format!("{declared}\n{}\n{sorted}\n", declared.len()),
        );
    }
}

#[test]
fn values_places_and_closures() {
    parity(
        "places",
        "([1, 2], Row { xs: [1, 8] }, Some([\"a\", \"b\"]))\n",
        None,
    );
}

#[test]
fn traps_and_cleanup() {
    parity(
        "checked",
        "before\ncleanup\n",
        Some(("SHK-R001", "Int.MAX + 1")),
    );
    parity("contract", "3\ncleanup\n", Some(("SHK-R004", "n > 0")));
    parity("depth", "", Some(("SHK-R005", "count")));
}

#[test]
fn never_in_a_value_branch() {
    parity("never", "2\n", None);
}

#[test]
fn nested_half_display_preserves_scalar_precision() {
    parity(
        "nested_half",
        concat!(
            "[0.1]\nSome(0.1)\n(0.1, 0.2, 0.0999755859375, [Some(0.2)])\n",
            "Measurements { b: 0.2, both: (0.1, 0.2), h: 0.1 }\nSample(0.2)\n",
            "     0.1|[0.1]\n0.2|Some([0.1])|(0.2, 0.1)|",
            "Measurements { b: 0.2, both: (0.1, 0.2), h: 0.1 }|0.09997559\n",
        ),
        None,
    );
}

fn shadow_targets() -> Vec<&'static str> {
    let mut targets = vec!["interpreter", "native", "js", "wasm-gc"];
    if Command::new("wasmtime").arg("--version").output().is_ok() {
        targets.push("wasm");
    }
    targets
}

#[test]
fn local_standard_module_cannot_import_private_octets() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::create_dir(dir.join("std")).unwrap();
    fs::write(
        dir.join("std/evil.shiki"),
        "module std.evil\nimport std.octets\npub fn bad() -> String { octets.packet_text(Bytes.from_array([255]).unwrap()) }\n",
    ).unwrap();
    fs::write(
        dir.join("main.shiki"),
        "import std.evil\nfn main() effects { Console } { println(evil.bad()) }\n",
    )
    .unwrap();
    for emitter in [Rust, Stage2, Embedded]
        .into_iter()
        .filter(|e| available(*e))
    {
        let out = shiki(dir, emitter)
            .args(["check", "main.shiki", "--format=json"])
            .output()
            .unwrap();
        assert!(!out.status.success(), "{emitter:?}: {out:?}");
        let diagnostic: Value = serde_json::from_slice(&out.stderr).unwrap();
        assert_eq!(diagnostic["code"], "SHK-I002", "{emitter:?}: {out:?}");
        assert!(
            diagnostic["message"]
                .as_str()
                .unwrap()
                .contains("std.octets")
        );
    }
}

#[test]
fn dependency_uses_bundled_text_despite_root_shadow() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::create_dir_all(dir.join("src/std")).unwrap();
    fs::create_dir_all(dir.join("dep/src")).unwrap();
    fs::write(dir.join("shiki.toml"), "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2026\"\n[dependencies]\ndep = { path = \"dep\" }\n").unwrap();
    fs::write(
        dir.join("dep/shiki.toml"),
        "[package]\nname = \"dep\"\nversion = \"0.1.0\"\nedition = \"2026\"\n",
    )
    .unwrap();
    fs::write(
        dir.join("dep/src/lib.shiki"),
        "import std.text\npub fn read() -> String { text.to_snake_case(\"AbC\") }\n",
    )
    .unwrap();
    fs::write(
        dir.join("src/std/text.shiki"),
        "module std.text\npub fn local() -> Int { 7 }\n",
    )
    .unwrap();
    for (import, value) in [("", "7"), ("import std.text\n", "text.local()")] {
        fs::write(dir.join("src/main.shiki"), format!("{import}import dep\nfn main() effects {{ Console }} {{ println((dep.read(), {value})) }}\n")).unwrap();
        for emitter in [Stage2, Embedded].into_iter().filter(|e| available(*e)) {
            for target in ["interpreter", "js", "native"] {
                let out = shiki(dir, emitter)
                    .args(["run", "--target", target])
                    .output()
                    .unwrap();
                assert!(
                    out.status.success(),
                    "{emitter:?} {target} {value}: {out:?}"
                );
                assert_eq!(
                    out.stdout, b"(\"ab_c\", 7)\n",
                    "{emitter:?} {target} {value}"
                );
            }
        }
    }
}

#[test]
fn local_ident_recursion_obeys_js_call_depth_limit() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::create_dir(dir.join("std")).unwrap();
    fs::write(dir.join("std/ident.shiki"), "module std.ident\npub fn deep(n: Int) -> Int { if n == 0 { 0 } else { 1 + deep(n - 1) } }\n").unwrap();
    fs::write(
        dir.join("main.shiki"),
        "import std.ident\nfn main() effects { Console } { println(ident.deep(1000000)) }\n",
    )
    .unwrap();
    for emitter in [Stage2, Embedded].into_iter().filter(|e| available(*e)) {
        let out = shiki(dir, emitter)
            .args(["run", "main.shiki", "--target", "js", "--format=json"])
            .output()
            .unwrap();
        assert!(!out.status.success(), "{emitter:?}: {out:?}");
        let diagnostic: Value = serde_json::from_slice(&out.stderr).unwrap();
        assert_eq!(diagnostic["code"], "SHK-R005", "{emitter:?}: {out:?}");
    }
}

#[test]
fn standard_module_directory_does_not_override_library() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::create_dir_all(dir.join("std/path")).unwrap();
    fs::write(
        dir.join("std/path/mod.shiki"),
        "module std.path\npub fn join(a: String, b: String) -> String { \"local\" }\n",
    )
    .unwrap();
    fs::write(
        dir.join("main.shiki"),
        "import std.path\nfn main() effects { Console } { println(path.join(\"a\", \"b\")) }\n",
    )
    .unwrap();
    for emitter in [Rust, Stage2, Embedded]
        .into_iter()
        .filter(|e| available(*e))
    {
        let out = shiki(dir, emitter)
            .args(["run", "main.shiki", "--target", "interpreter"])
            .output()
            .unwrap();
        assert!(out.status.success(), "{emitter:?}: {out:?}");
        assert_eq!(out.stdout, b"a/b\n", "{emitter:?}");
    }
}

#[test]
fn local_standard_modules_shadow_bundled_sources() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::create_dir(dir.join("std")).unwrap();
    fs::write(
        dir.join("std/exact.shiki"),
        "module std.exact\npub fn make() -> Int { 22 }\n",
    )
    .unwrap();
    fs::write(
        dir.join("std/path.shiki"),
        "module std.path\nimport std.exact\npub fn local() -> Int { 20 + exact.make() }\n",
    )
    .unwrap();
    fs::write(
        dir.join("main.shiki"),
        "import std.path\nimport std.exact\n\
         fn main() effects { Console } { println((path.local(), exact.make())) }\n",
    )
    .unwrap();
    for emitter in [Stage2, Embedded].into_iter().filter(|e| available(*e)) {
        for target in shadow_targets() {
            let out = shiki(dir, emitter)
                .args(["run", "main.shiki", "--target", target])
                .output()
                .unwrap();
            assert!(out.status.success(), "{emitter:?} {target}: {out:?}");
            assert_eq!(out.stdout, b"(42, 22)\n", "{emitter:?} {target}");
        }
    }
}

#[test]
fn signed_zero_tuple_relations_follow_ieee_order() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(
        dir.join("main.shiki"),
        r#"fn once(n: Int) -> (F64, Int) effects { Console } {
  println(n)
  (-0.0, n)
}
fn main() effects { Console } {
  let a = (-0.0, 1)
  let b = (0.0, 1)
  println((a < b, a <= b, a > b, a >= b, a == b))
  println(((-0.0, 2) < b, (-0.0, 2) > b, (1, a) < (1, b)))
  let nan = 0.0 / 0.0
  println(((nan, 1) < b, (nan, 1) >= b, (1, nan) < (2, nan)))
  println(once(3) >= once(4))
}
"#,
    )
    .unwrap();
    let reference = shiki(dir, Rust)
        .args([
            "run",
            "main.shiki",
            "--target",
            "interpreter",
            "--pipeline",
            "legacy",
        ])
        .output()
        .unwrap();
    assert!(reference.status.success(), "{reference:?}");
    assert_eq!(
        reference.stdout,
        b"(false, true, false, true, true)\n(false, true, false)\n(false, false, true)\n3\n4\nfalse\n"
    );
    for emitter in [Rust, Stage2, Embedded]
        .into_iter()
        .filter(|e| available(*e))
    {
        for target in ["interpreter", "js", "native", "wasm-gc", "wasm", "wasip2"] {
            if emitter == Rust && !matches!(target, "interpreter" | "js") {
                continue;
            }
            if matches!(target, "wasm" | "wasip2")
                && Command::new("wasmtime").arg("--version").output().is_err()
            {
                continue;
            }
            let out = shiki(dir, emitter)
                .args([
                    "run",
                    "main.shiki",
                    "--target",
                    target,
                    "--pipeline",
                    "core",
                ])
                .output()
                .unwrap();
            assert_eq!(out, reference, "{emitter:?} {target}");
        }
    }
}

#[test]
fn tuple_nan_relations_are_partial_and_collection_order_is_total() {
    parity(
        "tuple_nan",
        "(false, false, false, false)\n(false, true)\n\
         BinaryHeap[(1.5, 1), (NaN, 2)]\nBinaryHeap[(NaN, 2), (1.5, 1)]\n\
         BinaryHeap[(0, (1.5, 1)), (0, (NaN, 2))]\nBinaryHeap[(0, (NaN, 2)), (0, (1.5, 1))]\n\
         Some((NaN, 1))\nSome(NaN)\n",
        None,
    );
}

#[test]
fn tuple_nan_heap_iteration_sort_and_sortedness() {
    // The Rust frontend lacks heap.iter(), sorted_desc() and is_sorted() on JS.
    parity_on(
        "tuple_nan_collections",
        "[(1.5, 1), (NaN, 2)]\n[(NaN, 2), (1.5, 1)]\n\
         [(0, (1.5, 1)), (0, (NaN, 2))]\n[(0, (NaN, 2)), (0, (1.5, 1))]\n\
         [(NaN, 1), (1.5, 2), (0.5, 3)]\nfalse\n\
         BinaryHeap[(-0, 2), (0, 1)]\nBinaryHeap[(0, 1), (-0, 2)]\n",
        None,
        &[Stage2, Embedded],
    );
}

#[test]
fn heap_display_padding_and_nested_complex_quantity() {
    parity(
        "display",
        "BinaryHeap[1, 3]\n  <n>\nSome(Complex(3, -4) Ohm)\n",
        None,
    );
}

#[test]
fn lazy_callback_depth_names_the_consumer() {
    parity("lazy_depth", "", Some(("SHK-R005", "it.sum()")));
}

#[test]
fn deadlines_reach_sync_handler_and_closure_loops() {
    parity(
        "timed_callbacks",
        "Err(\"timeout\")\nErr(\"timeout\")\n",
        None,
    );
}

#[test]
fn channel_limits_count_logical_entries() {
    parity(
        "channel_limits",
        r#"("Map", 3855, true, false)
("Set", 7281, true, false)
("Quantity", 7281, true, false)
"#,
        None,
    );
}

#[test]
fn synchronous_gaps_1195() {
    parity("traits", "7m\n", None);
    parity("generated", "12\n", None);
    parity("boundary", "23\n", None);
    parity("codec", "{\"Message\":[{\"n\":2}]}\n", None);
}

#[test]
fn enum_collections_and_variant_shapes() {
    parity(
        "collections",
        r#"(true, EnumMap{Z: EnumSet{Z, M}, A: EnumSet{Z, M}, M: EnumSet{Z, M}}, true, [Z, M])
{"Selected":[{"item":{"keys":["Z","M"]}}]}
{"Pair":[2,{"keys":["Z","M"]}]}
"#,
        None,
    );
}

#[test]
fn strict_lenient_and_document_errors() {
    parity(
        "diagnostics",
        r#"(Err("JSON byte 16: unknown field \"extra\""), Ok(Row { n: 3 }))
(Err("JSON byte 1: expected '\"'"), Err("n: expected signed 64-bit integer"), Err("n: expected decimal digits"), Err("CSV record 2, n: expected signed 64-bit integer"))
"#,
        None,
    );
}

#[test]
fn reachable_standard_adapters() {
    parity(
        "primitives",
        r#"Some(7)
Err("unexpected end of JSON input")
Ok(([4278288767, 1], 1))
Ok([2])
"#,
        None,
    );
    parity("unused", "digestOp and differentiate\n", None);
    parity(
        "adapters",
        r#"Ok("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad")
Ok([97, 98, 99])
32
3
Ok(true)
true
Ok(15241578753238836750495351562536198787501905199875019052100)
(Ok(3/2), Ok(-1.20))
"#,
        None,
    );
}

#[test]
fn synchronous_columns_and_tracked_callbacks() {
    parity("columns", "([3, 5], [false, true])\n", None);
    parity(
        "autodiff",
        "Ok([12, 10])\nOk((21, [12, 10]))\nOk([2, 2])\nOk(12)\n",
        None,
    );
}

#[test]
fn per_invocation_services_and_command_policy() {
    for emitter in [Rust, Stage2, Embedded] {
        if !available(emitter) {
            continue;
        }
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        fs::write(
            dir.join("main.shiki"),
            include_str!("fixtures/js_core/services.shiki"),
        )
        .unwrap();
        fs::write(dir.join("item"), "old").unwrap();
        build(dir, emitter, false);
        check_import(
            dir,
            "./out.mjs",
            r#"
const denied = name => ({tag: "Err", error: "permission denied: " + name});
const files = {root: process.cwd(), allow: ["read"]};
process.env.SHIKI_JS_ACCESS = "ok";
const grants = {environment:["SHIKI_JS_ACCESS"], clock:true, random:true};
assert.deepEqual(await m.read("item"), denied("Fs.read_text"));
assert.deepEqual(await m.get("SHIKI_JS_ACCESS"), denied("Env.get"));
assert.deepEqual(await m.draw(), denied("Random.bytes"));
assert.deepEqual(await m.now({clock:false}), denied("Clock.now_millis"));
assert.deepEqual(await m.execute(), denied("Db.execute"));
assert.equal((await m.get("SHIKI_JS_ACCESS",grants)).value.value,"ok");
assert.deepEqual(await m.get("PATH",grants),denied("Env.get"));
assert.equal((await m.draw(grants)).value.length, 2);
assert((await m.now(grants)).value > 0n);
if(process.platform === "linux") {
  assert.equal((await m.read("item",{files})).value,"old");
  assert.equal((await m.read("../item",{files})).tag,"Err");
  assert.equal((await m.edit("item",{files})).tag,"Err");
  assert.equal((await m.read("item",{files})).value,"old");
  const create = {files:{root:process.cwd(),allow:["create"]}};
  assert.equal((await m.edit("created",create)).tag,"Ok");
  assert.equal((await m.read("created",{files})).value,"new");
  assert.equal((await m.edit("item",create)).tag,"Err");
} else {
  await assert.rejects(m.read("item",{files}),/FileSystem requires Node.js on Linux/);
}
assert.deepEqual(await m.draw(),denied("Random.bytes"));
assert.deepEqual(await m.read("item"),denied("Fs.read_text"));
"#,
            "",
        );
        if cfg!(target_os = "linux") {
            fs::write(dir.join("policy.json"),r#"{"files":{"root":".","allow":["read"]},"environment":["SHIKI_JS_ACCESS"],"clock":false,"random":true}"#).unwrap();
            let result = Command::new("node")
                .current_dir(dir)
                .env("SHIKI_JS_ACCESS", "ok")
                .args(["out.mjs", "--policy", "policy.json"])
                .output()
                .unwrap();
            assert!(
                result.status.success() && result.stderr.is_empty(),
                "{result:?}"
            );
            assert_eq!(result.stdout,b"Ok(\"old\")\nOk(Some(\"ok\"))\ntrue\nfalse\nErr(\"permission denied: Db.execute\")\nErr(\"permission denied: Db.query\")\n");
            if matches!(emitter, Stage2 | Embedded) {
                let trace = dir.join("run.jsonl");
                let command = shiki(dir, emitter)
                    .env("SHIKI_JS_ACCESS", "ok")
                    .env("SHIKI_PIPELINE_TRACE", &trace)
                    .args([
                        "run",
                        "main.shiki",
                        "--target",
                        "js",
                        "--policy",
                        "policy.json",
                        "--no-cache",
                        "--pipeline",
                        "core",
                    ])
                    .output()
                    .unwrap();
                assert!(command.status.success(), "{command:?}");
                assert_eq!(command.stdout, result.stdout);
                assert_eq!(command.stderr, result.stderr);
                let row: Value = serde_json::from_slice(&fs::read(trace).unwrap()).unwrap();
                assert_eq!(row["actualRoute"], "core", "{row}");
                assert_eq!(row["frontend"], "stage2", "{row}");
                assert!(
                    !row["events"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|e| e["event"] == "handoff"),
                    "{row}"
                );
            }
        }
    }
}

#[test]
fn async_cli_arguments() {
    parity("async", "[\"a\", \"b c\"]\n", None);
}

#[test]
fn scoped_tasks_and_channel_close() {
    parity(
        "suspension",
        "Ok(None)\nreader closed\n[21, 7]\n42\nOk(\"virtual\")\n(Ok(()), Ok(()))\n(Ok(Some(17)), Ok(Some(\"hi\")))\n",
        None,
    );
    parity(
        "handler_fault",
        "leaving read\nleaving main\n",
        Some(("SHK-R002", "1 / n")),
    );
}

#[test]
fn lazy_generator_traversal_and_drop() {
    parity("cursors", "[2, 4]\n2\nSome(2)\n", None);
    parity("drop_cursor", "1\n", Some(("SHK-R002", "1 / 0")));
}

#[test]
fn select_turns_and_cancelled_cleanup() {
    for (source, expected) in [
        (
            include_str!("fixtures/native_async/select_order.shiki"),
            "[0, 0, 0, 0, 0, 40]\nbranch 0\n(0, 0)\n(0, 0)\n",
        ),
        (
            include_str!("fixtures/native_async/select_cleanup.shiki"),
            "loser defer\n(0, 1)\nmain done\n",
        ),
        (
            r#"async fn slow() -> Int effects { Async, Clock, Console } {
  defer { println("cleanup") }
  errdefer { println("cancelled") }
  await Task.sleep(5000)
  1
}
async fn main() effects { Async, Clock, Console } {
  println(await Task.timeout(100, slow()))
}"#,
            "cancelled\ncleanup\nErr(\"timeout\")\n",
        ),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        fs::write(dir.join("main.shiki"), source).unwrap();
        for emitter in [Rust, Stage2, Embedded] {
            if !available(emitter) {
                continue;
            }
            build(dir, emitter, false);
            let out = node(dir, &["out.mjs"]);
            assert!(
                out.status.success() && out.stderr.is_empty(),
                "{emitter:?}: {out:?}"
            );
            assert_eq!(out.stdout, expected.as_bytes());
        }
    }
}

#[test]
fn postfix_await_on_an_indirect_call() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(
        dir.join("main.shiki"),
        r#"
async fn apply(f: async fn(Int) -> Int effects { Async }) -> Int effects { Async } {
  f(20).await + 2
}
async fn main() effects { Async, Console } {
  println(apply(async fn(n: Int) -> Int effects { Async } { 2 * n }).await)
}
"#,
    )
    .unwrap();
    for emitter in [Stage2, Embedded] {
        if available(emitter) {
            build(dir, emitter, false);
            let out = node(dir, &["out.mjs"]);
            assert!(out.status.success() && out.stderr.is_empty(), "{out:?}");
            assert_eq!(out.stdout, b"42\n");
        }
    }
}

#[test]
fn roots_and_typescript_package() {
    parity("exports", "42\n", None);
    let mut baseline = None;
    for emitter in [Rust, Stage2, Embedded] {
        if !available(emitter) {
            continue;
        }
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        fs::write(
            dir.join("main.shiki"),
            include_str!("fixtures/js_core/exports.shiki"),
        )
        .unwrap();
        build(dir, emitter, true);
        let manifest: Value =
            serde_json::from_slice(&fs::read(dir.join("pkg/package.json")).unwrap()).unwrap();
        assert_eq!(manifest["type"], "module");
        assert_eq!(
            manifest["exports"],
            json!({".":{"import":"./index.js","types":"./index.d.ts"}})
        );
        let types = fs::read_to_string(dir.join("pkg/index.d.ts")).unwrap();
        assert!(types.contains("/**\n * Double a reading.\n */\ndeclare function $api0(value: bigint | number): bigint;"));
        assert!(types.contains("export { $api0 as \"adjust\" };"));
        assert!(types.contains("export { $api1 as \"main\" };"));
        assert_eq!(baseline.get_or_insert_with(|| types.clone()), &types);
        check_import(dir, "./pkg/index.js", EXPORTS, "");
    }
}

#[test]
#[cfg(target_os = "linux")]
fn indirect_host_calls_observe_results_and_order() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(
        dir.join("main.shiki"),
        include_str!("fixtures/js_core/indirect.shiki"),
    )
    .unwrap();
    for (allow, tail) in [
        (
            r#"["read","modify","create"]"#,
            "false\nwrote\nOk(\"new\")\n",
        ),
        (
            r#"["read"]"#,
            "true\npermission denied: Fs.replace_text\nOk(\"old\")\n",
        ),
    ] {
        fs::write(
            dir.join("policy.json"),
            format!(r#"{{"files":{{"root":".","allow":{allow}}}}}"#),
        )
        .unwrap();
        let run = |emitter, target: &str, extra: &[&str]| {
            fs::write(dir.join("item"), "old").unwrap();
            let mut cmd = shiki(dir, emitter);
            if matches!(emitter, Stage2 | Embedded) {
                cmd.env("SHIKI_PIPELINE_TRACE", dir.join("trace.jsonl"));
            }
            cmd.args([
                "run",
                "main.shiki",
                "--target",
                target,
                "--policy",
                "policy.json",
                "--no-cache",
            ])
            .args(extra)
            .output()
            .unwrap()
        };
        let reference = run(Rust, "interpreter", &[]);
        assert!(
            reference.status.success() && reference.stderr.is_empty(),
            "{reference:?}"
        );
        assert_eq!(
            reference.stdout,
            ("Ok(\"old\")\n".repeat(3) + tail).as_bytes()
        );
        assert_eq!(run(Rust, "js", &["--pipeline", "auto"]), reference);
        assert_eq!(run(Rust, "js", &["--pipeline", "core"]), reference);
        for emitter in [Stage2, Embedded].into_iter().filter(|&e| available(e)) {
            assert_eq!(run(emitter, "js", &["--pipeline", "core"]), reference);
            let trace = dir.join("trace.jsonl");
            let row: Value = serde_json::from_slice(&fs::read(&trace).unwrap()).unwrap();
            assert_eq!(row["actualRoute"], "core", "{row}");
            assert_eq!(row["frontend"], "stage2", "{row}");
            assert!(
                !row["events"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|e| e["event"] == "handoff"),
                "{row}"
            );
            fs::remove_file(trace).unwrap();
        }
    }
}

#[test]
fn fixed_width_compound_overflow_in_commands_and_bindings() {
    for (function, call, js) in [
        (
            "pub fn add(a: U8, b: U8) -> U8 { let mut v = a\n v += b\n v }",
            "add(200u8, 100u8)",
            "m.add(200, 100)",
        ),
        (
            "pub fn double(a: I32) -> I32 { let mut v = a\n v *= 2i32\n v }",
            "double(2147483647i32)",
            "m.double(2147483647)",
        ),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let source = format!("{function}\nfn main() effects {{ Console }} {{ println({call}) }}\n");
        fs::write(dir.join("main.shiki"), source).unwrap();
        let run = |emitter, target: &str| {
            shiki(dir, emitter)
                .args(["run", "main.shiki", "--target", target, "--format=json"])
                .output()
                .unwrap()
        };
        let reference = run(Rust, "interpreter");
        let diag: Value = serde_json::from_slice(&reference.stderr).unwrap();
        assert_eq!(diag["code"], "SHK-R001");
        assert_eq!(run(Rust, "js"), reference);
        for emitter in [Stage2, Embedded].into_iter().filter(|&e| available(e)) {
            assert_eq!(run(emitter, "js"), reference);
        }
        build(dir, Rust, false);
        let pkg = shiki(dir, Rust)
            .args([
                "build",
                "main.shiki",
                "--target",
                "js",
                "--bindings",
                "typescript",
                "-o",
                "pkg",
            ])
            .output()
            .unwrap();
        assert!(pkg.status.success(), "{pkg:?}");
        check_import(
            dir,
            "./pkg/index.js",
            &format!("assert.throws(() => {js}, {{code:'SHK-R001'}});"),
            "",
        );
    }
}

#[test]
fn adapter_callback_traps_keep_the_fault_and_call_site() {
    for (setup, call, code) in [
        (
            "fn loss(p: Array[F64]) -> F64 { p[3] }",
            "[1.0].grad(loss)",
            "SHK-R007",
        ),
        (
            "fn loss(p: Array[F64]) -> F64 { p[1 / (p.len() - 1)] }",
            "[1.0].value_and_grad(loss)",
            "SHK-R002",
        ),
        (
            "fn loss(p: Array[F64]) -> F64 { p[3] }",
            "[1.0].hvp(loss, [1.0])",
            "SHK-R007",
        ),
        (
            "fn loss(x: F64) -> F64 { panic(\"stop\") }",
            "1.0.second_derivative(loss)",
            "SHK-R012",
        ),
    ] {
        callback_trap(setup, "", call, code, &[Rust, Stage2, Embedded]);
    }
    // Stage 2 lowers these through the prelude. Rust invokes JS adapters.
    callback_trap(
        "",
        "",
        "Some(1).map(fn(i: Int) { [1][i] })",
        "SHK-R007",
        &[Rust],
    );
    callback_trap(
        "",
        "let r: Result[Int, String] = Ok(0)",
        "r.map(fn(i: Int) { 1 / i })",
        "SHK-R002",
        &[Rust],
    );
    callback_trap(
        "enum K { A, B }",
        "",
        "EnumMap.from_fn(fn(k: K) -> Int { panic(\"stop\") })",
        "SHK-R012",
        &[Rust],
    );
}

fn callback_trap(setup: &str, local: &str, call: &str, code: &str, emitters: &[Emitter]) {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let source =
        format!("{setup}\nfn main() effects {{ Console }} {{\n  {local}\n  println({call})\n}}\n");
    let start = source.find(call).unwrap();
    let end = start + call.len();
    fs::write(dir.join("main.shiki"), source).unwrap();
    let reference = shiki(dir, Rust)
        .args([
            "run",
            "main.shiki",
            "--target",
            "interpreter",
            "--format=json",
        ])
        .output()
        .unwrap();
    let diag: Value = serde_json::from_slice(&reference.stderr).unwrap();
    assert_eq!(diag["code"], code, "{call}: {diag}");
    for &emitter in emitters {
        if !available(emitter) {
            continue;
        }
        build(dir, emitter, false);
        assert_eq!(node(dir, &["out.mjs"]), reference, "{emitter:?}: {call}");
        // The CLI diagnostic only exposes the innermost frame. Ensure the
        // adapter's caller also has the authored span, even on the first call.
        check_import(
            dir,
            "./out.mjs",
            &format!(
                r#"
assert.throws(m.main, e => {{
  assert.equal(e.code, "{code}");
  assert.deepEqual(e.frames.at(-1), ["main", [0, {start}, {end}]]);
  return true;
}});"#
            ),
            "",
        );
    }
}

#[path = "selfhost/js_map.rs"]
mod js_map;
use js_map::vlq;

#[test]
fn never_payloads_compare_and_print() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(
        dir.join("main.shiki"),
        include_str!("fixtures/wasm-never-values.shiki"),
    )
    .unwrap();
    for emitter in [Rust, Stage2, Embedded]
        .into_iter()
        .filter(|e| available(*e))
    {
        build(dir, emitter, false);
        let run = node(dir, &["out.mjs"]);
        assert!(
            run.status.success() && run.stderr.is_empty(),
            "{emitter:?} {run:?}"
        );
        assert_eq!(run.stdout, b"5\n5\ntrue\ntrue\nfalse\nOk(5)\n5\n9\n8\n");
    }
}

#[test]
fn copied_generic_body_keeps_authored_map_and_trap() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let src = r#"trait Inc[T] {
  fn inc(self: Self, x: Int) -> Int { let _ = "🍵"; x + 1 }
}
struct A {}
impl Inc[Int] for A {}
impl Inc[String] for A {}
fn main() effects { Console } { println(Inc[Int].inc(A {}, Int.MAX)) }
"#;
    let input = if cfg!(windows) {
        "式 #%🦀.shiki"
    } else {
        "式 #%\"🦀.shiki"
    };
    let output = "out #%🦀.mjs";
    fs::write(dir.join(input), src).unwrap();
    let start = src.find("x + 1").unwrap();
    let col = src[..start]
        .rsplit('\n')
        .next()
        .unwrap()
        .encode_utf16()
        .count();
    for emitter in [Stage2, Embedded].into_iter().filter(|e| available(*e)) {
        for pipeline in ["auto", "core"] {
            let built = shiki(dir, emitter)
                .args([
                    "build",
                    input,
                    "--target",
                    "js",
                    "--pipeline",
                    pipeline,
                    "-o",
                    output,
                ])
                .output()
                .unwrap();
            assert!(built.status.success(), "{emitter:?} {built:?}");
            let js = fs::read_to_string(dir.join(output)).unwrap();
            assert!(js.contains("sourceMappingURL=out%20%23%25%F0%9F%A6%80.mjs.map"));
            let map: Value =
                serde_json::from_slice(&fs::read(dir.join(format!("{output}.map"))).unwrap())
                    .unwrap();
            assert_eq!(map["version"], 3);
            assert_eq!(map["file"], output);
            assert_eq!(map["sources"], json!([format!("shiki/0/{input}")]));
            assert_eq!(map["sourcesContent"], json!([src]));
            let mut mappings = map["mappings"].as_str().unwrap().split(';');
            let (mut file, mut row, mut column) = (0, 0, 0);
            let mut adds = 0;
            let mut runtime = true;
            for generated in js.lines() {
                let encoded = mappings.next().unwrap_or("");
                if generated.starts_with("function $f") {
                    runtime = false;
                }
                if runtime
                    || [
                        "let ctx",
                        "try { ctx=",
                        "} catch",
                        "const $api",
                        "const $sources",
                        "const $shifted",
                        "if (import.meta.main)",
                        "//#",
                    ]
                    .iter()
                    .any(|s| generated.starts_with(s))
                {
                    assert_eq!(encoded, "", "{generated}");
                }
                let add = generated.contains("=coreAdd(");
                if add {
                    assert!(!encoded.is_empty());
                    adds += 1;
                }
                for segment in vlq(encoded) {
                    assert_eq!(segment.len(), 4);
                    assert_eq!(segment[0], 0);
                    file += segment[1];
                    row += segment[2];
                    column += segment[3];
                    assert_eq!(file, 0);
                    let original = src.lines().nth(row as usize).unwrap();
                    assert!(column as usize <= original.encode_utf16().count());
                    if add {
                        assert_eq!((row, column), (1, col as i64));
                    }
                }
            }
            assert!(adds > 0);
            assert!(mappings.all(str::is_empty));
            let run = node(dir, &[output]);
            assert_eq!(run.status.code(), Some(1));
            let diag: Value = serde_json::from_slice(&run.stderr).unwrap();
            assert_eq!(diag["code"], "SHK-R001");
            assert_eq!(
                diag["span"],
                json!({"file":input,"startByte":start,"endByte":start+"x + 1".len()})
            );
        }
    }
}

#[test]
fn unsupported_js_operation_keeps_authored_span_before_execution() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let operation = r#"Tcp.exchange("127.0.0.1:9", "")"#;
    let source = format!(
        r#"async fn main() effects {{ Async, Network, Console }} {{
  println("未実行🍵")
  let _ = await {operation}
}}
"#
    );
    let start = source.find(operation).unwrap();
    fs::write(dir.join("main.shiki"), &source).unwrap();
    for emitter in [Rust, Stage2, Embedded]
        .into_iter()
        .filter(|e| available(*e))
    {
        for pipeline in ["auto", "core"] {
            let trace = dir.join("trace.jsonl");
            let _ = fs::remove_file(&trace);
            let out = shiki(dir, emitter)
                .env("SHIKI_PIPELINE_TRACE", &trace)
                .args([
                    "run",
                    "main.shiki",
                    "--target",
                    "js",
                    "--pipeline",
                    pipeline,
                    "--format=json",
                ])
                .output()
                .unwrap();
            assert_eq!(out.status.code(), Some(1), "{emitter:?} {out:?}");
            assert!(out.stdout.is_empty());
            let diag: Value = serde_json::from_slice(&out.stderr).unwrap();
            assert_eq!(diag["code"], "SHK-B001");
            assert_eq!(
                diag["span"],
                json!({"file":"main.shiki","startByte":start,"endByte":start+operation.len()}),
                "{emitter:?} {diag}"
            );
            let row: Value = serde_json::from_slice(&fs::read(&trace).unwrap()).unwrap();
            assert_eq!(row["actualRoute"], "unsupported");
            assert_eq!(row["requestedPipeline"], pipeline);
            assert!(
                !row["events"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|e| e["event"] == "handoff")
            );
        }
    }
}

#[test]
fn typescript_values_round_trip_through_core() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(
        dir.join("main.shiki"),
        r#"pub fn negate(z: Complex[F64]) -> Complex[F64] { -z }
pub fn identity(z: Complex[Quantity[F64, Meter]]) -> Complex[Quantity[F64, Meter]] { z }
pub fn edit(xs: Map[String, Int]) -> Map[String, Int] { xs.insert("z", xs.get("x").unwrap_or(0) + 1) }
pub fn more(xs: Set[Int]) -> Set[Int] { xs.insert(42) }
pub fn first(x: Option[Int], y: Option[Int]) -> Option[Int] { x ?? y }"#,
    )
    .unwrap();
    for emitter in [Rust, Stage2, Embedded]
        .into_iter()
        .filter(|e| available(*e))
    {
        build(dir, emitter, true);
        check_import(
            dir,
            "./pkg/index.js",
            r#"
assert.deepEqual(m.negate({ re: 3, im: -4 }), { re: -3, im: 4 });
const z = { unit: "Meter", re: 3, im: -4 };
assert.deepEqual(m.identity(z), z);
assert.throws(() => m.identity({ ...z, unit: "Volt" }), TypeError);
const input = new Map([["x", 4n], ["c", 1n]]);
assert.deepEqual([...m.edit(input)], [["c", 1n], ["x", 4n], ["z", 5n]]);
assert.equal(input.has("z"), false);
assert.deepEqual([...m.more(new Set([2n, 1n]))], [1n, 2n, 42n]);
const one = {tag:"Some", value:1n}, two = {tag:"Some", value:2n};
assert.deepEqual(m.first(one, two), one);
assert.deepEqual(m.first({tag:"None"}, two), two);
"#,
            "",
        );
    }
}

#[test]
fn packages_preserve_checked_integer_widths_and_shortest_half_display() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(
        dir.join("main.shiki"),
        r#"pub fn add(x: U8, y: U8) -> Option[U8] { x.checked_add(y) }
pub fn sub(x: U8, y: U8) -> Option[U8] { x.checked_sub(y) }
pub fn mul(x: I32, y: I32) -> Option[I32] { x.checked_mul(y) }
pub fn div(x: I8, y: I8) -> Option[I8] { x.checked_div(y) }
pub fn show() effects { Console } {
  println(0.1.to_f16())
  println(format("{} {}", 0.1.to_f16(), 0.2.to_bf16()))
  println(format("{:.8}", 0.1.to_f16()))
}
fn main() { assert false }
"#,
    )
    .unwrap();
    for emitter in [Rust, Stage2, Embedded]
        .into_iter()
        .filter(|e| available(*e))
    {
        build(dir, emitter, true);
        check_import(
            dir,
            "./pkg/index.js",
            r#"
assert.deepEqual(m.add(5n, 255n), {tag: "None"});
assert.deepEqual(m.sub(5n, 255n), {tag: "None"});
assert.deepEqual(m.mul(2147483647n, 2n), {tag: "None"});
assert.deepEqual(m.div(-128n, -1n), {tag: "None"});
assert.deepEqual(m.add(5n, 250n), {tag: "Some", value: 255n});
assert.deepEqual(m.div(-128n, 1n), {tag: "Some", value: -128n});
m.show();
"#,
            "0.1\n0.1 0.2\n0.09997559\n",
        );
    }
}

#[test]
fn standalone_parse_half_and_signal_processing_match_interpreter() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    for (file, source) in [
        (
            dir.join("parse.shiki"),
            r#"fn main() effects { Console } { println("42".parse[Int]()) }"#,
        ),
        (root.join("tests/fixtures/native_basic/parse.shiki"), ""),
        (
            dir.join("half.shiki"),
            r#"fn main() effects { Console } {
  println(0.1.to_f16())
  println(format("{} {}", 0.1.to_f16(), 0.2.to_bf16()))
  println((0.1f16 + 0.2f16).to_f64())
  println((65504.0f16 + 65504.0f16).to_f64())
}"#,
        ),
        (root.join("../../examples/fft/main.shiki"), ""),
        (
            dir.join("window.shiki"),
            r#"fn main() effects { Console } {
  let k = "hann"
  println([1.0, 2.0].window(k))
}"#,
        ),
        (
            dir.join("shift.shiki"),
            r#"fn main() effects { Console } {
  println([1.0, 2.0].window("hann"))
  println(-8 >> 1)
}"#,
        ),
    ] {
        if !source.is_empty() {
            fs::write(&file, source).unwrap();
        }
        let reference = shiki(dir, Rust)
            .arg("run")
            .arg(&file)
            .args(["--target", "interpreter"])
            .output()
            .unwrap();
        assert!(reference.status.success(), "{file:?}: {reference:?}");
        for emitter in [Rust, Stage2, Embedded] {
            if !available(emitter) {
                continue;
            }
            let result = shiki(dir, emitter)
                .arg("run")
                .arg(&file)
                .args(["--target", "js", "--pipeline", "core"])
                .output()
                .unwrap();
            assert!(result.status.success(), "{file:?} {emitter:?}: {result:?}");
            assert_eq!(result.stdout, reference.stdout, "{file:?} {emitter:?}");
        }
    }
}

#[test]
fn stage2_packages_expose_wide_and_fixed_numeric_functions() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(
        dir.join("main.shiki"),
        r#"pub fn down(n: Int) -> Int decreases n { if n == 0 { 0 } else { down(n - 1) } }
pub fn csv() -> Bool { Tensor[F64, 1, 2].from_csv("1,2").is_ok() }
pub fn shift(x: Int) -> Int { x >> 1 }
pub fn wide(x: U64) -> U64 { x }
pub fn larger(x: I128) -> I128 { x }
pub fn max(x: U8) -> U8 { x.max(1u8) }
pub fn power(x: I32) -> I32 { x.pow(3) }
pub fn clamp(x: U8) -> U8 { x.clamp(1u8, 4u8) }
pub fn wrap(x: U8) -> U8 { x.wrapping_add(1u8) }
pub fn sat(x: U8) -> U8 { x.saturating_add(1u8) }
pub fn ones(x: U8) -> Int { x.count_ones() }
pub fn sign(x: I32) -> I32 { x.signum() }
pub fn half(x: F16) -> F16 { x + 0.1f16 }
"#,
    )
    .unwrap();
    for emitter in [Stage2, Embedded].into_iter().filter(|e| available(*e)) {
        build(dir, emitter, true);
        check_import(
            dir,
            "./pkg/index.js",
            r#"
assert.equal(m.down(4n), 0n);
assert.equal(m.csv(), true);
assert.equal(m.shift(-8n), -4n);
assert.equal(m.wide(2n ** 64n - 1n), 2n ** 64n - 1n);
assert.equal(m.larger(-(2n ** 120n)), -(2n ** 120n));
assert.equal(m.max(0n), 1n);
assert.equal(m.power(3n), 27n);
assert.equal(m.clamp(6n), 4n);
assert.equal(m.wrap(255n), 0n);
assert.equal(m.sat(255n), 255n);
assert.equal(m.ones(15n), 4n);
assert.equal(m.sign(-6n), -1n);
assert.equal(m.half(0.2), 0.2998046875);
"#,
            "",
        );
    }
}

#[test]
fn named_dimensions_keep_checked_widths_with_the_seed_prelude_linked() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    // The named dimension selects seed normalization even with Stage 2.
    // Map independently links the prelude containing the Int helpers.
    fs::write(
        dir.join("main.shiki"),
        r#"const N: Nat = 2
fn seed(v: Vector[F64, N], m: Map[String, Int]) {}
pub fn add() -> Option[U8] { (5u8).checked_add(255u8) }
pub fn sub() -> Option[U8] { (5u8).checked_sub(255u8) }
pub fn mul() -> Option[I32] { (2147483647i32).checked_mul(2i32) }
pub fn div() -> Option[I8] { (-128i8).checked_div(-1i8) }
"#,
    )
    .unwrap();
    for emitter in [Rust, Stage2, Embedded]
        .into_iter()
        .filter(|e| available(*e))
    {
        let trace = dir.join("seed.jsonl");
        let _ = fs::remove_file(&trace);
        let out = shiki(dir, emitter)
            .env("SHIKI_PIPELINE_TRACE", &trace)
            .args([
                "build",
                "main.shiki",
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
        assert!(out.status.success(), "{emitter:?}: {out:?}");
        let row: Value = serde_json::from_slice(&fs::read(trace).unwrap()).unwrap();
        assert_eq!(row["frontend"], "stage0", "{row}");
        assert_eq!(row["actualRoute"], "core", "{row}");
        check_import(
            dir,
            "./pkg/index.js",
            r#"for (const f of [m.add, m.sub, m.mul, m.div]) assert.deepEqual(f(), {tag: "None"});"#,
            "",
        );
    }
}
