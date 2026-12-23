//! ADR 0367, Issue #637. The features of `compiler/features.shiki` one at a
//! time, on a target that is not Native.
//!
//! For each field of `Language` a program needs that field: without it the
//! lowering refuses the program, and with it alone the program lowers to Core
//! that has no host operation, no C function and none of the representation
//! that the Native backend adds. Where the WasmGC emitter already implements
//! the resulting Core, the module runs and prints the expected text.
//!
//! `scripts/core_parity.py` compares whole compilers before and after a change
//! of the shared lowering.
#![cfg(not(target_family = "wasm"))]
#[path = "selfhost/stage1.rs"]
mod stage1;
use std::{
    collections::BTreeSet,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::OnceLock,
};

struct Case {
    /// The field of `Language`, and the name of the fixture.
    feature: &'static str,
    /// Another field that the program needs as well.
    with: &'static str,
    /// What the WasmGC module prints. None: the emitter refuses this Core
    /// until the follow-up issue of the field.
    wasm: Option<&'static str>,
}

const fn case(feature: &'static str, with: &'static str, wasm: Option<&'static str>) -> Case {
    Case {
        feature,
        with,
        wasm,
    }
}

const CASES: &[Case] = &[
    case("coroutines", "", Some("0\n1\n4\n9\n")),
    case("tasks", "coroutines", None),
    case("effect_rows", "", Some("n = 42\n")),
    case("cells", "", None),
    case("numbers", "", Some("42\ntrue\n65535\ntwo\n")),
    case("operators", "", Some("-11\n22\n81\n")),
    case("members", "", Some("cattag\n7\n")),
    case("conversions", "", Some("5\n")),
    case("formatting", "", Some("<1,2>\n   +42| ab  \n")),
    case("collections", "", Some("true\n30\na\nb\nc\n12\n")),
    case("records", "", Some("20\n8\n")),
    case("matching", "", Some("negative zero positive\n")),
    case("diverging", "", Some("42\n")),
    case("test_functions", "", Some("called\n")),
    case("codecs", "", Some("true\n")),
];

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/core_features")
        .join(format!("{name}.shiki"))
}

fn compiler() -> &'static Path {
    static STAGE: OnceLock<(tempfile::TempDir, PathBuf)> = OnceLock::new();
    &STAGE
        .get_or_init(|| {
            let dir = tempfile::tempdir().unwrap();
            let exe = dir.path().join("stage1.exe");
            stage1::build(&exe);
            (dir, exe)
        })
        .1
}

fn pipe(command: &mut Command, input: &[u8]) -> String {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(input).unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

/// `lower` or `emit-wasmgc` of one fixture with these features alone.
fn stage(stage: &str, features: &str, name: &str) -> String {
    let source = std::fs::read(fixture(name)).unwrap();
    let mut command = Command::new(compiler());
    command.args([stage, "--features", features]);
    if name == "codecs" {
        command.arg(format!("std.csv={}", fixture("std_csv").display()));
    }
    pipe(&mut command, &source)
}

/// The quoted names of a `const NAME: Array[String] = [...]` declaration.
fn strings(source: &str, name: &str) -> BTreeSet<String> {
    let (_, rest) = source.split_once(&format!("const {name}:")).unwrap();
    let (_, rest) = rest.split_once("= [").unwrap();
    let (list, _) = rest.split_once(']').unwrap();
    list.split('"')
        .skip(1)
        .step_by(2)
        .map(str::to_owned)
        .collect()
}

/// The second word of each dump line that starts with `kind`, unquoted.
fn declared(core: &str, kind: &str) -> Vec<String> {
    core.lines()
        .filter(|line| line.starts_with(kind))
        .map(|line| line.split('"').nth(1).unwrap().to_owned())
        .collect()
}

#[test]
fn every_language_feature_has_a_case() {
    let source = std::fs::read_to_string(root().join("compiler/features.shiki")).unwrap();
    let (_, rest) = source.split_once("pub struct Language {").unwrap();
    let (body, _) = rest.split_once("\n}").unwrap();
    let fields: BTreeSet<_> = body
        .lines()
        .filter_map(|line| line.trim().strip_prefix("pub ")?.strip_suffix(": Bool,"))
        .collect();
    let cases: BTreeSet<_> = CASES.iter().map(|case| case.feature).collect();
    assert_eq!(fields, cases);
}

#[test]
fn a_feature_alone_adds_no_native_representation() {
    let shapes = std::fs::read_to_string(root().join("compiler/shapes.shiki")).unwrap();
    let tasks = strings(&shapes, "TASK_OPERATIONS");
    assert!(tasks.contains("Task.spawn"));
    // The full prelude takes seconds to check, so cases share the processors.
    compiler();
    std::thread::scope(|scope| {
        for lane in 0..4 {
            let tasks = &tasks;
            scope.spawn(move || {
                for case in CASES.iter().skip(lane).step_by(4) {
                    check(case, tasks);
                }
            });
        }
    });
}

fn check(case: &Case, tasks: &BTreeSet<String>) {
    let name = case.feature;
    let without = stage("lower", case.with, name);
    assert!(without.starts_with("! "), "{name} is not needed: {without}");
    let features = format!("{},{name}", case.with);
    let core = stage("lower", &features, name);
    assert!(core.starts_with("shiki-core "), "{name}: {core}");

    // Console is the only host service. The other operations are the
    // abstract ones of the feature itself.
    for operation in declared(&core, "effect ") {
        let allowed = operation.starts_with("Console.")
            || name == "cells" && operation.starts_with("$cell.")
            || name == "tasks" && tasks.contains(&operation);
        assert!(allowed, "{name} registers {operation}");
    }
    // Host handles are types of the Native host provider.
    for record in declared(&core, "record ") {
        assert!(
            !record.contains("@host::") || name == "tasks",
            "{name} declares {record}"
        );
    }
    let lower = core.to_lowercase();
    for native in ["$c.", "retain", "release", "header", "slot", "descriptor"] {
        assert!(!lower.contains(native), "{name} has {native}");
    }

    let module = stage("emit-wasmgc", &features, name);
    let Some(expected) = case.wasm else {
        assert!(
            module.starts_with("! ") && module.contains("wasm-gc does not support"),
            "{name}: {}",
            &module[..module.len().min(200)]
        );
        return;
    };
    assert!(module.starts_with("0061736d"), "{name}: {module}");
    // The host module offers the Console imports and no C ABI, so a
    // module that asked for anything else would not start.
    assert_eq!(run(&module), expected, "{name}");
}

fn run(module: &str) -> String {
    let host = root()
        .join("crates/shiki-cli/src/backend/wasmgc/host.mjs")
        .canonicalize()
        .unwrap();
    let script = r#"
        import { readFileSync } from "node:fs"
        import { pathToFileURL } from "node:url"
        const { run } = await import(pathToFileURL(process.argv[1]).href)
        const result = await run(Buffer.from(readFileSync(0, "utf8").trim(), "hex"), {
            jsStringBuiltins: "off",
            stdout: s => process.stdout.write(s),
            stderr: s => process.stderr.write(s),
        })
        if (!result.ok) { console.error(result); process.exitCode = 1 }
    "#;
    pipe(
        Command::new("node")
            .args(["--input-type=module", "-e", script])
            .arg(host),
        module.as_bytes(),
    )
}
