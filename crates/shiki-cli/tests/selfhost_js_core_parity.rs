//! ADR 0464 §2.1–3. Keep the interpreter, explicit AST emitter and both Core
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
        Legacy | Rust => true,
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
    let direct = matches!(emitter, Stage2 | Embedded) && !package;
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

// Compare exit, output and diagnostic (including the authored byte span)
// on all available paths.
fn parity(name: &str, stdout: &str, trap: Option<(&str, &str)>) {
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
    for emitter in [Legacy, Rust, Stage2, Embedded] {
        if !available(emitter) {
            continue;
        }
        let output = dir.join("out.mjs");
        let _ = fs::remove_file(&output);
        build(dir, emitter, false, None);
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
    for emitter in [Legacy, Rust, Stage2, Embedded] {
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
        build(dir, emitter, false, None);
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
            build(dir, emitter, false, None);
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
            build(dir, emitter, false, None);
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
    for emitter in [Legacy, Rust, Stage2, Embedded] {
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
        let reference = run(Legacy, "interpreter", &[]);
        assert!(
            reference.status.success() && reference.stderr.is_empty(),
            "{reference:?}"
        );
        assert_eq!(
            reference.stdout,
            ("Ok(\"old\")\n".repeat(3) + tail).as_bytes()
        );
        assert_eq!(run(Legacy, "js", &["--pipeline", "legacy"]), reference);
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
        let reference = run(Legacy, "interpreter");
        let diag: Value = serde_json::from_slice(&reference.stderr).unwrap();
        assert_eq!(diag["code"], "SHK-R001");
        assert_eq!(run(Rust, "js"), reference);
        for emitter in [Stage2, Embedded].into_iter().filter(|&e| available(e)) {
            assert_eq!(run(emitter, "js"), reference);
        }
        build(dir, Rust, false, Some("fixed width arithmetic"));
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
    let reference = shiki(dir, Legacy)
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
        build(dir, emitter, false, None);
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
