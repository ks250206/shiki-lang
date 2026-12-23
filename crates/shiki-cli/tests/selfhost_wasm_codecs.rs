//! The static `Json`, `Toml`, `Yaml` and `Csv` codecs on `wasm-gc`, `wasm` and
//! `wasip2` (#644, ADR 0368). The Stage 2 compiler runs directly here, so the
//! Rust host cannot stand in for a target that refuses a codec.
#![cfg(not(target_family = "wasm"))]
#[path = "selfhost/stage1.rs"]
mod stage1;

use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::{
        OnceLock,
        atomic::{AtomicUsize, Ordering},
    },
};

const TARGETS: [&str; 3] = ["wasm-gc", "wasm", "wasip2"];

fn crate_dir() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

fn case(name: &str) -> PathBuf {
    let own = crate_dir().join(format!("tests/codecs/{name}.shiki"));
    if own.is_file() {
        return own;
    }
    crate_dir().join(format!("../../tests/conformance/{name}.shiki"))
}

/// The compiler under test: the Stage 2 of this CI job, or a Stage 1.
fn compiler() -> &'static Path {
    static STAGE: OnceLock<(tempfile::TempDir, PathBuf)> = OnceLock::new();
    &STAGE
        .get_or_init(|| {
            let dir = tempfile::tempdir().unwrap();
            if let Some(stage) = std::env::var_os("SHIKI_TEST_STAGE2") {
                return (dir, stage.into());
            }
            let exe = dir.path().join("stage1.exe");
            stage1::build(&exe);
            (dir, exe)
        })
        .1
}

fn has(tool: &str) -> bool {
    let found = Command::new(tool).arg("--version").output().is_ok();
    if !found {
        eprintln!("skipped: {tool} is not installed");
    }
    found
}

fn runs(target: &str) -> bool {
    has(if target == "wasm-gc" {
        "node"
    } else {
        "wasmtime"
    })
}

/// TOML and YAML need the provider module on WASI, and only there.
fn providers() -> bool {
    let module = "../../target/wasm32-wasip1/release/shiki_providers.wasm";
    let found = crate_dir().join(module).is_file();
    if !found {
        eprintln!("skipped: {module} is not built");
    }
    found
}

fn shiki(program: &Path, dir: &Path, args: &[&str]) -> Output {
    Command::new(program)
        .current_dir(dir)
        .env_remove("SHIKI_FRONTEND")
        .env_remove("SHIKI_PIPELINE")
        .env_remove("SHIKI_STAGE2_BIN")
        .env_remove("SHIKI_TEST_FORCE_LEGACY_FALLBACK")
        .args(args)
        .output()
        .unwrap()
}

/// Exit code, stdout and stderr.
fn seen(out: &Output) -> (Option<i32>, String, String) {
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).replace("\r\n", "\n");
    (out.status.code(), text(&out.stdout), text(&out.stderr))
}

fn reference(dir: &Path, file: &str) -> (Option<i32>, String, String) {
    let cli = Path::new(env!("CARGO_BIN_EXE_shiki"));
    let args = [
        "run",
        file,
        "--frontend",
        "stage0",
        "--target",
        "interpreter",
    ];
    seen(&shiki(cli, dir, &args))
}

/// Each target must behave as the interpreter does, diagnostics included. The
/// edits replace what the target lacks outside the codecs.
fn compare(name: &str, target: &str, edits: &[(&str, &str)]) {
    let mut source = fs::read_to_string(case(name)).unwrap();
    for (from, to) in edits {
        assert!(source.contains(from), "{name}: missing {from}");
        source = source.replace(from, to);
    }
    let dir = tempfile::tempdir().unwrap();
    let file = format!("{name}.shiki");
    fs::write(dir.path().join(&file), source).unwrap();
    let expected = reference(dir.path(), &file);
    let args = ["run", &file, "--target", target];
    let actual = seen(&shiki(compiler(), dir.path(), &args));
    assert_eq!(actual, expected, "{name} on {target}");
}

const PURE: [&str; 10] = [
    "codecs",
    "json-codec",
    "csv",
    "csv-text-stream",
    "serde-parse-json",
    "defaults_json",
    "untagged_budget_json",
    "csv_stream",
    "struct_named_t",
    "floats",
];

/// These need TOML or YAML as well.
const DOCUMENTS: [&str; 9] = [
    "std-toml-codecs",
    "std-yaml-text",
    "generic-codecs-only",
    "defaults_toml_yaml",
    "untagged_budget",
    "malformed",
    "schemas",
    "units",
    "closure_budget",
];

type Case = (&'static str, &'static [(&'static str, &'static str)]);

/// What a suite does outside the codecs that no Wasm target supports.
const ADAPTED: [Case; 2] = [
    // Print the JSON of a quantity, not the quantity.
    (
        "edge_json_csv",
        &[(
            "Json.encode_declared(r), j_dec)",
            "Json.encode_declared(r), match j_dec { Ok(x) => Json.encode(x), Err(e) => Err(e) })",
        )],
    ),
    (
        "csv-serde",
        &[
            (
                "-> Result[Array[Row], String] { Csv.decode",
                "-> Result[String, String] { row_text(Csv.decode",
            ),
            ("row_text(Csv.decode(t) }", "row_text(Csv.decode(t)) }"),
            (
                "row_text(Csv.decode_with(t, d, m) }",
                "row_text(Csv.decode_with(t, d, m)) }",
            ),
            (
                "row_text(Csv.decode_options(t, o) }",
                "row_text(Csv.decode_options(t, o)) }",
            ),
            (
                "struct Pair {",
                "fn row_text(rows: Result[Array[Row], String]) -> Result[String, String] { Json.encode(rows?) }\nstruct Pair {",
            ),
        ],
    ),
];

const ADAPTED_DOCUMENTS: [Case; 2] = [
    // `String.repeat` takes minutes for a megabyte.
    (
        "std-yaml-codecs",
        &[(
            "let mb = \"x\".repeat(1048576)",
            "let mut mb = \"x\"\n  for _ in 0..<20 { mb = mb + mb }",
        )],
    ),
    // `std.bytes.from_utf8` needs a provider, which wasm-gc cannot link.
    (
        "edge_toml_yaml",
        &[
            (
                "let bad_utf8 = bytes.from_utf8([255, 254])",
                "let bad_utf8: Result[Int, String] = Err(\"\")",
            ),
            ("import std.bytes as bytes\n", ""),
        ],
    ),
];

fn suites(target: &str) {
    if !runs(target) {
        return;
    }
    let mut cases: Vec<Case> = PURE.iter().map(|name| (*name, &[][..])).collect();
    cases.extend(ADAPTED);
    if target == "wasm-gc" || providers() {
        cases.extend(DOCUMENTS.iter().map(|name| (*name, &[][..])));
        cases.extend(ADAPTED_DOCUMENTS);
    }
    // One compilation takes most of ten seconds, on one thread.
    let next = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                while let Some((name, edits)) = cases.get(next.fetch_add(1, Ordering::Relaxed)) {
                    compare(name, target, edits);
                }
            });
        }
    });
}

#[test]
fn static_codecs_match_the_interpreter_on_wasm_gc() {
    suites("wasm-gc");
}

#[test]
fn static_codecs_match_the_interpreter_on_wasm() {
    suites("wasm");
}

#[test]
fn static_codecs_match_the_interpreter_on_wasip2() {
    suites("wasip2");
}

fn build(dir: &Path, name: &str, target: &str) -> Output {
    let file = format!("{name}.shiki");
    fs::copy(case(name), dir.join(&file)).unwrap();
    let args = ["build", &file, "--target", target, "-o", "app.wasm"];
    shiki(compiler(), dir, &args)
}

#[test]
fn a_type_without_a_codec_is_reported_at_the_call() {
    let source = fs::read_to_string(case("unsupported_field")).unwrap();
    // The interpreter names the same place as line 3, column 32.
    let call = "Json.decode";
    let start = source.find(call).unwrap();
    let span = format!(" 0:{start}:{} ", start + call.len());
    for target in TARGETS {
        let dir = tempfile::tempdir().unwrap();
        let out = build(dir.path(), "unsupported_field", target);
        let (code, _, message) = seen(&out);
        assert_eq!(code, Some(1), "{target}: {message}");
        assert!(message.starts_with("SHK-T011 "), "{target}: {message}");
        assert!(
            message.contains("unsupported data type fn(Int) -> Int"),
            "{target}: {message}"
        );
        assert!(message.contains(&span), "{target}: {span} in {message}");
        assert!(!dir.path().join("app.wasm").exists());
    }
}

/// Only a program that reads or writes TOML or YAML carries its engine.
#[test]
fn documents_alone_need_a_host_or_a_provider() {
    let contains = |bytes: &[u8], name: &[u8]| bytes.windows(name.len()).any(|part| part == name);
    let mut documents = vec!["wasm-gc"];
    if providers() {
        documents.extend(["wasm", "wasip2"]);
    }
    for target in TARGETS {
        let dir = tempfile::tempdir().unwrap();
        let size = |name: &str| {
            let out = build(dir.path(), name, target);
            assert!(out.status.success(), "{name} on {target}: {out:?}");
            let bytes = fs::read(dir.path().join("app.wasm")).unwrap();
            assert!(!contains(&bytes, b"shiki:providers"), "{name} on {target}");
            let hosted = contains(&bytes, b"shiki:formats");
            println!("{name} on {target}: {} bytes", bytes.len());
            (bytes.len(), hosted)
        };
        let (pure, hosted) = size("json_row");
        assert!(!hosted, "{target}");
        // The provider module alone is several megabytes.
        assert!(pure < 1 << 20, "{target}: {pure}");
        if documents.contains(&target) {
            let (whole, hosted) = size("toml_row");
            assert_eq!(hosted, target == "wasm-gc");
            assert_eq!(whole > 1 << 20, target != "wasm-gc", "{target}: {whole}");
        }
    }
}

#[test]
fn a_denied_document_host_stops_before_the_program() {
    if !runs("wasm-gc") {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let out = build(dir.path(), "toml_row", "wasm-gc");
    assert!(out.status.success(), "{out:?}");
    fs::write(
        dir.path().join("host.test.mjs"),
        r#"
import assert from "node:assert/strict";
import fs from "node:fs";
import { pathToFileURL } from "node:url";
const { requiredCapabilities, run } = await import(pathToFileURL(process.argv[2]).href);
const wasm = fs.readFileSync("app.wasm");
assert.equal(requiredCapabilities(await WebAssembly.compile(wasm)).capabilities.formats, true);
let text = "";
const stdout = s => { text += s; };
await assert.rejects(run(wasm, { stdout, permissions: { formats: false } }), e => {
  assert.equal(e.code, "SHK-B002");
  assert.match(e.message, /shiki:formats/);
  return true;
});
assert.equal(text, "");
const allowed = await run(wasm, { stdout });
assert.equal(allowed.ok, true);
assert.match(text, /^Ok\(Row \{ id: 4, name: "a" \}\)\n/);
"#,
    )
    .unwrap();
    let node = Command::new("node")
        .current_dir(dir.path())
        .arg("host.test.mjs")
        .arg(crate_dir().join("src/backend/wasmgc/host.mjs"))
        .output()
        .unwrap();
    assert!(node.status.success(), "{node:?}");
}

/// The generated codecs stand in the user's own text, so every position must
/// lead back to what was written, on Native too.
#[test]
fn positions_name_the_written_source() {
    for target in TARGETS {
        if runs(target) {
            compare("trap_and_dbg", target, &[]);
            compare("trap_in_hook", target, &[]);
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let exe = dir
        .path()
        .join(format!("app{}", std::env::consts::EXE_SUFFIX));
    for name in ["trap_and_dbg", "trap_in_hook"] {
        let file = format!("{name}.shiki");
        fs::copy(case(name), dir.path().join(&file)).unwrap();
        let built = Command::new(env!("CARGO_BIN_EXE_shiki"))
            .current_dir(dir.path())
            .env("SHIKI_STAGE2_BIN", compiler())
            .args(["build", &file, "--target", "native", "--pipeline", "core"])
            .arg("-o")
            .arg(&exe)
            .output()
            .unwrap();
        assert!(built.status.success(), "{built:?}");
        let native = Command::new(&exe).current_dir(dir.path()).output().unwrap();
        assert_eq!(
            seen(&native),
            reference(dir.path(), &file),
            "{name} on native"
        );
    }
}
