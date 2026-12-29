//! Phase 17.2a [A1] regression and cross-target tests for read-only `Int` value
//! references of `const N: Nat` inside function and method bodies (Issue #721,
//! ADR 0394):
//! - Standalone functions (`Vector[Int, N]` and zero-arg / non-vector-arg)
//! - `Instance.types` non-dedup invariant (`size[3]()` vs `size[5]()`,
//!   `add_n[3](10)` vs `add_n[5](10)`, generic function values `let f3 = size[3]`)
//! - Boundary Nat values (`0`, `4294967295`), contracts, record shorthand, f-strings
//! - `impl[const N: Nat]` methods, explicit & inferred method-level `const M: Nat`
//!   (including tensor-arg explicit `b.tag[3](t)` and inferred `b.width(v)` across
//!   all targets including WasmGC / WASI)
//! - Sized-container arithmetic & ops (`v + N`, `-v`, `v += N`, `v -= 1`,
//!   `v == w`, `format("{}", v)`, `format("{}", m)`)
//! - User-defined `struct Vector` and `struct Vector[A, B]` precedence (ADR 0107)
//! - `comptime.shiki` `params_of` shadowing regression (`const N: Int = 999`
//!   shadowed by `const N: Nat` returns concrete `3`, NEVER `999`) while preserving
//!   ADR 0099 constant-pattern matching (`const K = 7; let K = 99; match x { K => ... }`)
//! - Cross-module imported generic functions + shadowed-alias qualified indexing
//!   (`dimlib.arr[0]()`, `dimlib.arr[2 + 1]()`)
//! - Stage A / Stage B quantifier shadowing parity (`forall N: Int :: N == N` vs
//!   `forall x: Int :: x < N`)
//! - Direct Stage 2 Core route (zero handoff / zero legacy fallback, checking
//!   `e["event"]`) across Native Core, WasmGC, WASI, JS Core, and Core VM / default Stage 2
//! - Negative diagnostics (`SHK-T004` reassignment / `-=` / simultaneous assign,
//!   `SHK-T001` type mismatch, `SHK-T003` unconstrained const arg, `SHK-T002`
//!   `0x3`/`3i64`/`-1`/`4294967296`/non-Nat, `SHK-L002` huge literal,
//!   `SHK-T009` inferred zero-length vector `width([])`, `SHK-P001` trait const,
//!   `SHK-B002` Stage 0-only fail-closed, `SHK-B001` `--pipeline legacy`).
#![cfg(not(target_family = "wasm"))]

use serde_json::{Value, json};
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

fn read_trace(path: &Path) -> Value {
    let text = fs::read_to_string(path)
        .unwrap_or_else(|e| panic!("missing pipeline trace {}: {e}", path.display()));
    let line = text
        .lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or_else(|| panic!("empty pipeline trace {}", path.display()));
    serde_json::from_str(line).unwrap_or_else(|e| panic!("invalid trace JSON {e}: {line}"))
}

fn validate_direct_stage2_core_trace(row: &Value, target: &str) -> Result<(), String> {
    if row["actualRoute"] != "core" {
        return Err(format!(
            "{target}: expected actualRoute == \"core\", got {row}"
        ));
    }
    if row["frontend"] != "stage2" {
        return Err(format!(
            "{target}: expected frontend == \"stage2\", got {row}"
        ));
    }
    if let Some(events) = row.get("events").and_then(Value::as_array) {
        for e in events {
            let name = e
                .get("event")
                .and_then(Value::as_str)
                .ok_or_else(|| format!("{target}: trace event missing `event` field: {row}"))?;
            if matches!(
                name,
                "handoff" | "fallback" | "legacy_fallback" | "stage2_rejected"
            ) {
                return Err(format!(
                    "{target}: forbidden routing event `{name}` in {row}"
                ));
            }
        }
    }
    Ok(())
}

fn assert_direct_stage2_core_trace(row: &Value, target: &str) {
    if let Err(msg) = validate_direct_stage2_core_trace(row, target) {
        panic!("{msg}");
    }
}

fn tool_available(name: &str) -> bool {
    Command::new(name)
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
}

const ALL_POSITIVE_SINGLE: &str = r#"const N: Int = 999
const K: Int = 7

fn module_const_n() -> Int { N }

// ADR 0099: local `let K = 99` shadows expression `K`, while `match x { K => ... }`
// still matches the module constant `7`.
fn adr0099_pattern(x: Int) -> Int {
  let K = 99
  let local_k = K
  let hit = match x {
    K => 1,
    _ => 0,
  }
  local_k * 10 + hit
}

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

fn vec_ops[const N: Nat](v: Vector[Int, N]) -> String {
  let shifted = v + N
  let neg = -v
  let mut acc = v
  acc += N
  acc -= 1
  let eq1 = shifted == (v + N)
  let eq2 = neg == shifted
  format("{}|{}|{}|{}|{}", shifted, neg, acc, eq1, eq2)
}

fn mat_fmt[const R: Nat, const C: Nat](m: Matrix[Int, R, C]) -> String {
  let shifted = m + R
  let neg = -m
  format("{}|{}|{}", R * 10 + C, shifted, neg)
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

fn checked_contract[const N: Nat](x: Int) -> Int
  requires x < N
  ensures result >= N
{
  x + N
}

struct Wrap {
  n: Int,
}

fn shorthand_and_fstring[const n: Nat]() -> String {
  let w = Wrap { n }
  f"w={w.n},n={n}"
}

struct Buf[const N: Nat] {
  seed: Int,
}

impl[const N: Nat] Buf[N] {
  fn cap(self: Self) -> Int { N }
  fn weighted(self: Self) -> Int { self.seed + N * 10 }
  fn plus[const M: Nat](self: Self) -> Int { self.seed + N + M }
  fn width[const M: Nat](self: Self, v: Vector[Int, M]) -> Int { self.seed + N + M + v[0] }
}

fn main() effects { Console } {
  let v3: Vector[Int, 3] = [10, 20, 30]
  let v5: Vector[Int, 5] = [1, 2, 3, 4, 5]
  let m22: Matrix[Int, 2, 2] = [[1, 2], [3, 4]]
  println(format("mod={}", module_const_n()))
  println(format("pat={},{}", adr0099_pattern(7), adr0099_pattern(99)))
  println(format("vlen={},{}", vec_len(v3), vec_len(v5)))
  println(format("vsum={}", vec_sum_plus_n(v3)))
  println(format("vops={}", vec_ops(v3)))
  println(format("mfmt={}", mat_fmt(m22)))
  println(format("size={},{}", size[3](), size[5]()))
  println(format("bounds={},{}", size[0](), size[4294967295]()))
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
  println(format("contract={}", checked_contract[10](4)))
  println(format("misc={}", shorthand_and_fstring[6]()))
  let b3 = Buf[3] { seed: 7 }
  let b5 = Buf[5] { seed: 7 }
  println(format("impl={},{},{},{},{}", b3.cap(), b5.cap(), b3.weighted(), b3.plus[8](), b3.width(v5)))
}
"#;

const EXPECTED_SINGLE_STDOUT: &str = "\
mod=999
pat=991,990
vlen=3,5
vsum=63
vops=[13, 23, 33]|[-10, -20, -30]|[12, 22, 32]|true|false
mfmt=22|[[3, 4], [5, 6]]|[[-1, -2], [-3, -4]]
size=3,5
bounds=0,4294967295
add=13,15
fnval=3,5
fwd=33,55
clos=103,105
shadow=4123
branch=4,15
contract=14
misc=w=6,n=6
impl=3,5,37,18,16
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

pub struct Holder {
  pub arr: Array[fn() -> Int],
}
"#;

const CROSS_MOD_MAIN: &str = r#"import dimlib

fn main() effects { Console } {
  let v: Vector[Int, 3] = [1, 2, 3]
  let r4 = dimlib.Ring[4] { base: 10 }
  let r7 = dimlib.Ring[7] { base: 10 }
  let h = dimlib.Holder { arr: [fn() -> Int { 11 }, fn() -> Int { 22 }, fn() -> Int { 33 }, fn() -> Int { 44 }] }
  let q_const = dimlib.count[3]() + dimlib.count[6]()
  let dimlib = h
  let q_idx = dimlib.arr[0]() + dimlib.arr[2 + 1]()
  println(format(
    "lib_mod={} lib_vec={} lib_cnt={} ring={},{} qidx={}",
    dimlib_mod_val(),
    dimlib_vec_val(v),
    q_const,
    r4.slots(),
    r7.total(),
    q_idx
  ))
}

fn dimlib_mod_val() -> Int { dimlib.lib_const_n() }
fn dimlib_vec_val(v: Vector[Int, 3]) -> Int { dimlib.vec_n(v) }
"#;

const EXPECTED_CROSS_MOD_STDOUT: &str = "lib_mod=999 lib_vec=3 lib_cnt=9 ring=4,17 qidx=55\n";

const TENSOR_METHOD_PROGRAM: &str = r#"struct TagBox {
  bias: Int,
}

impl TagBox {
  fn tag[const M: Nat](self: Self, t: Tensor[F64, 2]) -> Int {
    self.bias + M + t.shape()[0]
  }
}

fn main() effects { Console } {
  let b = TagBox { bias: 100 }
  let t = Tensor[F64, 2]([1.0, 2.0])
  println(format("{},{}", b.tag[3](t), b.tag[5](t)))
}
"#;

const USER_VECTOR_PLAIN: &str = r#"struct Vector {
  x: Int,
}

impl Vector {
  fn to_array(self: Self) -> Array[Int] { [self.x] }
}

impl Neg for Vector {
  type Output = Vector
  fn neg(self: Self) -> Vector { Vector { x: -self.x } }
}

fn size[const N: Nat]() -> Int { N }

fn main() effects { Console } {
  let v = Vector { x: size[7]() }
  let neg_v = -v
  println(format("{},{},{}", v.x, neg_v.x, v.to_array()[0]))
}
"#;

const USER_VECTOR_GENERIC: &str = r#"struct Vector[A, B] {
  a: A,
  b: B,
}

impl[A, B] Vector[A, B] {
  fn first(self: Self) -> A { self.a }
  fn to_array(self: Self) -> Array[A] { [self.a] }
}

fn size[const N: Nat]() -> Int { N }

fn main() effects { Console } {
  let v = Vector[Int, String] { a: size[9](), b: "ok" }
  println(format("{},{},{}", v.first(), v.b, v.to_array()[0]))
}
"#;

fn verify_program_across_all_targets(
    dir: &Path,
    stage: &Option<PathBuf>,
    entry: &str,
    expected_stdout: &str,
) {
    // 1. Core VM / default Stage 2 (`shiki run` and `shiki run --target interpreter`)
    for (idx, extra) in [&[][..], &["--target", "interpreter"][..]]
        .iter()
        .enumerate()
    {
        let trace = dir.join(format!("trace_run_{idx}.jsonl"));
        let mut cmd = shiki_cmd(dir, stage.as_deref());
        cmd.env("SHIKI_PIPELINE_TRACE", &trace).arg("run");
        for a in *extra {
            cmd.arg(a);
        }
        cmd.arg(entry);
        let out = cmd.output().unwrap();
        assert!(
            out.status.success(),
            "Stage 2 Core VM {extra:?} failed:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert_direct_stage2_core_trace(&read_trace(&trace), "core-vm");
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            expected_stdout,
            "Stage 2 Core VM {extra:?} stdout mismatch"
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
fn direct_stage2_trace_validator_rejects_handoff_and_fallback() {
    let ok = json!({
        "actualRoute": "core",
        "frontend": "stage2",
        "events": [{"event": "output", "by": "stage2", "bytes": 123}]
    });
    assert!(validate_direct_stage2_core_trace(&ok, "js").is_ok());

    let handoff = json!({
        "actualRoute": "core",
        "frontend": "stage2",
        "events": [{"event": "handoff", "by": "stage2"}]
    });
    let err = validate_direct_stage2_core_trace(&handoff, "js").unwrap_err();
    assert!(err.contains("handoff"), "{err}");

    let fallback = json!({
        "actualRoute": "core",
        "frontend": "stage2",
        "events": [{"event": "fallback", "by": "stage2"}]
    });
    let err = validate_direct_stage2_core_trace(&fallback, "wasm").unwrap_err();
    assert!(err.contains("fallback"), "{err}");

    let stage0_frontend = json!({
        "actualRoute": "core",
        "frontend": "stage0",
        "events": []
    });
    let err = validate_direct_stage2_core_trace(&stage0_frontend, "js").unwrap_err();
    assert!(err.contains("frontend"), "{err}");

    let legacy_route = json!({
        "actualRoute": "legacy_fallback",
        "frontend": "stage2",
        "events": []
    });
    let err = validate_direct_stage2_core_trace(&legacy_route, "native").unwrap_err();
    assert!(err.contains("actualRoute"), "{err}");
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
fn const_nat_explicit_method_with_tensor_argument() {
    let Some(stage) = stage2_bin() else {
        eprintln!("skipping Stage 2 tensor-method test (no Stage 2 binary)");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("main.shiki"), TENSOR_METHOD_PROGRAM).unwrap();
    verify_program_across_all_targets(dir.path(), &stage, "main.shiki", "105,107\n");
}

#[test]
fn built_in_sized_methods_use_core_on_every_target() {
    let Some(stage) = stage2_bin() else { return };
    let dir = tempfile::tempdir().unwrap();
    let source = r#"
fn flip[const R: Nat, const C: Nat](a: Matrix[Int, R, C]) -> Matrix[Int, C, R] { assert a.rows() == R; a.transpose() }
fn main() effects { Console } {
  let a: Matrix[F64, 2, 3] = [[1.0, 2.0, 3.0], [4.0, 5.0, 6.0]]
  let b: Matrix[F64, 3, 2] = [[7.0, 8.0], [9.0, 10.0], [11.0, 12.0]]
  let c = a.matmul(b)
  let v: Vector[F64, 3] = [1.0, 2.0, 3.0]
  let w: Vector[F64, 3] = [4.0, 5.0, 6.0]
  let mv = a.mul_vec(v)
  println((c[0][0].round(), c[1][1].round(), v.dot(w).round(), mv[0].round(), mv[1].round()))
  let neg: Matrix[F64, 1, 1] = [[-0.0]]
  let one: Matrix[F64, 1, 1] = [[1.0]]
  let nan: Matrix[F64, 1, 1] = [[0.0 / 0.0]]
  let unit: Vector[F64, 1] = [1.0]
  let cancel: Matrix[F64, 1, 3] = [[1.0e20, -1.0e20, 1.0]]
  let ones: Matrix[F64, 3, 1] = [[1.0], [1.0], [1.0]]
  println((1.0 / neg.matmul(one)[0][0] < 0.0, 1.0 / neg.transpose()[0][0] < 0.0, 1.0 / neg.mul_vec(unit)[0] < 0.0, nan.matmul(one)[0][0].is_nan(), cancel.matmul(ones)[0][0] == 1.0))
  let d: Matrix[Int, 1, 2] = [[3, 4]]
  let x: Vector[F64, 2] = [3.0, 4.0]
  let y: Vector[F32, 3] = [16777216.0f32, 1.0f32, -16777216.0f32]
  let z: Vector[F64, 1] = [0.0 / 0.0]
  println((flip(d).rows(), flip(d).cols(), d.matmul(flip(d))[0][0], d[0].sum(), x.norm(), y.sum().to_f64(), z.dot(z).is_nan()))
  println((d.get(0), v.get(-1), d.iter().collect()))
  let lengths: Vector[Quantity[F32, Meter], 2] = [Quantity[F32, Meter](3.0f32), Quantity[F32, Meter](4.0f32)]
  println(lengths.norm())
}
"#;
    fs::write(dir.path().join("main.shiki"), source).unwrap();
    let expected = concat!(
        "(58, 154, 32, 14, 32)\n",
        "(true, true, true, true, true)\n",
        "(2, 1, 25, 7, 5, 0, true)\n",
        "(Some([3, 4]), None, [[3, 4]])\n",
        "5 Meter\n",
    );
    verify_program_across_all_targets(dir.path(), &stage, "main.shiki", expected);
    for target in ["jit", "wasip2"] {
        if target == "wasip2" && !tool_available("wasmtime") {
            continue;
        }
        let out = run_stage2(
            dir.path(),
            &stage,
            &[
                "run",
                "main.shiki",
                "--target",
                target,
                "--pipeline",
                "core",
            ],
        );
        assert!(out.status.success(), "{target}: {out:?}");
        assert_eq!(out.stdout, expected.as_bytes(), "{target}");
    }
}

#[test]
fn user_defined_vector_precedence_preserves_core_layout() {
    let Some(stage) = stage2_bin() else {
        eprintln!("skipping Stage 2 user Vector precedence test (no Stage 2 binary)");
        return;
    };
    let d1 = tempfile::tempdir().unwrap();
    fs::write(d1.path().join("main.shiki"), USER_VECTOR_PLAIN).unwrap();
    verify_program_across_all_targets(d1.path(), &stage, "main.shiki", "7,-7,7\n");

    let d2 = tempfile::tempdir().unwrap();
    fs::write(d2.path().join("main.shiki"), USER_VECTOR_GENERIC).unwrap();
    verify_program_across_all_targets(d2.path(), &stage, "main.shiki", "9,ok,9\n");
}

#[test]
fn quantifier_shadowing_stage_a_and_b_parity() {
    let Some(stage) = stage2_bin() else {
        eprintln!("skipping Stage 2 quantifier parity test (no Stage 2 binary)");
        return;
    };
    let dir = tempfile::tempdir().unwrap();

    // Quantifier-shadowed `forall N: Int :: N == N` is NOT requires_stage2.
    fs::write(
        dir.path().join("shadowed.shiki"),
        "fn f[const N: Nat](v: Vector[Int, N]) -> Int\n  requires forall N: Int :: N == N\n{\n  v.len()\n}\nfn main() effects { Console } {\n  let v: Vector[Int, 3] = [1, 2, 3]\n  println(f(v))\n}\n",
    )
    .unwrap();
    let legacy_ok = run_stage2(
        dir.path(),
        &stage,
        &["run", "--pipeline", "legacy", "shadowed.shiki"],
    );
    assert!(
        legacy_ok.status.success(),
        "quantifier-shadowed N must NOT require Stage 2, stderr:\n{}",
        String::from_utf8_lossy(&legacy_ok.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&legacy_ok.stdout), "3\n");

    // Unshadowed `forall x: Int :: x < N` IS requires_stage2 on both Stage A & Stage B.
    fs::write(
        dir.path().join("free.shiki"),
        "fn f[const N: Nat](v: Vector[Int, N]) -> Int\n  requires forall x: Int :: x < N\n{\n  v.len()\n}\nfn main() {}\n",
    )
    .unwrap();
    let legacy_refused = run_stage2(
        dir.path(),
        &stage,
        &["run", "--pipeline", "legacy", "free.shiki"],
    );
    assert!(!legacy_refused.status.success());
    let stderr = String::from_utf8_lossy(&legacy_refused.stderr);
    assert!(
        stderr.contains("SHK-B001") && stderr.contains("const generic value expression"),
        "expected SHK-B001 for unshadowed quantifier N, got:\n{stderr}"
    );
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
            "assign_compound_add.shiki",
            "fn f[const N: Nat]() -> Int {\n  N += 1\n  N\n}\nfn main() {}\n",
            "SHK-T004",
        ),
        (
            "assign_compound_sub.shiki",
            "fn f[const N: Nat]() -> Int {\n  N -= 1\n  N\n}\nfn main() {}\n",
            "SHK-T004",
        ),
        (
            "assign_simultaneous.shiki",
            "fn f[const N: Nat]() -> Int {\n  let mut x = 0\n  (N, x) = (1, 2)\n  x\n}\nfn main() {}\n",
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
        (
            "negative_nat.shiki",
            "fn size[const N: Nat]() -> Int { N }\nfn main() -> Int { size[-1]() }\n",
            "SHK-T002",
        ),
        (
            "hex_nat.shiki",
            "fn size[const N: Nat]() -> Int { N }\nfn main() -> Int { size[0x3]() }\n",
            "SHK-T002",
        ),
        (
            "suffixed_nat.shiki",
            "fn size[const N: Nat]() -> Int { N }\nfn main() -> Int { size[3i64]() }\n",
            "SHK-T002",
        ),
        (
            "non_nat_type_arg.shiki",
            "fn size[const N: Nat]() -> Int { N }\nfn main() -> Int { size[Int]() }\n",
            "SHK-T002",
        ),
        (
            "huge_literal_nat.shiki",
            "fn size[const N: Nat]() -> Int { N }\nfn main() -> Int { size[99999999999999999999]() }\n",
            "SHK-L002",
        ),
        (
            "inferred_zero_vector.shiki",
            "fn width[const N: Nat](v: Vector[Int, N]) -> Int { N }\nfn main() -> Int { width([]) }\n",
            "SHK-T009",
        ),
        (
            "trait_const_header.shiki",
            "trait Bad[const N: Nat] { fn get(self: Self) -> Int }\nfn main() {}\n",
            "SHK-P001",
        ),
        (
            "trait_const_method.shiki",
            "trait Bad { fn get[const N: Nat](self: Self) -> Int }\nfn main() {}\n",
            "SHK-P001",
        ),
        (
            "const_param_not_substituted_in_pattern.shiki",
            "const N: Int = 999\nfn f[const N: Nat](x: Int) -> Int {\n  match x {\n    N => 1,\n    _ => 0,\n  }\n}\nfn main() {}\n",
            "SHK-N001",
        ),
    ];

    for (name, source, expected_code) in cases {
        fs::write(dir.path().join(name), source).unwrap();
        let out = run_stage2(dir.path(), &stage, &["check", name]);
        assert!(
            !out.status.success(),
            "{name} should fail checking with {expected_code}"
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
