//! The static `Json`, `Toml`, `Yaml` and `Csv` codecs on `wasm-gc`, `wasm` and
//! `wasip2` (#644, ADR 0371). The Stage 2 compiler runs directly here, so the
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

/// CI sets `SHIKI_REQUIRE_WASI`: what is missing there is a failure.
fn present(found: bool, what: &str) -> bool {
    if !found {
        assert!(
            std::env::var_os("SHIKI_REQUIRE_WASI").is_none(),
            "SHIKI_REQUIRE_WASI is set, but {what}"
        );
        eprintln!("skipped: {what}");
    }
    found
}

fn has(tool: &str) -> bool {
    let found = Command::new(tool).arg("--version").output();
    let found = found.is_ok_and(|out| out.status.success());
    present(found, &format!("{tool} is not installed"))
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
    present(found, &format!("{module} is not built"))
}

fn shiki(program: &Path, dir: &Path, args: &[&str]) -> Output {
    Command::new(program)
        .current_dir(dir)
        .env_remove("SHIKI_FRONTEND")
        .env_remove("SHIKI_PIPELINE")
        .env_remove("SHIKI_STAGE2_BIN")
        .env_remove("SHIKI_TEST_EMITTER")
        .env_remove("SHIKI_STAGE2_HANDOFF")
        .env_remove("SHIKI_TEST_FORCE_LEGACY_FALLBACK")
        .args(args)
        .output()
        .unwrap()
}

/// Exit code, stdout and stderr.
type Seen = (Option<i32>, String, String);

fn seen(out: &Output) -> Seen {
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).replace("\r\n", "\n");
    (out.status.code(), text(&out.stdout), text(&out.stderr))
}

/// What the interpreter prints. A program that ends well must do so here too,
/// or two failures could pass for agreement.
fn reference(dir: &Path, file: &str, code: i32) -> Seen {
    let cli = Path::new(env!("CARGO_BIN_EXE_shiki"));
    let args = [
        "run",
        file,
        "--frontend",
        "stage0",
        "--target",
        "interpreter",
    ];
    let expected = seen(&shiki(cli, dir, &args));
    assert_eq!(expected.0, Some(code), "{file}: {expected:?}");
    expected
}

/// Run a program on a Wasm target, the JIT or a native executable.
fn execute(dir: &Path, file: &str, target: &str) -> Seen {
    if target != "native" {
        return seen(&shiki(compiler(), dir, &["run", file, "--target", target]));
    }
    let exe = dir.join(format!("app{}", std::env::consts::EXE_SUFFIX));
    let built = Command::new(env!("CARGO_BIN_EXE_shiki"))
        .current_dir(dir)
        .env("SHIKI_STAGE2_BIN", compiler())
        .args(["build", file, "--target", "native", "--pipeline", "core"])
        .arg("-o")
        .arg(&exe)
        .output()
        .unwrap();
    assert!(built.status.success(), "{file}: {built:?}");
    seen(&Command::new(&exe).current_dir(dir).output().unwrap())
}

/// Raw signaling bits survive a round trip. Arithmetic is deterministic
/// even when the consumer is a generated JSON codec (ADR 0420).
#[test]
fn arithmetic_nan_bits_and_json() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let file = "nan.shiki";
    fs::write(
        dir.join(file),
        r#"fn main() effects { Console } {
  let raw = F64.from_bits(9218868437227405313)
  let calc = ((raw + 1.0) * raw - raw).sqrt() / raw
  println(raw.to_bits())
  println((raw + 1.0).to_bits())
  println(calc.to_bits())
  println((-1.0).sqrt().to_bits())
  println(calc.to_string())
  println(Json.encode([calc]))
}
"#,
    )
    .unwrap();
    let expected = reference(dir, file, 0);
    assert_eq!(expected.1.matches("9221120237041090560\n").count(), 3);
    assert!(expected.1.contains("expected finite number or boolean"));
    for target in ["native", "jit", "wasm", "wasm-gc"] {
        if !target.starts_with("wasm") || runs(target) {
            assert_eq!(execute(dir, file, target), expected, "{target}");
        }
    }
}

/// Each target must behave as the interpreter does, diagnostics included. The
/// edits replace what the target lacks outside the codecs.
fn compare(name: &str, target: &str, code: i32, edits: &[(&str, &str)]) {
    let mut source = fs::read_to_string(case(name)).unwrap();
    for (from, to) in edits {
        assert!(source.contains(from), "{name}: missing {from}");
        source = source.replace(from, to);
    }
    let dir = tempfile::tempdir().unwrap();
    let file = format!("{name}.shiki");
    fs::write(dir.path().join(&file), source).unwrap();
    let expected = reference(dir.path(), &file, code);
    let actual = execute(dir.path(), &file, target);
    assert_eq!(actual, expected, "{name} on {target}");
}

/// One compilation takes most of ten seconds, on one thread.
fn each<T: Sync>(cases: &[T], check: impl Fn(&T) + Sync) {
    let next = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                while let Some(case) = cases.get(next.fetch_add(1, Ordering::Relaxed)) {
                    check(case);
                }
            });
        }
    });
}

const PURE: [&str; 16] = [
    "codecs",
    "json-codec",
    "json_writer",
    "csv",
    "csv-text-stream",
    "csv_reader",
    "serde-parse-json",
    "defaults_json",
    "untagged_budget_json",
    "csv_stream",
    "struct_named_t",
    "floats",
    "edges",
    "escapes",
    "ignored_keys",
    "dbg_labels",
];

/// These need TOML or YAML as well.
const DOCUMENTS: [&str; 11] = [
    "std-toml-codecs",
    "std-yaml-text",
    "generic-codecs-only",
    "defaults_toml_yaml",
    "untagged_budget",
    "malformed",
    "schemas",
    "units",
    "closure_budget",
    "block_scalar",
    "document_limits",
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
    each(&cases, |(name, edits)| compare(name, target, 0, edits));
}

#[test]
fn static_codecs_match_the_interpreter_on_wasm_gc() {
    suites("wasm-gc");
}

/// The cases whose generated source or limits Native shares with Wasm.
#[test]
fn static_codecs_match_the_interpreter_on_native() {
    let cases = [
        "edges",
        "escapes",
        "ignored_keys",
        "json_writer",
        "units",
        "block_scalar",
        "document_limits",
    ];
    each(&cases, |name| compare(name, "native", 0, &[]));
}

#[test]
fn static_codecs_match_the_interpreter_on_wasm() {
    suites("wasm");
}

#[test]
fn dynamic_json_writes_within_linear_fuel_budget() {
    if !runs("wasm") {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(
        dir.join("rows.shiki"),
        r#"import std.serde
fn main() effects { Console } {
  let row = serde.Object([("x", serde.Int(123)), ("y", serde.Text("abc"))])
  let data = serde.List(Array.filled(2500, row))
  println(serde.stringify_json(data).byte_len())
  println(serde.pretty_json(data, 2).unwrap().byte_len())
}"#,
    )
    .unwrap();
    let built = shiki(
        compiler(),
        dir,
        &["build", "rows.shiki", "--target", "wasm", "-o", "rows.wasm"],
    );
    assert!(built.status.success(), "{built:?}");
    // Wasmtime charges fuel for bulk copies. Both writes fit comfortably
    // within this budget. Copying the prefix on each append costs over
    // a billion units for the compact document alone.
    let out = Command::new("wasmtime")
        .current_dir(dir)
        .args([
            "run",
            "-W",
            "gc=y,function-references=y,exceptions=y,fuel=150000000",
            "rows.wasm",
        ])
        .output()
        .unwrap();
    assert_eq!(
        seen(&out),
        (Some(0), "50001\n95002\n".into(), String::new())
    );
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
    let prefix = &source[..start];
    let line = prefix.bytes().filter(|&b| b == b'\n').count() + 1;
    let col = prefix.rsplit('\n').next().unwrap().chars().count() + 1;
    let place = format!("unsupported_field.shiki:{line}:{col}: error[SHK-T011]:");
    for target in TARGETS {
        let dir = tempfile::tempdir().unwrap();
        let out = build(dir.path(), "unsupported_field", target);
        let (code, _, message) = seen(&out);
        assert_eq!(code, Some(1), "{target}: {message}");
        assert!(
            message.contains(&place),
            "{target}: expected {place} in {message}"
        );
        assert!(
            message.contains("unsupported data type fn(Int) -> Int"),
            "{target}: {message}"
        );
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
        for name in ["json_row", "csv_row"] {
            let (pure, hosted) = size(name);
            assert!(!hosted, "{name} on {target}");
            // The provider module alone is several megabytes.
            assert!(pure < 1 << 20, "{name} on {target}: {pure}");
        }
        if documents.contains(&target) {
            for name in ["toml_row", "yaml_row"] {
                let (whole, hosted) = size(name);
                assert_eq!(hosted, target == "wasm-gc", "{name} on {target}");
                assert_eq!(
                    whole > 1 << 20,
                    target != "wasm-gc",
                    "{name} on {target}: {whole}"
                );
            }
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

/// The document host alone: malformed packets, unknown operations, calls out of
/// turn and the largest documents.
#[test]
fn the_document_host_accepts_only_its_protocol() {
    if !has("node") {
        return;
    }
    let node = Command::new("node")
        .arg(crate_dir().join("tests/codecs/formats.test.mjs"))
        .arg(crate_dir().join("src/backend/wasmgc/formats.mjs"))
        .output()
        .unwrap();
    assert!(node.status.success(), "{node:?}");
}

/// Compare equal amounts of work in small and large batches. A full-prefix
/// copy on every write costs about 16x as much per byte in the large batch.
/// Exclude compilation, warm up each module and use CPU time so concurrently
/// running compiler tests don't charge this test for being descheduled.
#[test]
fn binary_and_tar_writes_scale_on_js_and_wasm_gc() {
    if !has("node") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let measure = |target: &str, source: &str, size: usize, repeats: usize| {
        fs::write(
            dir.join("size.shiki"),
            source.replace("SIZE", &size.to_string()),
        )
        .unwrap();
        let (cli, file) = if target == "js" {
            (Path::new(env!("CARGO_BIN_EXE_shiki")), "size.mjs")
        } else {
            (compiler(), "size.wasm")
        };
        let built = shiki(
            cli,
            dir,
            &["build", "size.shiki", "--target", target, "-o", file],
        );
        assert!(built.status.success(), "{target} {size}: {built:?}");
        let out = Command::new("node")
            .current_dir(dir)
            .args([
                "--input-type=module",
                "-e",
                r#"
import { readFileSync } from 'node:fs';
import { pathToFileURL } from 'node:url';
const [file, host, repeats] = process.argv.slice(1);
async function load() {
  if (file.endsWith('.mjs')) return (await import('./' + file)).main;
  const { instantiate } = await import(pathToFileURL(host));
  const module = await WebAssembly.compile(readFileSync(file), { builtins: ['js-string'] });
  const loaded = await instantiate(module, {});
  return () => loaded.host.main();
}
const run = await load();
await run();
const cpu = process.threadCpuUsage ?? process.cpuUsage;
const times = [];
for (let i = 0; i < 3; i++) {
  const start = cpu();
  for (let j = 0; j < Number(repeats); j++) await run();
  const { user, system } = cpu(start);
  times.push(user + system);
}
console.log(Math.min(...times));
"#,
                file,
            ])
            .arg(crate_dir().join("src/backend/wasmgc/host.mjs"))
            .arg(repeats.to_string())
            .output()
            .unwrap();
        assert!(out.status.success(), "{target} {size}: {out:?}");
        String::from_utf8(out.stdout)
            .unwrap()
            .trim()
            .parse::<u64>()
            .unwrap()
    };
    let binary = r#"import std.binary
import std.serde
fn main() {
  let values: Array[serde.Value] = (0..<SIZE).map(fn(i: Int) { serde.Int(i) }).collect()
  let encoded = binary.to_cbor(serde.List(values)).unwrap()
  assert encoded.len() == 3 * SIZE - 277 && encoded[encoded.len() - 1] == ((SIZE - 1) & 255)
  let mut w = binary.writer()
  for i in 0..<SIZE { w = w.write_u8(i & 255).unwrap() }
  let snapshot = w
  w = w.write_bytes(Array.filled(257, 255)).unwrap()
  assert snapshot.to_bytes().len() == SIZE && w.len() == SIZE + 257
  assert w.to_bytes()[SIZE - 1] == ((SIZE - 1) & 255)
}"#;
    let tar = r#"import std.archive
fn main() {
  let entries: Array[archive.Entry] = (0..<SIZE).map(fn(i: Int) { archive.entry("e" + i.to_string(), [1, 2, 3]).unwrap() }).collect()
  let b = archive.to_tar(entries).unwrap()
  assert b.len() == (SIZE + 1) * 1024 && b[b.len() - 1534] == 3
}"#;
    for (target, source, size) in [("js", binary, 500), ("wasm-gc", tar, 31)] {
        let small = measure(target, source, size, 16);
        let large = measure(target, source, size * 16, 1);
        assert!(
            large < small * 6,
            "{target} 16 small batches took {small} µs, one large batch took {large} µs"
        );
    }
}

/// The JavaScript target shares the YAML reader and writer with that host.
#[test]
fn long_documents_match_the_interpreter_on_javascript() {
    if !has("node") {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    for name in ["block_scalar", "wide_array", "ignored_keys"] {
        let file = format!("{name}.shiki");
        fs::copy(case(name), dir.path().join(&file)).unwrap();
        let cli = Path::new(env!("CARGO_BIN_EXE_shiki"));
        let out = shiki(cli, dir.path(), &["run", &file, "--target", "js"]);
        assert_eq!(seen(&out), reference(dir.path(), &file, 0), "{name} on js");
    }
}

/// `f64.bits` and `f64.from_bits`, which only the codecs call, keep the sign of
/// zero and the payload of a NaN.
#[test]
fn float_words_keep_every_bit() {
    let dir = tempfile::tempdir().unwrap();
    let main = fs::read_to_string(case("float_words")).unwrap();
    let wire = "module std.wire\n\
        fn float(word: Int) -> F64 { 0.0 }\n\
        fn bits(value: F64) -> Int { 0 }\n\
        pub fn from_word(word: Int) -> F64 { float(word) }\n\
        pub fn to_word(value: F64) -> Int { bits(value) }\n";
    let fields = [
        "@",
        "",
        "main.shiki",
        &main,
        "std.wire",
        "",
        "wire.shiki",
        wire,
    ];
    fs::write(dir.path().join("sources"), fields.join("\0")).unwrap();
    let host = r#"
import fs from "node:fs";
import { pathToFileURL } from "node:url";
const { run } = await import(pathToFileURL(process.argv[2]).href);
const result = await run(fs.readFileSync("app.wasm"), { stdout: s => process.stdout.write(s) });
if (!result.ok) { console.error(result); process.exitCode = 1; }
"#;
    fs::write(dir.path().join("host.mjs"), host).unwrap();
    let number = "(true, true, false)\n".repeat(4);
    let nan = "(true, true, true)\n".repeat(4);
    let expected = format!("{number}{nan}(true, true, false)\ntrue\n");
    for target in ["wasm-gc", "wasm"] {
        if !runs(target) {
            continue;
        }
        let mut args = vec!["emit-wasi", "--package"];
        if target == "wasm-gc" {
            args.push("--gc");
        }
        let built = Command::new(compiler())
            .args(args)
            .stdin(fs::File::open(dir.path().join("sources")).unwrap())
            .output()
            .unwrap();
        assert!(built.status.success(), "{target}: {built:?}");
        let module: Vec<u8> = built
            .stdout
            .trim_ascii()
            .chunks(2)
            .map(|pair| u8::from_str_radix(str::from_utf8(pair).unwrap(), 16).unwrap())
            .collect();
        fs::write(dir.path().join("app.wasm"), module).unwrap();
        let mut program = if target == "wasm-gc" {
            let mut node = Command::new("node");
            node.arg("host.mjs")
                .arg(crate_dir().join("src/backend/wasmgc/host.mjs"));
            node
        } else {
            let mut wasmtime = Command::new("wasmtime");
            wasmtime.args(["run", "app.wasm"]);
            wasmtime
        };
        let out = program.current_dir(dir.path()).output().unwrap();
        assert_eq!(
            seen(&out),
            (Some(0), expected.clone(), String::new()),
            "{target}"
        );
    }
}

/// Every target a position can be checked on.
fn places() -> Vec<&'static str> {
    let mut targets = vec!["native"];
    targets.extend(TARGETS.into_iter().filter(|target| runs(target)));
    targets
}

/// The generated codecs stand in the user's own text, so every position must
/// lead back to what was written, on Native too.
#[test]
fn positions_name_the_written_source() {
    let mut cases = vec![];
    for target in places() {
        cases.extend([("trap_and_dbg", target), ("trap_in_hook", target)]);
    }
    // The suites compare this one on Wasm.
    each(&cases, |(name, target)| compare(name, target, 1, &[]));
    compare("dbg_labels", "native", 0, &[]);
}

/// Codecs, bound arguments, trait objects and the prelude all add modules or
/// rewrite text; the file, the line and the column stay those of the package.
#[test]
fn positions_name_the_written_module() {
    let mut cases = vec![];
    for target in places() {
        for name in ["modules", "numeric", "prelude"] {
            cases.push((name, target, true));
        }
        // The Stage 0 parser has no default arguments and no generic traits.
        for name in ["arguments", "imports", "objects"] {
            cases.push((name, target, false));
        }
    }
    each(&cases, |(name, target, compared)| {
        let package = crate_dir().join("tests/codecs/packages").join(name);
        let dir = tempfile::tempdir().unwrap();
        for entry in fs::read_dir(&package).unwrap() {
            let entry = entry.unwrap();
            fs::copy(entry.path(), dir.path().join(entry.file_name())).unwrap();
        }
        let expected = if *compared {
            reference(dir.path(), "main.shiki", 1)
        } else {
            let text = |file: &str| {
                let text = fs::read_to_string(package.join(file)).unwrap();
                text.replace("\r\n", "\n")
            };
            (Some(1), text("stdout.txt"), text("stderr.txt"))
        };
        let actual = execute(dir.path(), "main.shiki", target);
        assert_eq!(actual, expected, "{name} on {target}");
    });
}

/// The standalone compiler has no host backend to take over a rejection.
fn direct_wasm_matches_interpreter(file: &str, code: i32) {
    let root = crate_dir().join("../..");
    let expected = shiki(
        Path::new(env!("CARGO_BIN_EXE_shiki")),
        &root,
        &[
            "run",
            file,
            "--frontend",
            "stage0",
            "--target",
            "interpreter",
        ],
    );
    assert_eq!(expected.status.code(), Some(code), "{file}: {expected:?}");
    each(&TARGETS, |target| {
        if runs(target) {
            let actual = shiki(
                compiler(),
                &root,
                &[
                    "run",
                    file,
                    "--target",
                    target,
                    "--pipeline",
                    "core",
                    "--no-cache",
                ],
            );
            assert_eq!(
                actual.status.code(),
                Some(code),
                "{file} on {target}: {actual:?}"
            );
            assert_eq!(actual.stdout, expected.stdout, "{file} on {target}");
            assert_eq!(actual.stderr, expected.stderr, "{file} on {target}");
        }
    });
}

#[test]
fn never_call_in_value_arm() {
    for name in [
        "wasm-never",
        "wasm-never-values",
        "wasm-never-effects",
        "wasm-never-calls",
    ] {
        direct_wasm_matches_interpreter(
            &format!("crates/shiki-cli/tests/fixtures/{name}.shiki"),
            0,
        );
    }
}

#[test]
fn never_calls_trap_and_unwind() {
    let source = include_str!("fixtures/wasm-never-calls.shiki");
    let dir = tempfile::tempdir().unwrap();
    for call in ["indirect", "dynamic", "later"] {
        let file = dir.path().join(format!("{call}.shiki"));
        // Take each diverging branch. Compare the panic location and all
        // prior output, including the async defer on the last path.
        fs::write(
            &file,
            source.replace(&format!("{call}(true"), &format!("{call}(false")),
        )
        .unwrap();
        direct_wasm_matches_interpreter(file.to_str().unwrap(), 1);
    }
}

/// ADR 0455. Exercise the real packages, including chart.shiki.
#[test]
fn direct_wasm_never_binary_layout_and_plot() {
    for file in [
        "tests/conformance/syntax-ergonomics.shiki",
        "tests/conformance/bitfields.shiki",
        "examples/bitfields.shiki",
        "examples/plot/main.shiki",
        "crates/shiki-cli/tests/fixtures/wasm-coordinates.shiki",
    ] {
        direct_wasm_matches_interpreter(file, 0);
    }
    for target in TARGETS {
        let file = "tests/fixtures/wasm-plot-paper.shiki";
        let out = shiki(
            compiler(),
            crate_dir(),
            &["run", file, "--target", target, "--pipeline", "core"],
        );
        assert!(!out.status.success(), "{target}: {out:?}");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("SHK-B001"),
            "{target}: {out:?}"
        );
    }
}

#[test]
fn stdlib_codecs_in_science_modules() {
    let dir = tempfile::tempdir().unwrap();
    for name in ["eis", "safetensors"] {
        let file = format!("{name}.shiki");
        fs::copy(
            crate_dir().join("../../tests/native-std").join(&file),
            dir.path().join(&file),
        )
        .unwrap();
        let expected = reference(dir.path(), &file, 0);
        each(&["native", "wasm-gc", "wasm", "wasip2"], |target| {
            if *target != "native" && !runs(target) {
                return;
            }
            if name == "safetensors" && matches!(*target, "wasm" | "wasip2") && !providers() {
                return;
            }
            assert_eq!(
                execute(dir.path(), &file, target),
                expected,
                "{name} on {target}"
            );
        });
    }
}

// Check the Wasm helpers used by the two modules against the interpreter,
// including invalid circuits, shape limits, seeded weights and batch norm.
#[test]
fn science_prelude_validation() {
    let dir = tempfile::tempdir().unwrap();
    let file = "validation.shiki";
    fs::write(
        dir.path().join(file),
        r#"fn main() effects { Console } {
  let specs = [1,0,2,2,0, 2,0,1,1,0, 9,0,0,0,0, 3,0,0,0,0, 4,2,0,0,0, 8,0,0,0,0]
  let w = Cnn.initialize(64, [1,4,4], specs, 42).unwrap()
  println(w)
  println(Cnn.validate(64, [1,4,4], specs, w))
  println(Cnn.validate(64, [1,4,4], specs, []))
  println(Cnn.validate(64, [1,4,4], [9,0,0,0,0], [1.0,0.0,0.0,-1.0]))
  println(Cnn.initialize(64, [1,4,4], specs, 0))
  println(Cnn.initialize(64, [1,4,4], [0,1,5,1,0], 42))
  println(Cnn.initialize(4, [1,4,4], specs, 42))
  println(Eis.impedance([0,0,6], [2.0,2.0], 1.0))
  println(Eis.impedance([0,1,5], [2.0,0.001], 100.0))
  let (re, im) = Eis.impedance([2,3,6,4,5], [0.001,1.0,0.5,1.0], 1.0).unwrap()
  assert (re - 0.39901382997278195).abs() <= 1e-12
  assert (im + 0.39258913916882904).abs() <= 1e-12
  println(Eis.impedance([3], [2.0,1.1], 100.0))
  println(Eis.impedance([5], [2.0], 100.0))
}"#,
    )
    .unwrap();
    let expected = reference(dir.path(), file, 0);
    each(&TARGETS, |target| {
        if runs(target) {
            assert_eq!(execute(dir.path(), file, target), expected, "{target}");
        }
    });
}

#[test]
fn jit_static_codecs_and_facades() {
    let dir = tempfile::tempdir().unwrap();
    for source in [
        r#"import std.template
import std.serde
import std.vector as vec
struct Row { a: Int, b: String }
fn main() effects { Console } {
  let r = Row { a: 1, b: "x" }
  let j: Row = Json.decode(Json.encode(r).unwrap()).unwrap()
  let c: Array[Row] = Csv.decode(Csv.encode([r]).unwrap()).unwrap()
  println((j, c))
  let ctx = serde.Object([("name", serde.Text("<Alice>"))])
  println(template.render_html("Hi {{name}}", ctx))
  let idx = vec.index(2, vec.Metric.Cosine).unwrap().add("a", [1.0, 0.0]).unwrap()
  println(idx.to_json().is_ok())
}"#,
        r#"import std.sparse
import std.learn
import std.email
import std.jwt
import std.otp
import std.schema
fn main() effects { Console } {
  let a = sparse.coo(2, 2, [0, 1], [0, 1], [2.0, 2.0]).unwrap()
  println(sparse.mul(a, [1.0, 3.0]))
  println(learn.kmeans([[0.0], [1.0]], learn.kmeans_options(2, 42)).is_ok())
  println(email.is_valid_address("a@b.com"))
  println(jwt.decode_header("bad").is_err())
  println(otp.to_base32([65, 66]))
  println(schema.ValidationError { path: "$", message: "expected integer" })
}"#,
    ] {
        fs::write(dir.path().join("main.shiki"), source).unwrap();
        let expected = reference(dir.path(), "main.shiki", 0);
        assert_eq!(execute(dir.path(), "main.shiki", "jit"), expected);
    }
}

// These calls must reach the JIT's provider check. Rejecting an unexpanded
// codec or an unresolved stdlib intrinsic would hide a frontend regression.
#[test]
fn jit_specializes_before_checking_provider_domains() {
    let dir = tempfile::tempdir().unwrap();
    for source in [
        "struct Row { n: Int }\nfn main() effects { Console } { println(Toml.encode(Row { n: 1 })) }",
        "struct Row { n: Int }\nfn main() effects { Console } { println(Yaml.encode(Row { n: 1 })) }",
        r#"import std.schema
fn main() effects { Console } { println(schema.validate_json("{}", "42")) }"#,
    ] {
        fs::write(dir.path().join("main.shiki"), source).unwrap();
        let out = execute(dir.path(), "main.shiki", "jit");
        if out.0 == Some(0) {
            assert_eq!(out, reference(dir.path(), "main.shiki", 0));
        } else {
            assert!(
                out.1.is_empty() && out.2.contains("core_unsupported: provider call"),
                "{out:?}"
            );
        }
    }
}

#[test]
fn jit_digest_packets_and_ids_match_interpreter() {
    let dir = tempfile::tempdir().unwrap();
    let ids = crate_dir().join("../../tests/native-std/ids.shiki");
    fs::copy(ids, dir.path().join("ids.shiki")).unwrap();
    fs::write(
        dir.path().join("digests.shiki"),
        r#"import std.uuid
import std.hash
fn main() effects { Console } {
  let ns = uuid.namespace_url()
  let url = "https://example.com/users/42"
  println(uuid.v3_text(ns, url).unwrap().to_string())
  println(uuid.v5_text(ns, url).unwrap().to_string())
  let data = [1, 2, 3]
  println(hash.md5(data).unwrap())
  println(hash.sha1(data).unwrap())
  println(hash.blake3(data).unwrap())
  let h = hash.hasher(hash.Sha1).update([1]).unwrap().update([2, 3]).unwrap()
  println((h.len(), h.finish_hex().unwrap()))
  let key = [0, 128, 255]
  let tag = hash.hmac(hash.Sha256, key, data).unwrap()
  println((tag, hash.hmac_verify(hash.Sha256, key, data, tag).unwrap()))
}"#,
    )
    .unwrap();
    for file in ["digests.shiki", "ids.shiki"] {
        let expected = reference(dir.path(), file, 0);
        assert_eq!(execute(dir.path(), file, "jit"), expected, "{file}");
    }
}
