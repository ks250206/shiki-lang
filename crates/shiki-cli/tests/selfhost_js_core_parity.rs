//! ADR 0464 §2.1. Keep the interpreter, explicit AST emitter and both Core
//! emitters distinct. A Stage 2 frontend can hand generation back to Rust.
#![cfg(not(target_family = "wasm"))]

use serde_json::{Value, json};
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

#[derive(Clone, Copy, Debug, PartialEq)]
enum Emitter {
    Legacy,
    Rust,
    Stage2,
}
use Emitter::*;

fn stage2() -> Option<PathBuf> {
    env::var_os("SHIKI_TEST_STAGE2")
        .or_else(|| env::var_os("SHIKI_STAGE2_BIN"))
        .map(|p| fs::canonicalize(p).unwrap())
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
    } else {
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

fn build(dir: &Path, emitter: Emitter, package: bool, gap: Option<&str>) {
    let trace = dir.join("trace.jsonl");
    let _ = fs::remove_file(&trace);
    let pipeline = if emitter == Legacy { "legacy" } else { "core" };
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
    let row: Value = serde_json::from_slice(&fs::read(trace).unwrap_or_default())
        .unwrap_or_else(|_| panic!("missing trace for {emitter:?}: {out:?}"));
    assert_eq!(row["requestedPipeline"], pipeline, "{row}");
    // TypeScript bindings always use the host driver, even with an
    // external compiler selected for preflight.
    let direct = emitter == Stage2 && !package;
    assert_eq!(
        row["frontend"],
        if direct { "stage2" } else { "stage0" },
        "{row}"
    );
    let events = row["events"].as_array().unwrap();
    if let Some(feature) = gap {
        assert!(!out.status.success(), "update the parity matrix: {row}");
        let error: Value = serde_json::from_slice(&out.stderr).unwrap();
        assert_eq!(error["code"], "SHK-B001", "{error}");
        assert_eq!(row["actualRoute"], "unsupported", "{row}");
        assert_eq!(row["feature"], feature, "{row}");
        assert_eq!(
            events[0]["by"],
            if direct { "stage2" } else { "host" },
            "{row}"
        );
        assert_eq!(
            events.iter().any(|e| e["event"] == "handoff"),
            direct,
            "{row}"
        );
        return;
    }
    assert!(out.status.success(), "{emitter:?}: {out:?}");
    assert_eq!(row["actualRoute"], pipeline, "{row}");
    assert_eq!(events.len(), 1, "{row}");
    assert_eq!(events[0]["event"], "output", "{row}");
    assert_eq!(
        events[0]["by"],
        if direct { "stage2" } else { "host" },
        "{row}"
    );
}

// Each gap names the exact rejection expected from Rust and Stage 2,
// respectively. A supported case must produce the same exit, output and
// diagnostic (including the authored byte span) on all available paths.
fn parity(name: &str, stdout: &str, trap: Option<(&str, &str)>, gaps: [Option<&str>; 2]) {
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
    let reference = shiki(dir, Legacy)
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
    // Embedded standalone builds may select the host shortcut. Only an
    // external Stage 2 guarantees the separate package driver here.
    for (emitter, gap) in [(Legacy, None), (Rust, gaps[0]), (Stage2, gaps[1])] {
        if emitter == Stage2 && stage2().is_none() {
            continue;
        }
        let output = dir.join("out.mjs");
        let _ = fs::remove_file(&output);
        build(dir, emitter, false, gap);
        if gap.is_some() {
            assert!(!output.exists());
            continue;
        }
        let js = fs::read_to_string(output).unwrap();
        assert!(js.contains("import.meta.main"));
        let actual = node(dir, &[&["out.mjs"][..], args].concat());
        let context = format!("{name} {emitter:?}: {actual:?}");
        assert_eq!(actual.status.code(), reference.status.code(), "{context}");
        assert_eq!(actual.stdout, reference.stdout, "{context}");
        assert_eq!(actual.stderr, reference.stderr, "{context}");
        match name {
            "exports" => {
                // Rust Core currently retains the unreachable private body.
                assert_eq!(js.contains("99137n"), emitter == Rust);
                check_import(dir, "./out.mjs", EXPORTS, "");
            }
            "boundary" => check_import(dir, "./out.mjs", CONSTRUCTOR, ""),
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
    if stage2().is_none() {
        return;
    }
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
    build(dir, Stage2, false, None);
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

#[test]
fn values_places_and_closures() {
    parity(
        "places",
        "([1, 2], Row { xs: [1, 8] }, Some([\"a\", \"b\"]))\n",
        None,
        [None; 2],
    );
}

#[test]
fn traps_and_cleanup() {
    parity(
        "checked",
        "before\ncleanup\n",
        Some(("SHK-R001", "Int.MAX + 1")),
        [None; 2],
    );
    parity(
        "contract",
        "3\ncleanup\n",
        Some(("SHK-R004", "n > 0")),
        [None; 2],
    );
    parity("depth", "", Some(("SHK-R005", "count")), [None; 2]);
}

#[test]
fn synchronous_gaps_1195() {
    parity(
        "traits",
        "7m\n",
        None,
        [Some("impl of a foreign trait"), None],
    );
    parity("generated", "12\n", None, [Some("signature"), None]);
    parity(
        "boundary",
        "23\n",
        None,
        [
            Some("type"),
            Some("unsupported on the js target: public binding for Port"),
        ],
    );
    parity(
        "codec",
        "{\"Message\":[{\"n\":2}]}\n",
        None,
        [
            Some("builtin method"),
            Some("unsupported on the js target: Core JS operation"),
        ],
    );
}

#[test]
fn async_host_gap_1196() {
    parity(
        "async",
        "[\"a\", \"b c\"]\n",
        None,
        [
            Some("async function"),
            Some("unsupported Core async operation Cli.args"),
        ],
    );
}

#[test]
fn roots_and_typescript_package() {
    parity("exports", "42\n", None, [None; 2]);
    let mut baseline = None;
    for emitter in [Legacy, Rust, Stage2] {
        if emitter == Stage2 && stage2().is_none() {
            continue;
        }
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        fs::write(
            dir.join("main.shiki"),
            include_str!("fixtures/js_core/exports.shiki"),
        )
        .unwrap();
        build(dir, emitter, true, None);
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
