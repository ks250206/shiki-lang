//! Phase 17.1a M0 regression and differential tests (ADR 0389, #718):
//! - Differential parity for the 5 Stage 2 diagnostics (`SHK-T014`, `SHK-T015`,
//!   `SHK-T016`, `SHK-H001`, `SHK-N003`)
//! - Two-stage package-wide `requires_stage2` detection (single-file `const N`,
//!   imports, macro expansion, import cache persistence)
//! - Routing `requires_stage2` `shiki run` and `shiki test` through `execute_core`
//! - Fail-closed conflict & routing guarantees (`requires_stage2 && requires_host`,
//!   `--pipeline legacy`, `--policy`, trace, `--timeout-ms`, host-only `test`
//!   options before running any test, unmigrated subcommands `lint`/`doc`/
//!   `debug`/`profile`/`fuzz`/`mcp`/`inspect`/`patch`, Stage 0-only build).
#![cfg(not(target_family = "wasm"))]

use serde_json::Value;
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
fn requires_stage2_run_and_test_execute_via_execute_core() {
    let Some(stage) = stage2_bin() else {
        eprintln!("skipping Stage 2 execute_core test (no Stage 2 binary)");
        return;
    };
    let dir = tempfile::tempdir().unwrap();

    // 1. Single-file `requires_stage2` `shiki run` -> executes via execute_core.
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

    // 3. `shiki test` on `requires_stage2` package runs via execute_core (passing + failing).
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
    let report = parse_first_json(&String::from_utf8_lossy(&out.stderr));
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
    assert!(stderr.contains("\"failed\":1"), "{stderr}");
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
    fs::write(&policy, r#"{"schemaVersion":1,"allow":["Console"]}"#).unwrap();

    // 1. `requires_stage2 && requires_host` conflict (`dyn Generic[Int]` + `generator fn`)
    fs::write(
        dir.path().join("conflict.shiki"),
        "import dynlib\n@generator\nfn nums() -> Iterator[Int] { yield dynlib.compute(1) }\nfn main() {}\n",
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

    // 2. `--pipeline legacy` with and without `SHIKI_PIPELINE_TRACE`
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
    if let Ok(trace_text) = fs::read_to_string(&trace)
        && !trace_text.trim().is_empty()
    {
        let row: Value = serde_json::from_str(trace_text.lines().next().unwrap()).unwrap();
        assert_eq!(row["actualRoute"], "unsupported", "{row}");
    }

    // 3. `--policy` on default interpreter `run` must NOT fall back to Stage 0
    let out = run_stage2(
        dir.path(),
        &stage,
        &["run", "--policy", "policy.json", "main.shiki"],
    );
    assert!(!out.status.success(), "--policy on default run must fail");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("SHK-B001") && stderr.contains("--policy"),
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
        (&["test", "--junit", "report.xml", "suite.shiki"], "--junit"),
        (
            &["test", "--coverage-lcov", "cov.info", "suite.shiki"],
            "--coverage-lcov",
        ),
        (&["test", "-u", "suite.shiki"], "-u"),
        (
            &["test", "--update-snapshots", "suite.shiki"],
            "--update-snapshots",
        ),
        (&["test", "--failed", "suite.shiki"], "--failed"),
        (&["test", "--no-capture", "suite.shiki"], "--no-capture"),
        (
            &["test", "--timeout-ms", "1000", "suite.shiki"],
            "--timeout-ms",
        ),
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

    // Host-only `@before_each` attribute must also stop before running any test.
    fs::write(
        dir.path().join("hooks.shiki"),
        "import dynlib\n@before_each\nfn setup() -> Int { 35 }\n@test\nfn check_hook(n: Int) { assert dynlib.compute(n) == 0 }\n",
    )
    .unwrap();
    let out = run_stage2(dir.path(), &stage, &["test", "hooks.shiki"]);
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("SHK-B001") && stderr.contains("@before_each"),
        "expected SHK-B001 naming @before_each, got: {stderr}"
    );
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
    fs::write(
        dir.path().join("patch.json"),
        r#"{"schemaVersion":1,"revision":"sha256:0","hole":"x","replacement":"1"}"#,
    )
    .unwrap();

    for (cmd_name, args) in [
        ("lint", &["lint", "main.shiki"][..]),
        ("doc", &["doc", "main.shiki"][..]),
        ("debug", &["debug", "main.shiki"][..]),
        ("profile", &["profile", "main.shiki"][..]),
        ("fuzz", &["fuzz", "main.shiki"][..]),
        ("inspect", &["inspect", "main.shiki"][..]),
        ("patch", &["patch", "main.shiki", "patch.json"][..]),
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
    assert_eq!(reply["result"]["isError"], true, "{reply}");
    let text = reply["result"]["content"][0]["text"].as_str().unwrap_or("");
    assert!(
        text.contains("SHK-B001") && text.contains("Stage 2"),
        "mcp shiki_inspect should refuse requires_stage2: {text}"
    );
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
