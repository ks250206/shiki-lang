//! Phase 17.2a [A1] regression and cross-target tests for read-only `Int` value
//! references of `const N: Nat` inside function and method bodies (Issue #721,
//! ADR 0394):
//! - Standalone functions (`Vector[Int, N]` and zero-arg / non-vector-arg)
//! - `Instance.types` non-dedup invariant (`size[3]()` vs `size[5]()`,
//!   `add_n[3](10)` vs `add_n[5](10)`, generic function values `let f3 = size[3]`)
//! - `impl[const N: Nat]` methods and method-level `const M: Nat` parameters
//! - Closures capturing `N`, arithmetic/loops/if/match, lexical shadowing
//! - `comptime.shiki` `params_of` shadowing regression (`const N: Int = 999`
//!   shadowed by `const N: Nat` returns concrete `3`, NEVER `999`)
//! - Cross-module imported generic functions using `const N: Nat` as value
//! - Direct Stage 2 Core route (zero handoff / zero legacy fallback) across
//!   Native Core, WasmGC, WASI, JS Core, and Core VM / default Stage 2
//! - Negative diagnostics (`SHK-T004` reassignment, `SHK-T001` type mismatch,
//!   `SHK-T003` unconstrained const arg, `SHK-T002` out-of-range Nat,
//!   `SHK-B002` Stage 0-only fail-closed, `SHK-B001` `--pipeline legacy`).
#![cfg(not(target_family = "wasm"))]

use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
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

fn read_trace(path: &Path) -> Value {
    let text = fs::read_to_string(path)
        .unwrap_or_else(|e| panic!("missing pipeline trace {}: {e}", path.display()));
    let line = text
        .lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or_else(|| panic!("empty pipeline trace {}", path.display()));
    serde_json::from_str(line).unwrap_or_else(|e| panic!("invalid trace JSON {e}: {line}"))
}

fn assert_direct_stage2_core_trace(row: &Value, target: &str) {
    assert_eq!(
        row["actualRoute"], "core",
        "{target}: expected direct core route (no fallback), got {row}"
    );
    if target != "js" {
        assert_eq!(
            row["frontend"], "stage2",
            "{target}: expected stage2 frontend, got {row}"
        );
    }
    if let Some(events) = row.get("events").and_then(Value::as_array) {
        assert!(
            !events
                .iter()
                .any(|e| matches!(e["kind"].as_str(), Some("fallback" | "handoff"))),
            "{target}: unexpected fallback/handoff event in {row}"
        );
    }
}

fn tool_available(name: &str) -> bool {
    Command::new(name)
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
}

const ALL_POSITIVE_SINGLE: &str = r#"const N: Int = 999

fn module_const_n() -> Int { N }

fn vec_len[const N: Nat](v: Vector[Int, N]) -> Int {
  N
}

fn vec_sum_plus_n[const N: Nat](v: Vector[Int, N]) -> Int {
  let mut sum = 0
  for i in 0..<N {
    sum += v[i]
  }
  sum + N
}

fn size[const N: Nat]() -> Int { N }

fn add_n[const N: Nat](x: Int) -> Int { x + N }

fn forwarded[const N: Nat]() -> Int { size[N]() * 10 + N }

fn make_adder[const N: Nat]() -> fn(Int) -> Int {
  fn(x: Int) -> Int { x + N }
}

fn shadow_local[const N: Nat]() -> Int {
  let a = N
  let mut N = 100
  N += 23
  a * 1000 + N
}

fn branching[const N: Nat](x: Int) -> Int {
  let tag = if N > 4 { N * 2 } else { N + 1 }
  match x {
    0 => tag,
    _ => tag + N,
  }
}

struct Buf[const N: Nat] {
  seed: Int,
}

impl[const N: Nat] Buf[N] {
  fn cap(self: Self) -> Int { N }
  fn weighted(self: Self) -> Int { self.seed + N * 10 }
  fn plus[const M: Nat](self: Self) -> Int { self.seed + N + M }
}

fn main() effects { Console } {
  let v3: Vector[Int, 3] = [10, 20, 30]
  let v5: Vector[Int, 5] = [1, 2, 3, 4, 5]
  println(format("mod={}", module_const_n()))
  println(format("vlen={},{}", vec_len(v3), vec_len(v5)))
  println(format("vsum={}", vec_sum_plus_n(v3)))
  println(format("size={},{}", size[3](), size[5]()))
  println(format("add={},{}", add_n[3](10), add_n[5](10)))
  let g3 = size[3]
  let g5 = size[5]
  println(format("fnval={},{}", g3(), g5()))
  println(format("fwd={},{}", forwarded[3](), forwarded[5]()))
  let c3 = make_adder[3]()
  let c5 = make_adder[5]()
  println(format("clos={},{}", c3(100), c5(100)))
  println(format("shadow={}", shadow_local[4]()))
  println(format("branch={},{}", branching[3](0), branching[5](1)))
  let b3 = Buf[3] { seed: 7 }
  let b5 = Buf[5] { seed: 7 }
  println(format("impl={},{},{},{}", b3.cap(), b5.cap(), b3.weighted(), b3.plus[8]()))
}
"#;

const EXPECTED_SINGLE_STDOUT: &str = "\
mod=999
vlen=3,5
vsum=63
size=3,5
add=13,15
fnval=3,5
fwd=33,55
clos=103,105
shadow=4123
branch=4,15
impl=3,5,37,18
";

const CROSS_MOD_LIB: &str = r#"module dimlib

pub const N: Int = 999

pub fn lib_const_n() -> Int { N }

pub fn vec_n[const N: Nat](v: Vector[Int, N]) -> Int { N }

pub fn count[const N: Nat]() -> Int { N }

pub struct Ring[const N: Nat] {
  pub base: Int,
}

impl[const N: Nat] Ring[N] {
  pub fn slots(self: Self) -> Int { N }
  pub fn total(self: Self) -> Int { self.base + N }
}
"#;

const CROSS_MOD_MAIN: &str = r#"import dimlib

fn main() effects { Console } {
  let v: Vector[Int, 3] = [1, 2, 3]
  let r4 = dimlib.Ring[4] { base: 10 }
  let r7 = dimlib.Ring[7] { base: 10 }
  println(format(
    "lib_mod={} lib_vec={} lib_cnt={},{} ring={},{}",
    dimlib.lib_const_n(),
    dimlib.vec_n(v),
    dimlib.count[3](),
    dimlib.count[6](),
    r4.slots(),
    r7.total()
  ))
}
"#;

const EXPECTED_CROSS_MOD_STDOUT: &str = "lib_mod=999 lib_vec=3 lib_cnt=3,6 ring=4,17\n";

fn verify_program_across_all_targets(
    dir: &Path,
    stage: &Option<PathBuf>,
    entry: &str,
    expected_stdout: &str,
) {
    // 1. Core VM / default Stage 2 (`shiki run` and `shiki run --target interpreter`)
    for extra in [&[][..], &["--target", "interpreter"][..]] {
        let mut args = vec!["run"];
        args.extend_from_slice(extra);
        args.push(entry);
        let out = run_stage2(dir, stage, &args);
        assert!(
            out.status.success(),
            "Stage 2 Core VM {args:?} failed:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            expected_stdout,
            "Stage 2 Core VM {args:?} stdout mismatch"
        );
    }

    // 2. Native Core (`--target native --pipeline core`, zero fallback/handoff)
    {
        let trace = dir.join("trace_native.jsonl");
        let bin = dir.join("app_native");
        let mut cmd = shiki_cmd(dir, stage.as_deref());
        cmd.env("SHIKI_PIPELINE_TRACE", &trace).args([
            "build",
            entry,
            "--target",
            "native",
            "--pipeline",
            "core",
            "-o",
            bin.to_str().unwrap(),
        ]);
        let build = cmd.output().unwrap();
        assert!(
            build.status.success(),
            "Native Core build failed:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&build.stdout),
            String::from_utf8_lossy(&build.stderr)
        );
        assert_direct_stage2_core_trace(&read_trace(&trace), "native");
        let run = Command::new(&bin).output().unwrap();
        assert!(
            run.status.success(),
            "Native Core binary failed:\nstderr: {}",
            String::from_utf8_lossy(&run.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&run.stdout),
            expected_stdout,
            "Native Core stdout mismatch"
        );
    }

    // 3. JS Core (`--target js --pipeline core`, zero fallback/handoff)
    {
        let trace = dir.join("trace_js.jsonl");
        let js_out = dir.join("app.mjs");
        let mut cmd = shiki_cmd(dir, stage.as_deref());
        cmd.env("SHIKI_PIPELINE_TRACE", &trace).args([
            "build",
            entry,
            "--target",
            "js",
            "--pipeline",
            "core",
            "-o",
            js_out.to_str().unwrap(),
        ]);
        let build = cmd.output().unwrap();
        assert!(
            build.status.success(),
            "JS Core build failed:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&build.stdout),
            String::from_utf8_lossy(&build.stderr)
        );
        assert_direct_stage2_core_trace(&read_trace(&trace), "js");
        if tool_available("node") {
            let run = Command::new("node").arg(&js_out).output().unwrap();
            assert!(
                run.status.success(),
                "JS Core node run failed:\nstderr: {}",
                String::from_utf8_lossy(&run.stderr)
            );
            assert_eq!(
                String::from_utf8_lossy(&run.stdout),
                expected_stdout,
                "JS Core stdout mismatch"
            );
        }
    }

    // 4. WasmGC (`--target wasm-gc --pipeline core`, zero fallback/handoff)
    {
        let trace = dir.join("trace_wasmgc.jsonl");
        let wasm_out = dir.join("app_gc.wasm");
        let mut cmd = shiki_cmd(dir, stage.as_deref());
        cmd.env("SHIKI_PIPELINE_TRACE", &trace).args([
            "build",
            entry,
            "--target",
            "wasm-gc",
            "--pipeline",
            "core",
            "-o",
            wasm_out.to_str().unwrap(),
        ]);
        let build = cmd.output().unwrap();
        assert!(
            build.status.success(),
            "WasmGC Core build failed:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&build.stdout),
            String::from_utf8_lossy(&build.stderr)
        );
        assert_direct_stage2_core_trace(&read_trace(&trace), "wasm-gc");
        if tool_available("node") {
            let loader = wasm_out.with_extension("mjs");
            if loader.is_file() {
                let run = Command::new("node").arg(&loader).output().unwrap();
                assert!(
                    run.status.success(),
                    "WasmGC node run failed:\nstderr: {}",
                    String::from_utf8_lossy(&run.stderr)
                );
                assert_eq!(
                    String::from_utf8_lossy(&run.stdout),
                    expected_stdout,
                    "WasmGC stdout mismatch"
                );
            }
        }
    }

    // 5. WASI Preview 1 (`--target wasm --pipeline core`, zero fallback/handoff)
    {
        let trace = dir.join("trace_wasi.jsonl");
        let wasi_out = dir.join("app_wasi.wasm");
        let mut cmd = shiki_cmd(dir, stage.as_deref());
        cmd.env("SHIKI_PIPELINE_TRACE", &trace).args([
            "build",
            entry,
            "--target",
            "wasm",
            "--pipeline",
            "core",
            "-o",
            wasi_out.to_str().unwrap(),
        ]);
        let build = cmd.output().unwrap();
        assert!(
            build.status.success(),
            "WASI Core build failed:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&build.stdout),
            String::from_utf8_lossy(&build.stderr)
        );
        assert_direct_stage2_core_trace(&read_trace(&trace), "wasm");
        if tool_available("wasmtime") {
            let run = Command::new("wasmtime")
                .args([
                    "run",
                    "-W",
                    "gc=y,function-references=y,exceptions=y",
                    wasi_out.to_str().unwrap(),
                ])
                .output()
                .unwrap();
            assert!(
                run.status.success(),
                "WASI wasmtime run failed:\nstderr: {}",
                String::from_utf8_lossy(&run.stderr)
            );
            assert_eq!(
                String::from_utf8_lossy(&run.stdout),
                expected_stdout,
                "WASI stdout mismatch"
            );
        }
    }
}

#[test]
fn const_nat_positive_all_targets_single_file() {
    let Some(stage) = stage2_bin() else {
        eprintln!("skipping Stage 2 const Nat positive test (no Stage 2 binary)");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("main.shiki"), ALL_POSITIVE_SINGLE).unwrap();
    verify_program_across_all_targets(dir.path(), &stage, "main.shiki", EXPECTED_SINGLE_STDOUT);
}

#[test]
fn const_nat_positive_all_targets_cross_module() {
    let Some(stage) = stage2_bin() else {
        eprintln!("skipping Stage 2 const Nat cross-module test (no Stage 2 binary)");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("dimlib.shiki"), CROSS_MOD_LIB).unwrap();
    fs::write(dir.path().join("main.shiki"), CROSS_MOD_MAIN).unwrap();
    verify_program_across_all_targets(dir.path(), &stage, "main.shiki", EXPECTED_CROSS_MOD_STDOUT);
}

#[test]
fn const_nat_negative_diagnostics_and_legacy_refusal() {
    let Some(stage) = stage2_bin() else {
        eprintln!("skipping Stage 2 const Nat negative test (no Stage 2 binary)");
        return;
    };
    let dir = tempfile::tempdir().unwrap();

    let cases: &[(&str, &str, &str)] = &[
        (
            "assign_direct.shiki",
            "fn f[const N: Nat]() -> Int {\n  N = 1\n  N\n}\nfn main() {}\n",
            "SHK-T004",
        ),
        (
            "assign_compound.shiki",
            "fn f[const N: Nat]() -> Int {\n  N += 1\n  N\n}\nfn main() {}\n",
            "SHK-T004",
        ),
        (
            "assign_in_closure.shiki",
            "fn f[const N: Nat]() -> Int {\n  let g = fn() { N = 1 }\n  g()\n  N\n}\nfn main() {}\n",
            "SHK-T004",
        ),
        (
            "assign_in_impl.shiki",
            "struct B[const N: Nat] { x: Int }\nimpl[const N: Nat] B[N] {\n  fn bad(self: Self) -> Int {\n    N = 2\n    N\n  }\n}\nfn main() {}\n",
            "SHK-T004",
        ),
        (
            "type_mismatch.shiki",
            "fn f[const N: Nat]() -> String {\n  let s: String = N\n  s\n}\nfn main() {}\n",
            "SHK-T001",
        ),
        (
            "unconstrained_const_arg.shiki",
            "fn size[const N: Nat]() -> Int { N }\nfn main() -> Int { size() }\n",
            "SHK-T003",
        ),
        (
            "out_of_range_nat.shiki",
            "fn size[const N: Nat]() -> Int { N }\nfn main() -> Int { size[4294967296]() }\n",
            "SHK-T002",
        ),
    ];

    for (name, source, expected_code) in cases {
        fs::write(dir.path().join(name), source).unwrap();
        let out = run_stage2(dir.path(), &stage, &["check", name]);
        assert!(
            !out.status.success(),
            "{name} should fail type-checking with {expected_code}"
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains(expected_code),
            "{name}: expected {expected_code}, got:\n{stderr}"
        );
    }

    // `--pipeline legacy` must fail closed with SHK-B001.
    fs::write(dir.path().join("ok.shiki"), ALL_POSITIVE_SINGLE).unwrap();
    let legacy = run_stage2(
        dir.path(),
        &stage,
        &["run", "--pipeline", "legacy", "ok.shiki"],
    );
    assert!(!legacy.status.success(), "--pipeline legacy must fail");
    let stderr = String::from_utf8_lossy(&legacy.stderr);
    assert!(
        stderr.contains("SHK-B001") && stderr.contains("const generic value expression"),
        "expected SHK-B001 refusal for --pipeline legacy, got:\n{stderr}"
    );
}

#[test]
fn const_nat_stage0_only_fails_closed_with_shk_b002() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("free_fn.shiki"),
        "const N: Int = 999\nfn f[const N: Nat](v: Vector[Int, N]) -> Int { N }\nfn main() {}\n",
    )
    .unwrap();
    fs::write(
        dir.path().join("impl_method.shiki"),
        "struct B[const N: Nat] { x: Int }\nimpl[const N: Nat] B[N] { fn cap(self: Self) -> Int { N } }\nfn main() {}\n",
    )
    .unwrap();
    fs::write(
        dir.path().join("assign_only.shiki"),
        "fn bad[const N: Nat]() { N = 1 }\nfn main() {}\n",
    )
    .unwrap();
    fs::write(dir.path().join("dimlib.shiki"), CROSS_MOD_LIB).unwrap();
    fs::write(dir.path().join("cross.shiki"), CROSS_MOD_MAIN).unwrap();

    for file in [
        "free_fn.shiki",
        "impl_method.shiki",
        "assign_only.shiki",
        "cross.shiki",
    ] {
        let out = run_stage0(dir.path(), &["check", file]);
        assert!(
            !out.status.success(),
            "{file} must fail closed on Stage 0-only"
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("SHK-B002") && stderr.contains("const generic value expression"),
            "{file}: expected SHK-B002 const generic value expression, got:\n{stderr}"
        );
    }
}
