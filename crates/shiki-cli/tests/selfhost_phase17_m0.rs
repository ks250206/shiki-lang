//! Phase 17.1a M0 regression and differential tests (ADR 0389, #718):
//! - Differential parity for the 5 Stage 2 diagnostics (`SHK-T014`, `SHK-T015`,
//!   `SHK-T016`, `SHK-H001`, `SHK-N003`)
//! - Two-stage package-wide `requires_stage2` detection (single-file `const N`,
//!   imports, macro expansion, import cache persistence)
//! - Routing `requires_stage2` `shiki run` through Core and tests through the native dispatcher
//! - Fail-closed conflict & routing guarantees (`requires_stage2 && requires_host`,
//!   `--pipeline legacy`, `--policy`, trace, `--timeout-ms`, host-only `test`
//!   options before running any test, unmigrated subcommands
//!   `debug`/`profile`/`fuzz`, Stage 0-only build).
//!   (`lint`/`doc` migrated in ADR 0407, and `inspect`/`patch`/`mcp` transitioned to Stage 2 `analysis` API in ADR 0408 / #735;
//!   covered in `tests/selfhost_phase17_subcommands.rs`).
#![cfg(not(target_family = "wasm"))]

#[path = "selfhost/frontend.rs"]
mod frontend;

use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
};

fn stage2_bin() -> Option<Option<PathBuf>> {
    if cfg!(shiki_embedded_stage2) {
        Some(None)
    } else {
        std::env::var_os("SHIKI_TEST_STAGE2")
            .or_else(|| std::env::var_os("SHIKI_STAGE2_BIN"))
            .map(|s| Some(fs::canonicalize(s).expect("Stage 2 binary path")))
    }
}

fn shiki_cmd(dir: &Path, stage2: Option<&Path>) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_shiki"));
    cmd.current_dir(dir)
        .env("SHIKI_CACHE_DIR", dir.join("cache"));
    for name in [
        "SHIKI_NO_CACHE",
        "SHIKI_FRONTEND",
        "SHIKI_PIPELINE",
        "SHIKI_PIPELINE_TRACE",
        "SHIKI_STAGE2_BIN",
        "SHIKI_TEST_EMITTER",
        "SHIKI_STAGE2_HANDOFF",
        "SHIKI_TEST_FORCE_LEGACY_FALLBACK",
    ] {
        cmd.env_remove(name);
    }
    if let Some(bin) = stage2 {
        cmd.env("SHIKI_STAGE2_BIN", bin);
    }
    cmd
}

fn run_stage2(dir: &Path, stage: &Option<PathBuf>, args: &[&str]) -> Output {
    shiki_cmd(dir, stage.as_deref())
        .args(args)
        .output()
        .unwrap()
}

fn run_stage0(dir: &Path, args: &[&str]) -> Output {
    let mut cmd = shiki_cmd(dir, None);
    cmd.env("SHIKI_FRONTEND", "stage0").args(args);
    cmd.output().unwrap()
}

fn parse_first_json(stderr: &str) -> Value {
    let line = stderr
        .lines()
        .find(|l| l.trim_start().starts_with('{'))
        .unwrap_or_else(|| panic!("expected JSON diagnostic, got:\n{stderr}"));
    serde_json::from_str(line).unwrap_or_else(|e| panic!("invalid JSON {e}: {line}"))
}

const DYN_GENERIC_RUN: &str = r#"trait Base[T] { fn base(self: Self, v: T) -> T }
trait Show[T]: Base[T] { fn show(self: Self) -> T }
struct Boxed { n: Int }
impl Base[Int] for Boxed { fn base(self: Self, v: Int) -> Int { self.n + v } }
impl Show[Int] for Boxed { fn show(self: Self) -> Int { self.n } }
fn up(s: dyn Show[Int]) -> dyn Base[Int] { s }
fn main() effects { Console } {
  let d: dyn Show[Int] = Boxed { n: 35 }
  println(up(d).base(7))
}
"#;

const DYN_GENERIC_LIB: &str = r#"module dynlib
pub trait Base[T] { fn base(self: Self, v: T) -> T }
pub trait Show[T]: Base[T] { fn show(self: Self) -> T }
pub struct Boxed { pub n: Int }
impl Base[Int] for Boxed { fn base(self: Self, v: Int) -> Int { self.n + v } }
impl Show[Int] for Boxed { fn show(self: Self) -> Int { self.n } }
pub fn compute(n: Int) -> Int {
  let d: dyn Show[Int] = Boxed { n }
  let b: dyn Base[Int] = d
  b.base(7)
}
"#;

#[test]
fn differential_five_diagnostics_match_stage0_and_stage2() {
    let Some(stage) = stage2_bin() else {
        eprintln!("skipping Stage 2 differential test (no Stage 2 binary)");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let cases: &[(&str, &str, &str)] = &[
        // SHK-T014: @no_alloc
        (
            "t014_direct_string",
            "@no_alloc\nfn f() -> String { \"alloc\" }\nfn main() {}\n",
            "SHK-T014",
        ),
        (
            "t014_transitive_chain",
            "fn leaf(n: Int) -> String { n.to_string() }\nfn middle(n: Int) -> String { leaf(n) }\n@no_alloc\nfn top(n: Int) -> Int { let _ = middle(n); 1 }\nfn main() {}\n",
            "SHK-T014",
        ),
        (
            "t014_missing_impl_attr",
            "trait Fast { @no_alloc fn run(self: Self) -> Int }\nstruct S {}\nimpl Fast for S { fn run(self: Self) -> Int { 1 } }\nfn main() {}\n",
            "SHK-T014",
        ),
        (
            "t014_valid_scalar_view",
            "@no_alloc\nfn ok(local s: StrView) -> Int { s.trim().len() + 1 }\nfn main() {}\n",
            "OK",
        ),
        // SHK-T015: discarded pure values
        (
            "t015_discard_push_mut",
            "fn f() {\n  let mut xs = [1]\n  xs.push(2)\n  ()\n}\nfn main() {}\n",
            "SHK-T015",
        ),
        (
            "t015_discard_push_immut",
            "fn f() {\n  let xs = [1]\n  xs.push(2)\n  ()\n}\nfn main() {}\n",
            "SHK-T015",
        ),
        (
            "t015_discard_arithmetic",
            "fn f(a: Int, b: Int) {\n  a + b\n  ()\n}\nfn main() {}\n",
            "SHK-T015",
        ),
        (
            "t015_discard_push_with_try_arg",
            "fn one() -> Result[Int, String] { Ok(1) }\nfn f() -> Result[Unit, String] {\n  let mut xs = [0]\n  xs.push(one()?)\n  Ok(())\n}\nfn main() {}\n",
            "SHK-T015",
        ),
        (
            "t015_valid_let_discard_and_effect",
            "fn f() effects { Console } {\n  let xs = [1]\n  let _ = xs.push(2)\n  println(\"ok\")\n}\nfn main() {}\n",
            "OK",
        ),
        (
            "t015_valid_console_capture",
            "fn report() effects { Console } { println(\"hi\") }\nfn main() {\n  Console.capture(report)\n  ()\n}\n",
            "OK",
        ),
        // SHK-T016: local non-escape
        (
            "t016_return_local_param",
            "fn leak(local v: StrView) -> StrView { v }\nfn main() {}\n",
            "SHK-T016",
        ),
        (
            "t016_escape_let_local_block",
            "fn f(s: String) -> Int {\n  let escaped = {\n    let local v = s.as_view()\n    v\n  }\n  escaped.len()\n}\nfn main() {}\n",
            "SHK-T016",
        ),
        (
            "t016_store_in_non_local",
            "fn f(s: String, local v: StrView) -> Int {\n  let mut out = s.as_view()\n  out = v\n  out.len()\n}\nfn main() {}\n",
            "SHK-T016",
        ),
        (
            "t016_pass_to_non_local_param",
            "fn keep(v: StrView) -> Int { v.len() }\nfn f(local v: StrView) -> Int { keep(v) }\nfn main() {}\n",
            "SHK-T016",
        ),
        (
            "t016_async_local_param",
            "async fn bad(local v: StrView) -> Int effects { Async } { v.len() }\nfn main() {}\n",
            "SHK-T016",
        ),
        (
            "t016_handle_captures_local",
            "effect Ask() -> StrView\nfn use_ask() -> StrView effects { Ask } { Ask() }\nfn leak(local v: StrView) -> StrView {\n  Ask.handle(use_ask, fn() -> StrView { v })\n}\nfn main() {}\n",
            "SHK-T016",
        ),
        (
            "t016_valid_local_view",
            "fn ok(local v: StrView) -> Int { v.trim().len() }\nfn main() {}\n",
            "OK",
        ),
        // SHK-H001: typed holes
        (
            "h001_int_hole",
            "fn f() -> Int { ?answer }\nfn main() {}\n",
            "SHK-H001",
        ),
        (
            "h001_string_hole",
            "fn f(x: String) -> String { ?missing }\nfn main() {}\n",
            "SHK-H001",
        ),
        // SHK-N003: lowercase enum variant
        (
            "n003_lowercase_variant",
            "enum Color { red, Blue }\nfn main() {}\n",
            "SHK-N003",
        ),
    ];

    for (name, source, expected) in cases {
        let file = dir.path().join(format!("{name}.shiki"));
        fs::write(&file, source).unwrap();
        let arg = file.file_name().unwrap().to_str().unwrap();
        let s0 = run_stage0(dir.path(), &["check", "--format=json", arg]);
        let s2 = run_stage2(dir.path(), &stage, &["check", "--format=json", arg]);
        if *expected == "OK" {
            assert!(
                s0.status.success(),
                "{name}: stage0 failed: {}",
                String::from_utf8_lossy(&s0.stderr)
            );
            assert!(
                s2.status.success(),
                "{name}: stage2 failed: {}",
                String::from_utf8_lossy(&s2.stderr)
            );
            continue;
        }
        assert!(!s0.status.success(), "{name}: stage0 unexpectedly passed");
        assert!(!s2.status.success(), "{name}: stage2 unexpectedly passed");
        let j0 = parse_first_json(&String::from_utf8_lossy(&s0.stderr));
        let j2 = parse_first_json(&String::from_utf8_lossy(&s2.stderr));
        assert_eq!(j0["code"], *expected, "{name}: stage0 {j0}");
        assert_eq!(j2["code"], *expected, "{name}: stage2 {j2}");
        assert_eq!(
            j2["span"]["startByte"], j0["span"]["startByte"],
            "{name}: startByte mismatch\nstage0: {j0}\nstage2: {j2}"
        );
        assert_eq!(
            j2["span"]["endByte"], j0["span"]["endByte"],
            "{name}: endByte mismatch\nstage0: {j0}\nstage2: {j2}"
        );
        assert_eq!(
            j2["message"], j0["message"],
            "{name}: message mismatch\nstage0: {j0}\nstage2: {j2}"
        );
    }
}

#[test]
fn requires_stage2_run_and_test_execute_without_stage0() {
    let Some(stage) = stage2_bin() else {
        eprintln!("skipping Stage 2 execute_core test (no Stage 2 binary)");
        return;
    };
    let dir = tempfile::tempdir().unwrap();

    // 1. Single-file `requires_stage2` `shiki run` -> executes via Stage 2.
    fs::write(dir.path().join("main.shiki"), DYN_GENERIC_RUN).unwrap();
    let out = run_stage2(dir.path(), &stage, &["run", "main.shiki"]);
    assert!(
        out.status.success(),
        "run failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&out.stdout), "42\n");

    // 2. Imported module requires Stage 2; verify cold and warm import cache both work.
    fs::write(dir.path().join("dynlib.shiki"), DYN_GENERIC_LIB).unwrap();
    fs::write(
        dir.path().join("app.shiki"),
        "import dynlib\nfn main() effects { Console } { println(dynlib.compute(35)) }\n",
    )
    .unwrap();
    for pass in ["cold", "warm"] {
        let out = run_stage2(dir.path(), &stage, &["run", "app.shiki"]);
        assert!(
            out.status.success(),
            "{pass} run failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(String::from_utf8_lossy(&out.stdout), "42\n", "{pass}");
    }

    // 3. `shiki test` on `requires_stage2` package uses the dispatcher (passing + failing).
    fs::write(
        dir.path().join("test_ok.shiki"),
        "import dynlib\n@test\nfn check_dyn() { assert dynlib.compute(35) == 42 }\n",
    )
    .unwrap();
    let out = run_stage2(
        dir.path(),
        &stage,
        &["test", "--format=json", "test_ok.shiki"],
    );
    assert!(
        out.status.success(),
        "test_ok failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let report = parse_first_json(&String::from_utf8_lossy(&out.stdout));
    assert_eq!(report["passed"], 1, "{report}");

    fs::write(
        dir.path().join("test_fail.shiki"),
        "import dynlib\n@test\nfn bad_dyn() { assert dynlib.compute(35) == 99 }\n",
    )
    .unwrap();
    let out = run_stage2(
        dir.path(),
        &stage,
        &["test", "--format=json", "test_fail.shiki"],
    );
    assert!(!out.status.success(), "test_fail should fail");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("SHK-R003"), "{stderr}");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("\"failed\":1"), "{stdout}");
}

#[test]
fn requires_stage2_single_file_const_generic_and_macro_expansion_never_fallback() {
    let Some(stage) = stage2_bin() else {
        eprintln!("skipping Stage 2 const/macro test (no Stage 2 binary)");
        return;
    };
    let dir = tempfile::tempdir().unwrap();

    // A1 `const N` in expression body parses under Stage 0, so Stage A must NOT
    // bypass Stage 2 and `--pipeline legacy` must be refused with SHK-B001!
    fs::write(
        dir.path().join("const_val.shiki"),
        "fn len[const N: Nat](v: Vector[Int, N]) -> Int { N }\nfn main() {}\n",
    )
    .unwrap();
    let legacy = run_stage2(
        dir.path(),
        &stage,
        &["run", "--pipeline", "legacy", "const_val.shiki"],
    );
    assert!(!legacy.status.success());
    let stderr = String::from_utf8_lossy(&legacy.stderr);
    assert!(
        stderr.contains("SHK-B001") && stderr.contains("const generic value expression"),
        "expected SHK-B001 refusal for const N in body, got: {stderr}"
    );

    // Macro-expanded `requires_stage2` expression from an imported module!
    fs::write(
        dir.path().join("genmac.shiki"),
        "module genmac\npub macro pass_through(x: Int) -> Int { x }\n",
    )
    .unwrap();
    fs::write(
        dir.path().join("use_mac.shiki"),
        "import genmac\nfn get_n[const N: Nat](v: Vector[Int, N]) -> Int { genmac.pass_through!(N) }\nfn main() {}\n",
    )
    .unwrap();
    let legacy_mac = run_stage2(
        dir.path(),
        &stage,
        &["run", "--pipeline", "legacy", "use_mac.shiki"],
    );
    assert!(!legacy_mac.status.success());
    let stderr = String::from_utf8_lossy(&legacy_mac.stderr);
    assert!(
        stderr.contains("SHK-B001") && stderr.contains("const generic value expression"),
        "expected macro-expanded requires_stage2 detection, got: {stderr}"
    );
}

#[test]
fn requires_stage2_conflict_and_fail_closed_routing() {
    let Some(stage) = stage2_bin() else {
        eprintln!("skipping Stage 2 conflict/routing test (no Stage 2 binary)");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("dynlib.shiki"), DYN_GENERIC_LIB).unwrap();
    fs::write(
        dir.path().join("main.shiki"),
        "import dynlib\nfn main() effects { Console } { println(dynlib.compute(35)) }\n",
    )
    .unwrap();
    let policy = dir.path().join("policy.json");
    fs::write(&policy, r#"{"clock":false}"#).unwrap();

    // 1. `requires_stage2 && requires_host` conflict (`dyn Generic[Int]` + `generator fn`)
    fs::write(
        dir.path().join("conflict.shiki"),
        "import dynlib\ngenerator fn nums() -> Iterator[Int] { yield dynlib.compute(1) }\nfn main() {}\n",
    )
    .unwrap();
    for args in [
        &["run", "conflict.shiki"][..],
        &["test", "conflict.shiki"][..],
    ] {
        let out = run_stage2(dir.path(), &stage, args);
        assert!(!out.status.success(), "{args:?} must fail on conflict");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("SHK-B001") && stderr.contains("host-only"),
            "{args:?}: expected explicit conflict diagnostic, got: {stderr}"
        );
    }

    // 2. `--pipeline legacy` with mandatory `SHIKI_PIPELINE_TRACE` verification
    let trace = dir.path().join("trace.jsonl");
    let mut cmd = shiki_cmd(dir.path(), stage.as_deref());
    cmd.env("SHIKI_PIPELINE_TRACE", &trace)
        .args(["run", "--pipeline", "legacy", "main.shiki"]);
    let out = cmd.output().unwrap();
    assert!(!out.status.success(), "--pipeline legacy must fail");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("SHK-B001") && stderr.contains("--pipeline legacy"),
        "{stderr}"
    );
    assert!(
        trace.exists(),
        "SHIKI_PIPELINE_TRACE file must be written on legacy refusal"
    );
    let trace_text = fs::read_to_string(&trace).unwrap();
    let row: Value = serde_json::from_str(
        trace_text
            .lines()
            .next()
            .expect("SHIKI_PIPELINE_TRACE must contain at least one JSON line"),
    )
    .unwrap();
    assert_eq!(row["command"], "run", "{row}");
    assert_eq!(row["requestedPipeline"], "legacy", "{row}");
    assert_eq!(row["actualRoute"], "unsupported", "{row}");
    assert_eq!(row["reason"], "legacy_pipeline_unsupported", "{row}");

    // 3. `--policy` on default interpreter `run` executes the same Core, and
    // must NOT fall back to Stage 0 (ADR 0465).
    let trace = dir.path().join("policy.jsonl");
    let mut cmd = shiki_cmd(dir.path(), stage.as_deref());
    cmd.env("SHIKI_PIPELINE_TRACE", &trace)
        .args(["run", "--policy", "policy.json", "main.shiki"]);
    let out = cmd.output().unwrap();
    assert!(out.status.success(), "{out:?}");
    assert_eq!(String::from_utf8_lossy(&out.stdout), "42\n");
    let row: Value = serde_json::from_slice(&fs::read(&trace).unwrap()).unwrap();
    assert_eq!(row["actualRoute"], "core", "{row}");

    // An invalid policy stops the program before it runs.
    fs::write(dir.path().join("broken.json"), "{").unwrap();
    for name in ["broken.json", "absent.json"] {
        let out = run_stage2(dir.path(), &stage, &["run", "--policy", name, "main.shiki"]);
        assert!(!out.status.success() && out.stdout.is_empty(), "{out:?}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains("SHK-I005"), "{name}: {stderr}");
    }

    // A policy grants nothing that Core execution cannot perform.
    fs::write(dir.path().join("input.txt"), "secret").unwrap();
    fs::write(
        dir.path().join("files.json"),
        r#"{"files":{"root":".","allow":["read"]}}"#,
    )
    .unwrap();
    fs::write(
        dir.path().join("reads.shiki"),
        "import dynlib\nasync fn main() effects { Async, Console, FileSystem } {\n  println(dynlib.compute(35))\n  println(await Fs.read_text(\"input.txt\"))\n}\n",
    )
    .unwrap();
    let out = run_stage2(
        dir.path(),
        &stage,
        &["run", "--policy", "files.json", "reads.shiki"],
    );
    assert!(!out.status.success() && out.stdout.is_empty(), "{out:?}");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("SHK-B001") && stderr.contains("--target native"),
        "{stderr}"
    );

    // 4. `--timeout-ms` on `run` must NOT fall back to Stage 0
    let out = run_stage2(
        dir.path(),
        &stage,
        &["run", "--timeout-ms", "1000", "main.shiki"],
    );
    assert!(!out.status.success(), "--timeout-ms on run must fail");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("SHK-B001") && stderr.contains("--timeout-ms"),
        "{stderr}"
    );

    // 5. `SHIKI_TEST_FORCE_LEGACY_FALLBACK=1` must NOT fall back to Stage 0
    let mut cmd = shiki_cmd(dir.path(), stage.as_deref());
    cmd.env("SHIKI_TEST_FORCE_LEGACY_FALLBACK", "1")
        .args(["run", "main.shiki"]);
    let out = cmd.output().unwrap();
    assert!(
        !out.status.success(),
        "SHIKI_TEST_FORCE_LEGACY_FALLBACK must fail on requires_stage2"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("SHK-B001"), "{stderr}");
}

#[test]
fn requires_stage2_test_host_only_options_stop_before_running_any_test() {
    let Some(stage) = stage2_bin() else {
        eprintln!("skipping Stage 2 host-only test flags check (no Stage 2 binary)");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("dynlib.shiki"), DYN_GENERIC_LIB).unwrap();
    // If any test ever ran, it would assert false and fail with SHK-R003 / print stdout.
    fs::write(
        dir.path().join("suite.shiki"),
        "import dynlib\n@test\nfn must_not_run() effects { Console } {\n  println(\"SENTINEL_RAN\")\n  assert dynlib.compute(35) == 0\n}\n",
    )
    .unwrap();

    let cases: &[(&[&str], &str)] = &[
        (
            &["test", "--coverage-lcov", "cov.info", "suite.shiki"],
            "--coverage-lcov",
        ),
        (&["test", "--target", "jit", "suite.shiki"], "--target jit"),
    ];
    for (args, expected_flag) in cases {
        let out = run_stage2(dir.path(), &stage, args);
        assert!(!out.status.success(), "{args:?} must fail");
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            !stdout.contains("SENTINEL_RAN") && !stderr.contains("SHK-R003"),
            "{args:?} ran a test before stopping!\nstdout: {stdout}\nstderr: {stderr}"
        );
        assert!(
            stderr.contains("SHK-B001") && stderr.contains(expected_flag),
            "{args:?}: expected SHK-B001 naming '{expected_flag}', got: {stderr}"
        );
    }
    assert!(!dir.path().join("report.xml").exists());
    assert!(!dir.path().join("cov.info").exists());

    // Fixtures now execute, while ignored cases are listed and skipped.
    let dyn_prefix = "trait Show[T] { fn show(self: Self) -> T }\nstruct Boxed { n: Int }\nimpl Show[Int] for Boxed { fn show(self: Self) -> Int { self.n } }\nfn use_dyn(s: dyn Show[Int]) -> Int { s.show() }\n";
    let attr_cases: &[(&str, &str, &str)] = &[
        (
            "same_file_before_each.shiki",
            "@before_each\nfn setup() -> Int { 35 }\n@test\nfn t(n: Int) { let d: dyn Show[Int] = Boxed { n }; assert use_dyn(d) == 0 }\n",
            "@before_each",
        ),
        (
            "same_file_after_each.shiki",
            "@after_each\nfn cleanup() {}\n@test\nfn t() { let d: dyn Show[Int] = Boxed { n: 35 }; assert use_dyn(d) == 0 }\n",
            "@after_each",
        ),
        (
            "same_file_test_arg.shiki",
            "@test(ignore)\nfn t() { let d: dyn Show[Int] = Boxed { n: 35 }; assert use_dyn(d) == 0 }\n",
            "@test(...)",
        ),
    ];
    for (file, body, expected_attr) in attr_cases {
        fs::write(dir.path().join(file), format!("{dyn_prefix}{body}")).unwrap();
        let out = run_stage2(dir.path(), &stage, &["test", file]);
        let stderr = String::from_utf8_lossy(&out.stderr);
        if *expected_attr == "@test(...)" {
            assert!(
                out.status.success() && stderr.contains("1 skipped"),
                "{stderr}"
            );
        } else {
            assert!(
                !out.status.success() && stderr.contains("SHK-R003"),
                "{stderr}"
            );
        }
    }
}

#[test]
fn requires_stage2_unmigrated_subcommands_fail_closed() {
    let Some(stage) = stage2_bin() else {
        eprintln!("skipping Stage 2 unmigrated subcommands test (no Stage 2 binary)");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("dynlib.shiki"), DYN_GENERIC_LIB).unwrap();
    fs::write(
        dir.path().join("main.shiki"),
        "import dynlib\nfn main() effects { Console } { println(dynlib.compute(35)) }\n",
    )
    .unwrap();
    // `inspect`, `patch`, and `mcp` migrated to Stage 2 `analysis` API in ADR 0408 (#735);
    // remaining unmigrated subcommands (`debug`, `profile`, `fuzz`) stay fail-closed.
    for (cmd_name, args) in [
        ("debug", &["debug", "main.shiki"][..]),
        ("profile", &["profile", "main.shiki"][..]),
        ("fuzz", &["fuzz", "main.shiki"][..]),
    ] {
        let out = run_stage2(dir.path(), &stage, args);
        assert!(
            !out.status.success(),
            "unmigrated command {cmd_name} unexpectedly succeeded on requires_stage2 package"
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("SHK-B001") && stderr.contains("Stage 2"),
            "{cmd_name}: expected SHK-B001 Stage 2 unsupported diagnostic, got: {stderr}"
        );
    }

    // #733 (ADR 0407): `shiki lint` and `shiki doc` are migrated to Stage 2 and
    // succeed cleanly on `requires_stage2` packages (no SHK-B001 rejection).
    let lint_out = run_stage2(dir.path(), &stage, &["lint", "main.shiki"]);
    assert!(
        lint_out.status.success(),
        "migrated `shiki lint` failed on requires_stage2 package:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&lint_out.stdout),
        String::from_utf8_lossy(&lint_out.stderr)
    );
    let doc_out = run_stage2(
        dir.path(),
        &stage,
        &["doc", "--format=json", "dynlib.shiki"],
    );
    assert!(
        doc_out.status.success(),
        "migrated `shiki doc` failed on requires_stage2 package:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&doc_out.stdout),
        String::from_utf8_lossy(&doc_out.stderr)
    );

    // `mcp` over JSON-RPC stdio (`shiki_inspect` and `shiki_patch`)
    let mut child = shiki_cmd(dir.path(), stage.as_deref())
        .args(["mcp", "--stdio"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    {
        let stdin = child.stdin.as_mut().unwrap();
        writeln!(
            stdin,
            r#"{{"jsonrpc":"2.0","id":1,"method":"initialize","params":{{}}}}"#
        )
        .unwrap();
        let req = serde_json::json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": "shiki_inspect",
                "arguments": {
                    "source": "import dynlib\nfn f() -> Int { dynlib.compute(1) }\n",
                    "modules": { "dynlib": DYN_GENERIC_LIB }
                }
            }
        });
        writeln!(stdin, "{req}").unwrap();
    }
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "{out:?}");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let reply_line = stdout.lines().nth(1).unwrap_or("");
    let reply: Value = serde_json::from_str(reply_line).unwrap();
    assert!(reply["error"].is_null(), "{reply}");
    assert_ne!(reply["result"]["isError"], true, "{reply}");
    assert!(reply["result"]["content"].is_array(), "{reply}");
}

#[test]
fn stage0_only_build_guides_user_to_distributed_stage2_cli() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("dynlib.shiki"), DYN_GENERIC_LIB).unwrap();
    fs::write(
        dir.path().join("uses_dep.shiki"),
        "import dynlib\nfn main() effects { Console } { println(dynlib.compute(35)) }\n",
    )
    .unwrap();
    fs::write(
        dir.path().join("const_body.shiki"),
        "fn len[const N: Nat](v: Vector[Int, N]) -> Int { N }\nfn main() {}\n",
    )
    .unwrap();
    fs::write(
        dir.path().join("linear_decl.shiki"),
        "linear struct Token { id: Int }\nfn main() {}\n",
    )
    .unwrap();

    for file in ["uses_dep.shiki", "const_body.shiki", "linear_decl.shiki"] {
        let out = run_stage0(dir.path(), &["check", file]);
        assert!(!out.status.success(), "{file} should fail on Stage 0");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("SHK-B002") && stderr.contains("distributed Shiki CLI"),
            "{file}: expected SHK-B002 distributed CLI guidance, got: {stderr}"
        );
    }
}

/// The Stage 0 route of a source tree rewrites `f"..."` with the source
/// emitter, and the parser of a selected Stage 0 reports the other forms
/// (ADR 0359). The guidance above must not come before either.
#[test]
fn stage0_guidance_leaves_other_syntax_to_the_stage0_route() {
    let dir = tempfile::tempdir().unwrap();
    let write = |name: &str, text: &str| fs::write(dir.path().join(name), text).unwrap();
    let text = "fn main() effects { Console } { let n = 41\n  println(f\"n={n + 1}\") }\n";
    write("text.shiki", text);
    write(
        "linear.shiki",
        &format!("linear struct Token {{ id: Int }}\n{text}"),
    );
    write(
        "spread.shiki",
        "fn main() { let xs = [1]\n  let _ = [0, ..xs] }\n",
    );
    for (selected, spread) in [(false, "SHK-B002"), (true, "SHK-P001")] {
        // Without a selection, a CLI with an embedded Stage 2 has no Stage 0
        // route: it runs all of these.
        if !selected && cfg!(shiki_embedded_stage2) {
            continue;
        }
        let run = |file: &str| {
            let args = ["run", "--target", "interpreter", file];
            if selected {
                run_stage0(dir.path(), &args)
            } else {
                shiki_cmd(dir.path(), None).args(args).output().unwrap()
            }
        };
        let out = run("text.shiki");
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(String::from_utf8_lossy(&out.stdout), "n=42\n");
        for (file, code) in [("linear.shiki", "SHK-B002"), ("spread.shiki", spread)] {
            let out = run(file);
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert!(
                !out.status.success() && stderr.contains(code),
                "{file}: {stderr}"
            );
        }
    }
}

/// The frozen parser stops at an interpolation, so the features that need an
/// AST are only visible in the source that the emitter rewrote.
#[test]
fn stage0_guidance_sees_features_behind_an_interpolation() {
    let dir = tempfile::tempdir().unwrap();
    let write = |name: &str, text: &str| fs::write(dir.path().join(name), text).unwrap();
    let main = "fn main() effects { Console } { let n = 41\n  println(f\"n={n + 1}\") }\n";
    let value = "const generic value expression";
    let bound = "generic trait bound";
    write(
        "value.shiki",
        &format!("fn len[const N: Nat](v: Vector[Int, N]) -> Int {{ N }}\n{main}"),
    );
    // The only use of the value is inside the interpolation.
    write(
        "inside.shiki",
        "fn show[const N: Nat](v: Vector[Int, N]) -> String { f\"{N}\" }\nfn main() {}\n",
    );
    write(
        "bound.shiki",
        &format!(
            "trait Conv[T] {{ fn conv(self: Self) -> T }}\nfn convert[T, X: Conv[T]](x: X) -> T {{ x.conv() }}\n{main}"
        ),
    );
    write(
        "imports.shiki",
        &format!("import value\nfn twice(n: Int) -> Int {{ n * 2 }}\n{main}"),
    );
    // Edition 2026 forms beside an interpolation stay on Stage 0.
    write(
        "plain.shiki",
        &format!("fn add[T: Add[T, Output = T]](a: T, b: T) -> T {{ a + b }}\n{main}"),
    );
    let check = &["check"][..];
    let run = &["run", "--target", "interpreter"][..];
    // The expected output or the reason of the refusal.
    let mut cases = vec![
        (Some("flag"), check, "value.shiki", Err(value)),
        (Some("flag"), check, "inside.shiki", Err(value)),
        (Some("flag"), check, "imports.shiki", Err(value)),
        (Some("flag"), run, "bound.shiki", Err(bound)),
        (Some("flag"), run, "plain.shiki", Ok("n=42\n")),
        (Some("variable"), run, "value.shiki", Err(value)),
        (Some("variable"), check, "bound.shiki", Err(bound)),
    ];
    if !cfg!(shiki_embedded_stage2) {
        cases.extend([
            (None, run, "value.shiki", Err(value)),
            (None, check, "inside.shiki", Err(value)),
            (None, check, "bound.shiki", Err(bound)),
            (None, run, "plain.shiki", Ok("n=42\n")),
        ]);
    }
    let one = |(selection, command, file, expected): &(_, &[&str], &str, Result<&str, &str>)| {
        let mut cmd = shiki_cmd(dir.path(), None);
        cmd.args(*command);
        match selection {
            Some("flag") => drop(cmd.args(["--frontend", "stage0"])),
            Some(_) => drop(cmd.env("SHIKI_FRONTEND", "stage0")),
            None => (),
        }
        let out = cmd.arg(file).output().unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        let fine = match expected {
            Ok(text) => out.status.success() && stdout == *text,
            Err(reason) => {
                !out.status.success()
                    && stdout.is_empty()
                    && stderr.contains("SHK-B002")
                    && stderr.contains(reason)
            }
        };
        assert!(fine, "{selection:?} {command:?} {file}: {stdout}{stderr}");
    };
    // The emitter of a source tree interprets the compiler: seconds each.
    for cases in cases.chunks(4) {
        std::thread::scope(|s| {
            for case in cases {
                s.spawn(|| one(case));
            }
        });
    }
}

#[test]
fn generic_trait_bounds_alignment_and_operator_bound_exclusion() {
    let Some(stage) = stage2_bin() else {
        eprintln!("skipping Stage 2 generic trait bound test (no Stage 2 binary)");
        return;
    };
    let dir = tempfile::tempdir().unwrap();

    // Established Edition 2026 operator bound `T: Add[T, Output = T]` must NOT
    // be classified as `requires_stage2` (runs cleanly even under `--pipeline legacy`).
    fs::write(
        dir.path().join("op_bound.shiki"),
        "fn add_twice[T: Add[T, Output = T]](a: T, b: T) -> T { a + b }\nfn main() effects { Console } { println(add_twice(20, 22)) }\n",
    )
    .unwrap();
    let ok = run_stage2(
        dir.path(),
        &stage,
        &["run", "--pipeline", "legacy", "op_bound.shiki"],
    );
    assert!(
        ok.status.success(),
        "Edition 2026 operator bound must NOT be refused as requires_stage2: {}",
        String::from_utf8_lossy(&ok.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&ok.stdout), "42\n");

    // Non-operator generic trait bound `X: Conv[T]` MUST be detected by BOTH
    // Stage A and Stage B (refused by `--pipeline legacy`, unmigrated `debug`,
    // and Stage 0-only; migrated `lint` runs cleanly in Stage 2 without SHK-B001).
    fs::write(
        dir.path().join("gen_bound.shiki"),
        "trait Conv[T] { fn conv(self: Self) -> T }\nfn convert[T, X: Conv[T]](x: X) -> T { x.conv() }\nfn main() {}\n",
    )
    .unwrap();
    for args in [
        &["run", "--pipeline", "legacy", "gen_bound.shiki"][..],
        &["debug", "gen_bound.shiki"][..],
    ] {
        let out = run_stage2(dir.path(), &stage, args);
        assert!(!out.status.success(), "{args:?} must fail on X: Conv[T]");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("SHK-B001") && stderr.contains("generic trait bound"),
            "{args:?}: expected SHK-B001 generic trait bound, got: {stderr}"
        );
    }
    let lint_gen = run_stage2(dir.path(), &stage, &["lint", "gen_bound.shiki"]);
    let lint_err = String::from_utf8_lossy(&lint_gen.stderr);
    assert!(
        !lint_err.contains("SHK-B001") && lint_err.contains("SHK-W006"),
        "migrated `shiki lint` should analyze X: Conv[T] in Stage 2 without SHK-B001, got: {lint_err}"
    );
    let s0 = run_stage0(dir.path(), &["check", "gen_bound.shiki"]);
    assert!(!s0.status.success());
    let stderr = String::from_utf8_lossy(&s0.stderr);
    assert!(
        stderr.contains("SHK-B002") && stderr.contains("generic trait bound"),
        "Stage 0-only must report SHK-B002 generic trait bound, got: {stderr}"
    );
}

#[test]
fn sibling_tests_dir_and_transitive_path_deps_trigger_requires_stage2() {
    let Some(stage) = stage2_bin() else {
        eprintln!("skipping Stage 2 sibling tests / path deps test (no Stage 2 binary)");
        return;
    };
    let dir = tempfile::tempdir().unwrap();

    // 1. Package where ONLY `tests/integration.shiki` uses a Stage 2 feature.
    let pkg_tests = dir.path().join("pkg_tests");
    fs::create_dir_all(pkg_tests.join("src")).unwrap();
    fs::create_dir_all(pkg_tests.join("tests")).unwrap();
    fs::write(
        pkg_tests.join("shiki.toml"),
        "[package]\nname = \"pkg_tests\"\nversion = \"0.1.0\"\nedition = \"2026\"\n",
    )
    .unwrap();
    fs::write(
        pkg_tests.join("src/lib.shiki"),
        "pub fn seed() -> Int { 35 }\n@test\nfn lib_unit_test() { assert seed() == 35 }\n",
    )
    .unwrap();
    fs::write(
        pkg_tests.join("tests/integration.shiki"),
        format!(
            "import pkg_tests\n{DYN_GENERIC_LIB_ITEMS}@test\nfn from_tests_dir() {{ assert compute(pkg_tests.seed()) == 42 }}\n",
            DYN_GENERIC_LIB_ITEMS = DYN_GENERIC_LIB.strip_prefix("module dynlib\n").unwrap(),
        ),
    )
    .unwrap();

    // `shiki test .` runs BOTH the library test (strictly once, ADR 0131!) and
    // the sibling `tests/` integration test via Stage 2.
    let ok = run_stage2(&pkg_tests, &stage, &["test", "--format=json", "."]);
    assert!(
        ok.status.success(),
        "shiki test . with Stage 2 in tests/ failed: {}",
        String::from_utf8_lossy(&ok.stderr)
    );
    let report = parse_first_json(&String::from_utf8_lossy(&ok.stdout));
    assert_eq!(report["passed"], 2, "{report}");
    let tests_list = report["tests"].as_array().expect("tests array");
    assert_eq!(
        tests_list.len(),
        2,
        "library test must not run twice: {report}"
    );
    let names: Vec<&str> = tests_list
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    assert_eq!(
        names
            .iter()
            .filter(|n| n.ends_with("lib_unit_test"))
            .count(),
        1,
        "lib_unit_test must execute strictly once: {names:?}"
    );
    assert_eq!(
        names
            .iter()
            .filter(|n| n.ends_with("from_tests_dir"))
            .count(),
        1,
        "from_tests_dir must execute strictly once: {names:?}"
    );

    let junit = run_stage2(&pkg_tests, &stage, &["test", "--junit", "out.xml", "."]);
    assert!(junit.status.success(), "{junit:?}");
    let xml = fs::read_to_string(pkg_tests.join("out.xml")).unwrap();
    assert!(xml.contains("lib_unit_test") && xml.contains("from_tests_dir"));

    // `shiki check --policy` (or `--pipeline legacy`) must detect Stage 2 in tests/!
    let policy = pkg_tests.join("policy.json");
    fs::write(&policy, r#"{"schemaVersion":1,"allow":[]}"#).unwrap();
    let check_refused = run_stage2(
        &pkg_tests,
        &stage,
        &["check", "--policy", "policy.json", "."],
    );
    assert!(!check_refused.status.success());
    let stderr = String::from_utf8_lossy(&check_refused.stderr);
    assert!(
        stderr.contains("SHK-B001") && stderr.contains("--policy"),
        "expected check --policy refusal for Stage 2 in tests/, got: {stderr}"
    );

    // Stage 0-only build on `.` reports SHK-B002.
    let s0 = run_stage0(&pkg_tests, &["check", "."]);
    assert!(!s0.status.success());
    assert!(
        String::from_utf8_lossy(&s0.stderr).contains("SHK-B002"),
        "{}",
        String::from_utf8_lossy(&s0.stderr)
    );

    // 2. Transitive path dependencies: root -> dep_a -> dep_b (only dep_b uses Stage 2).
    let dep_b = dir.path().join("dep_b");
    let dep_a = dir.path().join("dep_a");
    let root = dir.path().join("root_pkg");
    for p in [&dep_b, &dep_a, &root] {
        fs::create_dir_all(p.join("src")).unwrap();
    }
    fs::write(
        dep_b.join("shiki.toml"),
        "[package]\nname = \"dep_b\"\nversion = \"0.1.0\"\nedition = \"2026\"\n",
    )
    .unwrap();
    fs::write(
        dep_b.join("src/lib.shiki"),
        DYN_GENERIC_LIB.strip_prefix("module dynlib\n").unwrap(),
    )
    .unwrap();
    fs::write(
        dep_a.join("shiki.toml"),
        "[package]\nname = \"dep_a\"\nversion = \"0.1.0\"\nedition = \"2026\"\n\n[dependencies]\ndep_b = { path = \"../dep_b\" }\n",
    )
    .unwrap();
    fs::write(
        dep_a.join("src/lib.shiki"),
        "import dep_b\npub fn forward(n: Int) -> Int { dep_b.compute(n) }\n",
    )
    .unwrap();
    fs::write(
        root.join("shiki.toml"),
        "[package]\nname = \"root_pkg\"\nversion = \"0.1.0\"\nedition = \"2026\"\n\n[dependencies]\ndep_a = { path = \"../dep_a\" }\n",
    )
    .unwrap();
    fs::write(
        root.join("src/main.shiki"),
        "import dep_a\nfn main() effects { Console } { println(dep_a.forward(35)) }\n",
    )
    .unwrap();

    let run_ok = run_stage2(&root, &stage, &["run", "."]);
    assert!(
        run_ok.status.success(),
        "transitive dep run failed: {}",
        String::from_utf8_lossy(&run_ok.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&run_ok.stdout), "42\n");

    let legacy_dep = run_stage2(&root, &stage, &["run", "--pipeline", "legacy", "."]);
    assert!(!legacy_dep.status.success());
    assert!(
        String::from_utf8_lossy(&legacy_dep.stderr).contains("SHK-B001"),
        "{}",
        String::from_utf8_lossy(&legacy_dep.stderr)
    );

    // #733 (ADR 0407): `shiki lint` succeeds on transitive Stage 2 path deps.
    let lint_dep = run_stage2(&root, &stage, &["lint", "."]);
    assert!(
        lint_dep.status.success(),
        "expected Stage 2 `shiki lint` to succeed on transitive path dep:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&lint_dep.stdout),
        String::from_utf8_lossy(&lint_dep.stderr)
    );

    let s0_dep = run_stage0(&root, &["check", "."]);
    assert!(!s0_dep.status.success());
    assert!(
        String::from_utf8_lossy(&s0_dep.stderr).contains("SHK-B002"),
        "Stage 0-only must detect transitive path dep Stage 2 syntax: {}",
        String::from_utf8_lossy(&s0_dep.stderr)
    );
}

#[test]
fn ordinary_import_program_accepts_interpreter_args_and_watch_does_not_panic() {
    let Some(stage) = stage2_bin() else {
        eprintln!("skipping Stage 2 args/watch regression test (no Stage 2 binary)");
        return;
    };
    let dir = tempfile::tempdir().unwrap();

    // 1. Ordinary program with an import invoked with `-- hello` must work cleanly.
    fs::write(
        dir.path().join("helper.shiki"),
        "module helper\npub fn greet(name: String) -> String { \"hello:\" + name }\n",
    )
    .unwrap();
    fs::write(
        dir.path().join("app.shiki"),
        "import helper\nasync fn main() -> Result[Unit, String] effects { Async, Console } {\n  let args = await Cli.args()?\n  println(helper.greet(args[0]))\n  Ok(())\n}\n",
    )
    .unwrap();
    let out = run_stage2(dir.path(), &stage, &["run", "app.shiki", "--", "world"]);
    assert!(
        out.status.success(),
        "ordinary `shiki run app.shiki -- world` failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&out.stdout), "hello:world\n");

    // 2. `shiki test --watch` on a `requires_stage2` file must fail cleanly without
    // panicking on `sources[0]` or hanging in watch mode.
    fs::write(dir.path().join("dynlib.shiki"), DYN_GENERIC_LIB).unwrap();
    fs::write(
        dir.path().join("watched.shiki"),
        "import dynlib\n@test\nfn t() { assert dynlib.compute(35) == 42 }\n",
    )
    .unwrap();
    let watch = run_stage2(dir.path(), &stage, &["test", "--watch", "watched.shiki"]);
    assert!(
        !watch.status.success(),
        "--watch must fail on requires_stage2"
    );
    let stderr = String::from_utf8_lossy(&watch.stderr);
    assert!(
        !stderr.contains("panicked") && stderr.contains("SHK-B001"),
        "--watch should return clean SHK-B001 without panic, got: {stderr}"
    );
}

/// `comptime` alone sends a program to Stage 2 for confirmation, so Stage 2 has
/// to read every condition that Stage 0 reads. It took the block after `r??`
/// for the right operand of `??`.
#[test]
fn ordinary_comptime_program_keeps_double_try_before_a_block() {
    let Some(stage) = stage2_bin() else {
        eprintln!("skipping Stage 2 double-try regression test (no Stage 2 binary)");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("app.shiki"),
        r#"type Nested[T] = Result[Result[T, String], String]
trait Answer { fn answer(self: Self) -> Int { comptime { 20 + 22 } } }
struct Deep {}
impl Answer for Deep {}
fn pick(b: Nested[Bool], n: Nested[Int]) -> Result[Int, String] {
  let x = if b?? { 1 } else { 0 }
  let y = match n?? {
    10 => 2,
    _ => 3,
  }
  while b?? { break }
  let z = Some(7) ?? { 8 }
  Ok(x + y + z)
}
fn main() effects { Console } {
  println((pick(Ok(Ok(true)), Ok(Ok(10))), pick(Ok(Err("no")), Ok(Ok(1))), Deep {}.answer()))
}
"#,
    )
    .unwrap();
    let ok = |label: &str, out: Output| {
        assert!(
            out.status.success(),
            "{label}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    };
    let expected = "(Ok(10), Err(\"no\"), 42)\n";
    assert_eq!(
        ok("stage0", run_stage0(dir.path(), &["run", "app.shiki"])),
        expected
    );
    for args in [
        &["run", "app.shiki"][..],
        &["run", "app.shiki", "--pipeline", "legacy"],
        &["run", "app.shiki", "--target", "wasm"],
    ] {
        assert_eq!(
            ok(&args.join(" "), run_stage2(dir.path(), &stage, args)),
            expected,
            "{args:?}"
        );
    }
    for args in [
        &["check", "app.shiki"][..],
        &["build", "app.shiki", "--target", "js", "-o", "app.mjs"],
    ] {
        ok(&args.join(" "), run_stage2(dir.path(), &stage, args));
    }
}

/// Stage 2 does not check these ordinary programs yet. Without a feature that
/// requires it, `run` and `build` leave a standalone file to the host, even
/// when a derive or `comptime` had to be confirmed first.
#[cfg(shiki_embedded_stage2)]
#[test]
fn confirmed_ordinary_standalone_files_keep_the_host_route() {
    let dir = tempfile::tempdir().unwrap();
    for (name, source, expected) in [
        (
            "derived",
            "@derive(Eq, Ord)\nstruct P { cmp: Int }\nfn main() effects { Console } { println(P { cmp: 1 } < P { cmp: 2 }) }\n",
            "true\n",
        ),
        (
            "contextual",
            "fn next(yield: Int) -> Int { yield + 1 }\nfn main() effects { Console } { println(next(comptime { 2 + 1 })) }\n",
            "4\n",
        ),
    ] {
        let file = format!("{name}.shiki");
        fs::write(dir.path().join(&file), source).unwrap();
        let out = run_stage2(dir.path(), &None, &["run", &file]);
        assert!(
            out.status.success(),
            "{name}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(String::from_utf8_lossy(&out.stdout), expected, "{name}");
        let js = format!("{name}.mjs");
        let out = run_stage2(
            dir.path(),
            &None,
            &["build", &file, "--target", "js", "-o", &js],
        );
        assert!(
            out.status.success(),
            "{name} js: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    // What a macro generates still decides.
    fs::write(
        dir.path().join("generated.shiki"),
        "macro size(x: Int) -> Int { x }\nfn len[const N: Nat](v: Vector[Int, N]) -> Int { size!(N) }\nfn main() effects { Console } { println(len([1, 2, 3])) }\n",
    )
    .unwrap();
    let out = run_stage2(
        dir.path(),
        &None,
        &["run", "generated.shiki", "--pipeline", "legacy"],
    );
    assert!(!out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("SHK-B001"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn wasm_preview1_refusal_never_falls_back_to_stage0_on_requires_stage2() {
    let Some(stage) = stage2_bin() else {
        eprintln!("skipping Stage 2 wasm no-handoff test (no Stage 2 binary)");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("dynlib.shiki"), DYN_GENERIC_LIB).unwrap();
    fs::write(
        dir.path().join("net_dyn.shiki"),
        "import dynlib\nasync fn main() -> Result[Unit, String] effects { Async, Network, Console } {\n  let _ = dynlib.compute(35)\n  let _ = await Http.get(\"127.0.0.1:80\", \"/\")?\n  Ok(())\n}\n",
    )
    .unwrap();
    let out = run_stage2(
        dir.path(),
        &stage,
        &[
            "build",
            "--target",
            "wasm",
            "net_dyn.shiki",
            "-o",
            "out.wasm",
        ],
    );
    assert!(
        !out.status.success(),
        "wasm Preview 1 network build on requires_stage2 must fail closed"
    );
    assert!(
        !dir.path().join("out.wasm").exists(),
        "stale wasm artifact must not exist"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("wasip2") || stderr.contains("SHK-B001"),
        "expected Preview 1 network refusal without Stage 0 fallback, got: {stderr}"
    );
    assert!(
        !stderr.contains("SHK-P001"),
        "must NEVER fall back to Stage 0 parser error (SHK-P001): {stderr}"
    );
}

#[test]
fn corrupted_and_obsolete_import_cache_headers_reparse_cleanly() {
    let Some(stage) = stage2_bin() else {
        eprintln!("skipping Stage 2 import cache test (no Stage 2 binary)");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("dynlib.shiki"), DYN_GENERIC_LIB).unwrap();
    fs::write(
        dir.path().join("main.shiki"),
        "import dynlib\nfn main() effects { Console } { println(dynlib.compute(35)) }\n",
    )
    .unwrap();

    // Warm the cache first.
    let ok = run_stage2(dir.path(), &stage, &["check", "main.shiki"]);
    assert!(
        ok.status.success(),
        "{}",
        String::from_utf8_lossy(&ok.stderr)
    );

    // Find all cached files under `dir/cache` containing `v2:` import headers.
    // Incremental cache files store `[32-byte checksum][UTF-8 payload]`.
    let mut cache_files = Vec::new();
    let mut stack = vec![dir.path().join("cache")];
    while let Some(cur) = stack.pop() {
        if let Ok(entries) = fs::read_dir(&cur) {
            for e in entries.flatten() {
                let p = e.path();
                if p.is_dir() {
                    stack.push(p);
                } else if let Ok(bytes) = fs::read(&p)
                    && bytes.len() > 32
                    && bytes[32..].starts_with(b"v2:")
                {
                    cache_files.push(p);
                }
            }
        }
    }
    assert!(
        !cache_files.is_empty(),
        "expected at least one v2: import cache entry in cache dir"
    );

    // Corrupt every import cache entry with valid-checksum obsolete v1 and
    // truncated/malformed v2 headers so they pass integrity checks and exercise
    // `cli.shiki::parse_import_cache` strict validation directly.
    let write_framed = |path: &Path, payload: &str| {
        let key = path.file_name().unwrap().to_str().unwrap().as_bytes();
        let data = payload.as_bytes();
        let mut h = Sha256::new();
        h.update((key.len() as u64).to_le_bytes());
        h.update(key);
        h.update((data.len() as u64).to_le_bytes());
        h.update(data);
        let mut out = h.finalize().to_vec();
        out.extend_from_slice(data);
        fs::write(path, out).unwrap();
    };
    for bad_header in [
        "imports\0dynlib",
        "host\0dynlib",
        "v2:0:0",
        "v2:bad:0:\0dynlib",
    ] {
        for p in &cache_files {
            write_framed(p, bad_header);
        }
        let legacy = run_stage2(
            dir.path(),
            &stage,
            &["run", "--pipeline", "legacy", "main.shiki"],
        );
        assert!(
            !legacy.status.success(),
            "corrupted cache '{bad_header}' must NOT hide requires_stage2!"
        );
        let stderr = String::from_utf8_lossy(&legacy.stderr);
        assert!(
            stderr.contains("SHK-B001") && stderr.contains("--pipeline legacy"),
            "corrupted cache '{bad_header}' failed unexpectedly: {stderr}"
        );
    }
}

#[test]
fn assist_json_guard_and_post_patch_recheck_and_comptime_derive() {
    let Some(stage) = stage2_bin() else {
        eprintln!("skipping Stage 2 assist/comptime/derive test (no Stage 2 binary)");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("dynlib.shiki"), DYN_GENERIC_LIB).unwrap();
    fs::write(
        dir.path().join("dyn_main.shiki"),
        "import dynlib\nfn main() { let _ = dynlib.compute(1) }\n",
    )
    .unwrap();

    // 1. `inspect --format=json` is migrated to Stage 2 `analysis` API (ADR 0408 / #735):
    //    valid `requires_stage2` packages succeed, while type errors emit structured JSON.
    let insp = run_stage2(
        dir.path(),
        &stage,
        &["inspect", "--format=json", "dyn_main.shiki"],
    );
    assert!(
        insp.status.success(),
        "Stage 2 inspect should succeed on valid requires_stage2 package: {}",
        String::from_utf8_lossy(&insp.stderr)
    );
    let ok_json: Value = serde_json::from_slice(&insp.stdout).unwrap();
    assert_eq!(ok_json["schemaVersion"], 2, "{ok_json}");
    assert_eq!(ok_json["holes"].as_array().unwrap().len(), 0, "{ok_json}");

    fs::write(
        dir.path().join("dyn_bad.shiki"),
        "import dynlib\nfn bad() -> Bool { dynlib.compute(1) }\n",
    )
    .unwrap();
    let bad_insp = run_stage2(
        dir.path(),
        &stage,
        &["inspect", "--format=json", "dyn_bad.shiki"],
    );
    assert!(!bad_insp.status.success());
    let j = parse_first_json(&String::from_utf8_lossy(&bad_insp.stderr));
    assert_eq!(j["schemaVersion"], 1, "{j}");
    assert_eq!(j["severity"], "error", "{j}");
    assert_eq!(j["code"], "SHK-T001", "{j}");

    // 2. `patch` on a Stage 0-only build introducing `const N` in body still fails
    //    closed with `SHK-B002`, while Stage 2 validates patches via `analysis` API.
    fs::write(
        dir.path().join("hole_const.shiki"),
        "fn len[const N: Nat](v: Vector[Int, N]) -> Int { ?body }\nfn main() {}\n",
    )
    .unwrap();
    let inspected = run_stage0(
        dir.path(),
        &["inspect", "hole_const.shiki", "--format=json"],
    );
    assert!(
        inspected.status.success(),
        "initial inspect of ordinary hole file should succeed: {}",
        String::from_utf8_lossy(&inspected.stderr)
    );
    let desc: Value = serde_json::from_slice(&inspected.stdout).unwrap();
    let rev = desc["revision"].as_str().unwrap();

    let patch_const = serde_json::json!({
        "schemaVersion": 1,
        "revision": rev,
        "hole": "body",
        "replacement": "N"
    });
    fs::write(dir.path().join("patch_const.json"), patch_const.to_string()).unwrap();
    let patched_s0 = run_stage0(
        dir.path(),
        &["patch", "hole_const.shiki", "patch_const.json"],
    );
    assert!(
        !patched_s0.status.success(),
        "Stage 0 patch introducing const N value expression must fail closed"
    );
    let stderr = String::from_utf8_lossy(&patched_s0.stderr);
    assert!(
        stderr.contains("SHK-B002") && stderr.contains("const generic value expression"),
        "expected SHK-B002 from Stage 0 post-patch recheck, got: {stderr}"
    );

    let patched = run_stage2(
        dir.path(),
        &stage,
        &["patch", "hole_const.shiki", "patch_const.json"],
    );
    assert!(
        patched.status.success(),
        "Stage 2 patch recheck failed: {}",
        String::from_utf8_lossy(&patched.stderr)
    );
    assert!(String::from_utf8_lossy(&patched.stdout).contains("{ (N) }"));

    // 3. `comptime` and `@derive`-generated declarations triggering `requires_stage2`.
    fs::write(
        dir.path().join("comptime_s2.shiki"),
        "fn len[const N: Nat](v: Vector[Int, N]) -> Int {\n  let offset = comptime { 1 + 2 }\n  N + offset\n}\nfn main() {}\n",
    )
    .unwrap();
    let ct = run_stage2(
        dir.path(),
        &stage,
        &["run", "--pipeline", "legacy", "comptime_s2.shiki"],
    );
    assert!(!ct.status.success());
    assert!(
        String::from_utf8_lossy(&ct.stderr).contains("SHK-B001"),
        "{}",
        String::from_utf8_lossy(&ct.stderr)
    );

    fs::write(
        dir.path().join("derive_s2.shiki"),
        "@derive(Eq)\nstruct Metric { v: Quantity[F32, Meter] }\nfn main() {}\n",
    )
    .unwrap();
    let drv = run_stage2(
        dir.path(),
        &stage,
        &["run", "--pipeline", "legacy", "derive_s2.shiki"],
    );
    assert!(!drv.status.success());
    let stderr = String::from_utf8_lossy(&drv.stderr);
    assert!(
        stderr.contains("SHK-B001") && stderr.contains("non-F64 Quantity"),
        "expected SHK-B001 for @derive + Quantity[F32, Meter], got: {stderr}"
    );
}

#[test]
fn ordinary_run_and_build_ignore_sibling_tests_stage2_and_keep_src_tests_module() {
    let Some(stage) = stage2_bin() else {
        eprintln!("skipping Stage 2 sibling tests isolation test (no Stage 2 binary)");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let app = dir.path().join("app_pkg");
    fs::create_dir_all(app.join("src")).unwrap();
    fs::create_dir_all(app.join("tests")).unwrap();
    fs::write(
        app.join("shiki.toml"),
        "[package]\nname = \"app_pkg\"\nversion = \"0.1.0\"\nedition = \"2026\"\n",
    )
    .unwrap();
    // Ordinary `src/tests.shiki` imported by `src/main.shiki`.
    fs::write(
        app.join("src/tests.shiki"),
        "module tests\npub fn answer() -> Int { 42 }\n",
    )
    .unwrap();
    fs::write(
        app.join("src/main.shiki"),
        "import tests\nfn main() effects { Console } { println(tests.answer()) }\n",
    )
    .unwrap();
    // Sibling `tests/s2.shiki` uses Stage 2 syntax (`dyn Generic[Int]`).
    fs::write(
        app.join("tests/s2.shiki"),
        format!(
            "{DYN_GENERIC_LIB_ITEMS}@test\nfn s2_only_in_tests() {{ assert compute(35) == 42 }}\n",
            DYN_GENERIC_LIB_ITEMS = DYN_GENERIC_LIB.strip_prefix("module dynlib\n").unwrap(),
        ),
    )
    .unwrap();

    // 1. Ordinary `shiki run .`, `shiki run --pipeline legacy .`, and Stage 0-only
    //    `shiki run .` must ALL succeed and import `src/tests.shiki` cleanly!
    for args in [&["run", "."][..], &["run", "--pipeline", "legacy", "."][..]] {
        let out = run_stage2(&app, &stage, args);
        assert!(
            out.status.success(),
            "{args:?} must succeed (sibling tests/ must not poison run): {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(String::from_utf8_lossy(&out.stdout), "42\n", "{args:?}");
    }
    let s0_run = run_stage0(&app, &["run", "."]);
    assert!(
        s0_run.status.success(),
        "Stage 0-only `shiki run .` must ignore sibling tests/: {}",
        String::from_utf8_lossy(&s0_run.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&s0_run.stdout), "42\n");

    // 2. Ordinary `shiki build` (and `--pipeline legacy`) must ALSO succeed!
    for (out_file, args) in [
        (
            "out.js",
            &["build", "--target", "js", ".", "-o", "out.js"][..],
        ),
        (
            "out_legacy.js",
            &[
                "build",
                "--target",
                "js",
                "--pipeline",
                "legacy",
                ".",
                "-o",
                "out_legacy.js",
            ][..],
        ),
    ] {
        let out = run_stage2(&app, &stage, args);
        assert!(
            out.status.success(),
            "{args:?} must succeed (sibling tests/ must not poison build): {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(app.join(out_file).is_file(), "{out_file} missing");
    }

    // 2b. `shiki prove --offline .` must also preserve command identity and
    //     ignore sibling `tests/s2.shiki` during Stage 2 preflight!
    let lock_out = run_stage2(&app, &stage, &["lock"]);
    assert!(
        lock_out.status.success(),
        "`shiki lock` failed: {}",
        String::from_utf8_lossy(&lock_out.stderr)
    );
    let prove_out = run_stage2(&app, &stage, &["prove", "--offline", "."]);
    let prove_stdout = String::from_utf8_lossy(&prove_out.stdout);
    let prove_stderr = String::from_utf8_lossy(&prove_out.stderr);
    assert!(
        prove_stdout.contains("tests::answer")
            && !prove_stderr.contains("SHK-B001")
            && !prove_stderr.contains("SHK-B002"),
        "`shiki prove --offline .` must ignore sibling tests/ Stage 2 syntax and prove src/tests.shiki:\nstdout: {prove_stdout}\nstderr: {prove_stderr}"
    );

    // 3. Meanwhile, `shiki check` and `shiki test` MUST detect `tests/s2.shiki`
    //    as `requires_stage2` without shadowing `src/tests.shiki`!
    let test_ok = run_stage2(&app, &stage, &["test", "--format=json", "."]);
    assert!(
        test_ok.status.success(),
        "shiki test . should run tests/s2.shiki via Stage 2: {}",
        String::from_utf8_lossy(&test_ok.stderr)
    );
    let report = parse_first_json(&String::from_utf8_lossy(&test_ok.stdout));
    assert_eq!(report["passed"], 1, "{report}");

    let junit = run_stage2(&app, &stage, &["test", "--junit", "report.xml", "."]);
    assert!(junit.status.success(), "{junit:?}");
    assert!(
        fs::read_to_string(app.join("report.xml"))
            .unwrap()
            .contains("s2_only_in_tests")
    );

    let policy = app.join("policy.json");
    fs::write(&policy, r#"{"schemaVersion":1,"allow":[]}"#).unwrap();
    let check_refused = run_stage2(&app, &stage, &["check", "--policy", "policy.json", "."]);
    assert!(!check_refused.status.success());
    let stderr = String::from_utf8_lossy(&check_refused.stderr);
    assert!(
        stderr.contains("SHK-B001") && stderr.contains("--policy"),
        "shiki check --policy . must refuse sibling tests/ Stage 2: {stderr}"
    );

    let s0_check = run_stage0(&app, &["check", "."]);
    assert!(!s0_check.status.success());
    assert!(
        String::from_utf8_lossy(&s0_check.stderr).contains("SHK-B002"),
        "Stage 0-only `shiki check .` must detect sibling tests/ Stage 2: {}",
        String::from_utf8_lossy(&s0_check.stderr)
    );
}

#[test]
fn wave4_stage_a_and_b_agree_on_routing() {
    use shiki_compiler::{stage2_detect, stage2_query};
    let Some(stage) = stage2_bin() else { return };
    let cases = [
        "trait Tag {}\nderive Tag for T {}",
        "fn f[const N: Nat](a: Vector[Int, N + 1]) {}",
        "fn f[const N: Nat](a: Vector[Int, N]) where N >= 1 {}",
        "affine struct Handle { id: Int, invariant id > 0 }",
        "affine struct Handle { id: Int }\nfn read(local h: Handle) -> Int { h.id }",
        "linear struct Token { id: Int }",
        "affine newtype Nonce = Int",
        "linear newtype Token[T] = T",
        "fn f() -> Int { Oneshot(1).take() }",
        "fn f() -> Int { MustConsume(1).take() }",
        "fn f(local once cb: fn() -> Int) -> Int { cb() }",
        "dimension Currency",
        "unit km = 1000 * Meter",
        "fn f(x: Quantity[F32, Meter]) {}",
        "struct S {}\nimpl S { fn save[T: Codec](self: Self, x: T) {} }",
        "struct Route { handle: async fn(Int) -> String effects { Async } }",
    ];
    for source in cases {
        let files = [("@".to_owned(), format!("{source}\nfn main() {{}}\n"))];
        let a = stage2_detect::stage_a_requires_stage2_source(&files[0].1);
        let b = match &stage {
            Some(bin) => stage2_query::query_requires_stage2_with_binary(bin, &files),
            None => stage2_query::query_requires_stage2(&files),
        }
        .unwrap_or_else(|e| panic!("{source}: {e:?}"));
        assert!(a.is_some(), "Stage A missed {source}");
        assert_eq!(a, b.as_deref(), "{source}");
    }
}

// Exercise the actual Stage 2 driver, its host handoffs and the forced seed.
// In particular a successful check alone does not exercise the run route.
fn portable_program(source: &str, expected: &str) {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    fs::write(dir.join("main.shiki"), source).unwrap();
    let verify = |out: Output, target: &str| {
        assert!(out.status.success(), "{target}: {out:?}");
        assert_eq!(String::from_utf8_lossy(&out.stdout), expected, "{target}");
    };
    verify(run_stage0(dir, &["run", "main.shiki"]), "stage0");
    let Some(stage) = stage2_bin() else { return };
    let check = run_stage2(dir, &stage, &["check", "main.shiki"]);
    assert!(check.status.success(), "{check:?}");
    verify(run_stage2(dir, &stage, &["run", "main.shiki"]), "run");
    for target in ["jit", "native", "wasm-gc", "wasm", "wasip2", "js"] {
        verify(
            run_stage2(dir, &stage, &["run", "--target", target, "main.shiki"]),
            target,
        );
    }
}

#[test]
fn bigint_structural_keys_and_hashes_agree() {
    let src = r#"import std.exact
@derive(Eq, Hash)
struct BigKey { n: exact.BigInt }
fn main() effects { Console } {
  let k1 = BigKey { n: exact.bigint("999999999999999999999999999").unwrap() }
  let k2 = BigKey { n: exact.bigint_from_int(-123) }
  let m: Map[BigKey, String] = Map.new().insert(k1, "big").insert(k2, "neg")
  println(k1.n)
  println((m.get(k1), m.get(k2)))
  println((k1.hash(), k2.hash()))
}
"#;
    let expected = "999999999999999999999999999\n(Some(\"big\"), Some(\"neg\"))\n(-8032425729196319882, -2150511373496663967)\n";
    portable_program(src, expected);
    portable_program(
        &src.replace("import std.exact", "import std.exact as ex")
            .replace("exact.", "ex.")
            .replace("999999999999999999999999999", "-000123")
            .replace(
                "println((k1.hash()",
                "println(ex.bigint(\"oops\").is_err()); println((k1.hash()",
            ),
        "-123\n(Some(\"neg\"), Some(\"neg\"))\ntrue\n(-2150511373496663967, -2150511373496663967)\n",
    );
    let fields = src
        .replace(
            "import std.exact",
            "import std.exact.{BigInt}\nimport std.exact.{bigint, bigint_from_int}",
        )
        .replace("exact.bigint", "bigint")
        .replace("n: exact.BigInt", "tag: Int, n: BigInt")
        .replace("BigKey { n: bigint", "BigKey { tag: 42, n: bigint")
        .replace("Eq, Hash", "Hash");
    portable_program(
        &fields,
        "999999999999999999999999999\n(Some(\"big\"), Some(\"neg\"))\n(-8631157985190186315, -6226467194969568478)\n",
    );
}

#[test]
fn comptime_closures_materialize_plain_values() {
    portable_program(
        r#"struct Sample { n: Int }
fn main() effects { Console } {
  let a = comptime { [1, 2, 3].iter().map(fn(x: Int) { x * x }).collect() }
  let n = comptime { [4].iter().map(fn(x: Int) -> Int { return x + 1 }).collect()[0] }
  let s = comptime { [3].iter().map(fn(x: Int) { "v" + x.to_string() }).collect()[0] }
  let t = comptime { [4].iter().map(fn(x: Int) { (x, x + 1) }).collect()[0] }
  let r = comptime { [5].iter().map(fn(x: Int) { Sample { n: x } }).collect()[0] }
  println((a, n, s, t, r))
}
"#,
        "([1, 4, 9], 5, \"v3\", (4, 5), Sample { n: 5 })\n",
    );
}

#[test]
fn synchronous_iterators_lower_on_every_backend() {
    portable_program(
        r#"generator fn nums() -> Iterator[Int] { yield 1; yield 2; yield 3 }
fn main() effects { Console } { println(nums().collect()) }
"#,
        "[1, 2, 3]\n",
    );
}

fn portable_rejection(source: &str, error: &str) {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("main.shiki"), source).unwrap();
    let verify = |out: Output| {
        assert!(
            !out.status.success()
                && out.stdout.is_empty()
                && String::from_utf8_lossy(&out.stderr).contains(error),
            "{source}: {out:?}"
        );
    };
    verify(run_stage0(dir.path(), &["run", "main.shiki"]));
    let Some(stage) = stage2_bin() else { return };
    for command in ["check", "run"] {
        verify(run_stage2(dir.path(), &stage, &[command, "main.shiki"]));
    }
    for target in ["jit", "native", "wasm-gc", "wasm", "wasip2", "js"] {
        verify(run_stage2(
            dir.path(),
            &stage,
            &["run", "--target", target, "main.shiki"],
        ));
    }
}

#[test]
fn bigint_does_not_exempt_other_fields_from_hash_checks() {
    portable_rejection(
        r#"import std.exact
@derive(Eq, Hash)
struct K { n: exact.BigInt, other: F64 }
fn main() effects { Console } { println(1) }
"#,
        "SHK-T007",
    );
}

#[test]
fn invalid_generator_result_suggests_iterator_on_every_backend() {
    portable_rejection(
        "generator fn nums() -> Int { yield 1 } fn main() {}",
        "generator fn must declare an Iterator[T] result",
    );
}

#[test]
fn failed_host_constants_never_run() {
    for (body, seed_error, stage_error) in [
        (
            "println(\"side\"); [1].iter().map(fn(x: Int) { x }).collect()",
            "SHK-C001",
            "SHK-C001",
        ),
        (
            "[1].iter().map(fn(x: Int) effects { Console } { println(x); x }).collect()",
            // Stage 2 checks the callback effect before the host handles comptime.
            "SHK-C001",
            "SHK-E001",
        ),
        (
            "[1].iter().map(fn(x: Int) { x + local }).collect()",
            "SHK-C001",
            "SHK-C001",
        ),
        (
            "[1].iter().map(fn(x: Int) { 1 / (x - 1) }).collect()",
            "SHK-C003",
            "SHK-C003",
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let source = format!(
            "fn main() effects {{ Console }} {{ let local = 1; println(\"before\"); let a = comptime {{ {body} }}; println(a) }}"
        );
        fs::write(dir.path().join("main.shiki"), &source).unwrap();
        let verify = |out: Output, error: &str| {
            assert!(
                !out.status.success()
                    && out.stdout.is_empty()
                    && String::from_utf8_lossy(&out.stderr).contains(error),
                "{source}: {out:?}"
            );
        };
        verify(run_stage0(dir.path(), &["run", "main.shiki"]), seed_error);
        if let Some(stage) = stage2_bin() {
            verify(
                run_stage2(dir.path(), &stage, &["run", "main.shiki"]),
                stage_error,
            );
        }
    }
}

#[test]
fn bigint_hash_keys_check_invariants_on_literals_and_updates() {
    let source = r#"import std.exact
@derive(Hash)
struct BigKey { a: Int, n: exact.BigInt, invariant a > 0 }
fn main() effects { Console } {
  let key = BigKey { n: exact.bigint_from_int(7), a: 1 }
  let next = BigKey { a: 2, ..key }
  println((key.n, next.a, next.n, key.hash() == next.hash()))
}
"#;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("main.shiki");
    let args = &["run", "--target", "interpreter", "main.shiki"];
    fs::write(&file, source).unwrap();
    let out = run_stage0(dir.path(), args);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(out.stdout, b"(7, 2, 7, false)\n");

    fs::write(file, source.replace("a: 2", "a: key.a - 1")).unwrap();
    let out = run_stage0(dir.path(), args);
    assert!(!out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("SHK-R004"),
        "{out:?}"
    );
}

#[test]
fn bigint_keys_keep_exact_arithmetic_and_interpreter_options() {
    let source = r#"import std.exact as ex
type B = ex.BigInt
@derive(Hash)
struct BigKey { a: Int, n: B }
struct Plain { n: Int }
fn main() effects { Console } {
  let a = ex.bigint("-000123").unwrap()
  let b = ex.bigint_from_int(3)
  let k = BigKey { a: 0, n: a }
  let p = Plain { n: 2 }
  println((k.hash(), p.n, k.n))
  println((k.n + b, a * b, a - b, a / b, a % b))
  println((a.pow(2), a.gcd(b), a.abs(), a.to_int(), a.abs().isqrt()))
  println((ex.decimal("oops").is_err(), ex.rational("2/4").unwrap() == ex.rational("1/2").unwrap()))
  let m: Map[BigKey, Int] = Map.new().insert(k, 9)
  println(m.get(BigKey { n: ex.bigint_from_int(-123), a: 0 }))
}
"#;
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("main.shiki"), source).unwrap();
    fs::write(dir.path().join("policy.json"), r#"{"clock":false}"#).unwrap();
    let expected = b"(-3872610751194015049, 2, -123)\n(-120, -369, -126, -41, 0)\n(Ok(15129), Ok(3), 123, Some(-123), Ok(11))\n(true, true)\nSome(9)\n";
    for args in [
        &["run", "main.shiki"][..],
        &["run", "--pipeline", "legacy", "main.shiki"],
        &["run", "main.shiki", "--", "ARG"],
        &["run", "--stdin", "main.shiki"],
        &["run", "--policy", "policy.json", "main.shiki"],
    ] {
        let verify = |out: Output| {
            assert!(out.status.success(), "{args:?}: {out:?}");
            assert_eq!(out.stdout, expected, "{args:?}");
        };
        verify(run_stage0(dir.path(), args));
        if let Some(stage) = stage2_bin() {
            verify(run_stage2(dir.path(), &stage, args));
        }
    }
}

#[test]
fn comptime_preserves_empty_collection_and_loop_types() {
    portable_program(
        r#"fn main() effects { Console } {
  let a = comptime { [1].iter().filter(fn(x: Int) { x > 5 }).collect() }
  let b = comptime { let mut s = 0; for x in [1, 2].iter().map(fn(x: Int) { x }).collect() { s += x }; s }
  println((a, b))
}
"#,
        "([], 3)\n",
    );
}

#[test]
fn comptime_closures_keep_stage2_syntax() {
    let Some(stage) = stage2_bin() else { return };
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("main.shiki"),
        r#"const K: Int = 3
enum Color { Red, Blue }
newtype Id = Int
fn add(x: Int, y: Int = 2) -> Int { x + y }
fn get(v: Option[Int]) -> Option[Int] { Some(v? + K) }
fn main() effects { Console } {
  let a = comptime { [1, 2].iter().map(fn(x: Int) { x * 2 }).collect() }
  let i: I32 = 7
  let u: U64 = 11
  println((a, get(Some(add(K))), Color.Red, Id(9).value(), i, u))
}
"#,
    )
    .unwrap();
    let check = run_stage2(dir.path(), &stage, &["check", "main.shiki"]);
    assert!(check.status.success(), "{check:?}");
    for target in ["jit", "native", "wasm-gc", "wasm", "wasip2", "js"] {
        let out = run_stage2(
            dir.path(),
            &stage,
            &["run", "--target", target, "main.shiki"],
        );
        assert!(out.status.success(), "{target}: {out:?}");
        assert_eq!(
            out.stdout, b"([2, 4], Some(8), Red, 9, 7, 11)\n",
            "{target}"
        );
    }
}
