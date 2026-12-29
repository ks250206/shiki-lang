//! ADR 0367, Issue #637. The features of `compiler/features.shiki` one at a
//! time, on a target that is not Native.
//!
//! For each field of `Language` a program needs that field: without it the
//! lowering refuses the program, and with it alone the program lowers to Core
//! that has no host operation, no C function and none of the representation
//! that the Native backend adds. Where the WasmGC emitter already implements
//! the resulting Core, the module runs and prints the expected text.
//!
//! The same programs go through the package of WASI programs, which has its own
//! table of operations. The programs in `probes` need something of Native, so
//! every other target must refuse them, whatever language features it selects.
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
    case("closing", "coroutines", Some("[0, 1]\n0\n1\n2\n")),
    case("tasks", "coroutines", Some("42\n")),
    case("effect_rows", "", Some("n = 42\n")),
    case("console_handlers", "", Some("(1, \"in\\n\")\n<out>")),
    case("cells", "", Some("20\n")),
    case("operators", "", Some("-11\n22\n81\n")),
    case("members", "", Some("cattag\n7\n")),
    case("conversions", "", Some("5\n")),
    case("formatting", "", Some("<1,2>\n   +42| ab  \n")),
    case("collections", "", Some("true\n30\na\nb\nc\n12\n")),
    case("narrow_integers", "", Some("42\n")),
    case("records", "", Some("20\n8\n")),
    case("matching", "", Some("negative zero positive\n")),
    // `panic` itself needs no feature (#641). The Err payload needs `Never`.
    case("diverging", "", Some("42\n")),
    case("test_functions", "", Some("called\n")),
    case("codecs", "", Some("true\n")),
];

/// The opaque handles that `tasks` may declare. They are abstract: each target
/// supplies the scheduler behind them (#647).
const TASK_HANDLES: &[&str] = &[
    "@host::Atomic",
    "@host::Broadcast",
    "@host::BroadcastReceiver",
    "@host::Channel",
    "@host::Mutex",
    "@host::Semaphore",
    "@host::Watch",
];

/// Everything that a WASI program may perform besides `Console.print*`.
const WASI: &[&str] = &[
    "Cli.args",
    "Cli.exit",
    "Cli.read_frame",
    "Cli.stderr",
    "Cli.stdin",
    "Clock.monotonic_nanos",
    "Clock.now_millis",
    "Dns.resolve",
    "Env.get",
    "Env.list",
    "Fs.create_dir",
    "Fs.create_temp_dir",
    "Fs.exists",
    "Fs.list",
    "Fs.metadata",
    "Fs.read_text",
    "Fs.remove",
    "Fs.remove_temp",
    "Fs.rename",
    "Fs.write_text",
    "Http.body_close",
    "Http.body_flush",
    "Http.body_read",
    "Http.body_read_line",
    "Http.body_read_until",
    "Http.body_write",
    "Http.connect",
    "Http.disconnect",
    "Http.fetch",
    "Http.get",
    "Http.numeric",
    "Http.post",
    "Http.request",
    "Http.send",
    "Http.stream_abort",
    "Http.stream_finish",
    "Http.stream_respond",
    "Http.stream_send",
    "Http.stream_start",
    "Process.exit",
    "Process.spawn",
    "Random.bytes",
    "Tcp.chunks",
    "Tcp.close",
    "Tcp.connect",
    "Tcp.exchange",
    "Tcp.next",
    "Tcp.read",
    "Tcp.read_exact",
    "Tcp.recv",
    "Tcp.recv_binary",
    "Tcp.recv_text",
    "Tcp.send",
    "Tcp.send_binary",
    "Tcp.send_text",
    "Tcp.write",
    "Udp.bind",
    "Udp.close",
    "Udp.recv_from",
    "Udp.send_to",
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
            if let Some(stage) = std::env::var_os("SHIKI_TEST_STAGE2") {
                return (dir, stage.into());
            }
            let exe = dir.path().join("stage1.exe");
            stage1::build(&exe);
            (dir, exe)
        })
        .1
}

/// Whether the command succeeds, and its stdout or else its stderr.
fn output(command: &mut Command, input: &[u8]) -> (bool, String) {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(input).unwrap();
    let out = child.wait_with_output().unwrap();
    let ok = out.status.success();
    let text = if ok { out.stdout } else { out.stderr };
    (ok, String::from_utf8(text).unwrap())
}

fn pipe(command: &mut Command, input: &[u8]) -> String {
    let (ok, text) = output(command, input);
    assert!(ok, "{text}");
    text
}

/// A stage of main.shiki on one fixture with these features alone.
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

/// The name of the item that a dump line declares, unquoted. The type
/// parameters of a generic record or enum come first and are quoted as well:
/// `record a1 m0 [T0 "T" @synthetic] "@host::Channel" @synthetic`.
fn item(line: &str) -> &str {
    let (_, rest) = line.split_once(" m").unwrap_or(("", line));
    let rest = match rest.split_once(' ') {
        Some((_, generic)) if generic.starts_with('[') => generic.split_once("] ").unwrap().1,
        _ => rest,
    };
    rest.split('"').nth(1).unwrap()
}

/// The names in the dump lines that start with one of `kinds`.
fn declared<'a>(core: &'a str, kinds: &[&str]) -> Vec<&'a str> {
    core.lines()
        .filter(|line| kinds.iter().any(|kind| line.starts_with(kind)))
        .map(item)
        .collect()
}

#[test]
fn item_names_skip_type_parameters() {
    let core = r#"shiki-core v1 sources 1
effect e3 "$cell.get" @synthetic
record a0 m0 "main" @0:0..1
record a1 m0 [T0 "T" @synthetic] "@host::Channel" @synthetic
  field .0 "value" @synthetic: T0
enum a2 m1 [T0 "T" @synthetic, T1 "E" @synthetic] "Result" @synthetic
  variant #0 "Ok" @synthetic
"#;
    assert_eq!(declared(core, &["effect "]), ["$cell.get"]);
    assert_eq!(
        declared(core, &["record ", "enum "]),
        ["main", "@host::Channel", "Result"]
    );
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
    let own = |operation: &str| {
        operation.starts_with("Console.print")
            || operation == "Console.eprintln"
            || name == "console_handlers" && operation.starts_with("$console.")
            || name == "cells" && operation.starts_with("$cell.")
            || name == "tasks" && tasks.contains(operation)
    };
    for operation in declared(&core, &["effect "]) {
        assert!(own(operation), "{name} registers {operation}");
    }
    isolated(&core, name);

    // The package of WASI programs adds its own services and nothing else.
    let wasi = stage("lower-wasi", &features, name);
    assert!(wasi.starts_with("shiki-core "), "{name} for WASI: {wasi}");
    let operations = declared(&wasi, &["effect "]);
    for service in WASI {
        assert!(operations.contains(service), "{name} has no {service}");
    }
    for operation in operations {
        assert!(
            own(operation) || WASI.contains(&operation) || operation.starts_with("$wasi."), // ADR 0358
            "{name} registers {operation} for WASI"
        );
    }
    isolated(&wasi, name);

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
    assert_eq!(run(&module), expected, "{name}");
}

/// Core without the C ABI, the handles of the Native host provider and the
/// representation that the Native backend adds.
fn isolated(core: &str, name: &str) {
    for ty in declared(core, &["record ", "enum "]) {
        assert!(
            !ty.contains("@host::") || name == "tasks" && TASK_HANDLES.contains(&ty),
            "{name} declares {ty}"
        );
    }
    let lower = core.to_lowercase();
    for native in [
        "$c.",
        "shiki_emit",
        "retain",
        "release",
        "header",
        "slot",
        "descriptor",
    ] {
        assert!(!lower.contains(native), "{name} has {native}");
    }
}

/// Every field of `Language`, separated by commas.
fn all_features() -> String {
    CASES
        .iter()
        .map(|case| case.feature)
        .collect::<Vec<_>>()
        .join(",")
}

/// `emit-wasi` as `build --target wasm` calls it, which must fail.
fn refused_wasi(name: &str) -> String {
    let source = std::fs::read(fixture(name)).unwrap();
    let mut command = Command::new(compiler());
    let (ok, text) = output(
        command.args(["emit-wasi", "main.shiki", "--prelude"]),
        &source,
    );
    assert!(!ok, "{name} was emitted");
    text
}

#[test]
fn c_functions_stay_native() {
    // The second one is the bridge of the compiler, which is C as well.
    for (name, function) in [
        ("probes/c_call", "$c.negative"),
        ("probes/compiler_bridge", "$c.shiki_emit_v1"),
    ] {
        let native = stage("lower", "native", name);
        assert!(
            declared(&native, &["effect "]).contains(&function),
            "{name} is no probe: {native}"
        );
        for features in ["", "coroutines", &all_features()] {
            let core = stage("lower", features, name);
            assert!(core.starts_with("! SHK-B001 "), "{name}: {core}");
            let wasi = stage("lower-wasi", features, name);
            assert!(
                wasi.starts_with("! SHK-B001 ") && wasi.contains("extern C"),
                "{name} for WASI: {wasi}"
            );
        }
        // The emitter must not be the first to notice the function.
        let message = refused_wasi(name);
        assert!(!message.contains("shiki_emit"), "{name}: {message}");
        assert!(message.contains("extern C"), "{name}: {message}");
    }
}

#[test]
fn native_streams_stay_native() {
    let name = "probes/stream";
    let native = stage("lower", "native", name);
    assert!(declared(&native, &["effect "]).contains(&"Io.read_line"));
    assert!(declared(&native, &["record "]).contains(&"@host::Stdin"));
    for features in ["coroutines", &all_features()] {
        let core = stage("lower", features, name);
        assert!(
            core.starts_with("! SHK-B001 ") && core.contains("Io.stdin"),
            "{core}"
        );
    }
    // The streams of WASI are written in Shiki (ADR 0358), so none of their
    // operations reaches a host provider.
    let core = stage("lower-wasi", &all_features(), name);
    assert!(core.starts_with("shiki-core "), "{core}");
    let operations = declared(&core, &["effect "]);
    assert!(operations.iter().all(|x| !x.starts_with("Io.")), "{core}");
    assert!(operations.contains(&"$wasi.raw_fd_read"), "{core}");
}

#[test]
fn assertions_and_main_keep_their_portable_form() {
    let name = "probes/native_forms";
    // `slot_assertions` calls a helper of the full prelude. With `tasks`, every
    // target starts the frame of `main` on its executor (#638).
    let native = stage("lower", "native", name);
    assert!(native.contains("::assertion_message\""), "{native}");
    assert!(native.contains("main$poll\""), "{native}");
    let core = stage("lower", &all_features(), name);
    assert!(core.starts_with("shiki-core "), "{core}");
    assert!(!core.contains("assertion_message"), "{core}");
    assert!(core.contains("main$poll\""), "{core}");
}

/// The numbers in the first effect row of a dump line.
fn row(line: &str) -> BTreeSet<&str> {
    let (_, rest) = line.split_once("!{").unwrap();
    rest.split_once('}').unwrap().0.split(", ").collect()
}

#[test]
fn fields_of_wasi_records_use_the_final_operation_numbers() {
    // Lowering verifies the program, so a stale row is already an error.
    // `Clock` needs no feature: WASI alone has the second operation.
    for (name, features, operations) in [
        (
            "probes/cell_field",
            "cells",
            ["$cell.get", "$cell.set", "$cell.take"].as_slice(),
        ),
        (
            "probes/clock_field",
            "",
            &["Clock.monotonic_nanos", "Clock.now_millis"],
        ),
    ] {
        let core = stage("lower-wasi", features, name);
        assert!(core.starts_with("shiki-core "), "{name}: {core}");
        let expected: BTreeSet<_> = core
            .lines()
            .filter(|line| line.starts_with("effect ") && operations.contains(&item(line)))
            .map(|line| line.split(' ').nth(1).unwrap())
            .collect();
        assert_eq!(expected.len(), operations.len(), "{core}");
        let field = core
            .lines()
            .find(|line| line.starts_with("  field .0 \"next\""))
            .unwrap();
        assert_eq!(row(field), expected, "{field}");
    }
    // The production route of `build --target wasm`.
    let source = std::fs::read(fixture("probes/clock_field")).unwrap();
    let module = pipe(Command::new(compiler()).arg("emit-wasi"), &source);
    assert!(module.starts_with("0061736d"), "{module}");
}

/// Run a module on a host that offers the Console imports alone. `host.mjs`
/// grants JSON, regular expressions and cryptography unless told otherwise.
fn run(module: &str) -> String {
    let host = root()
        .join("crates/shiki-cli/src/backend/wasmgc/host.mjs")
        .canonicalize()
        .unwrap();
    let script = r#"
        import { readFileSync } from "node:fs"
        import { pathToFileURL } from "node:url"
        const { run } = await import(pathToFileURL(process.argv[1]).href)
        const bytes = Buffer.from(readFileSync(0, "utf8").trim(), "hex")
        const foreign = WebAssembly.Module.imports(new WebAssembly.Module(bytes)).filter(i => i.module !== "shiki:host")
        if (foreign.length) throw new Error("imports " + JSON.stringify(foreign))
        const result = await run(bytes, {
            jsStringBuiltins: "off",
            permissions: { json: false, regex: false, crypto: false },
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
