//! Portable explicit SIMD types `Simd[T, N]` (ADR 0328, #452): every target
//! prints the same bytes, traps with the same diagnostic, and the native
//! backend runs the lanes on packed hardware vectors.
#![cfg(not(target_family = "wasm"))]

use std::{fs, path::Path, process::Command, time::Instant};
use tempfile::tempdir;

fn shiki_command() -> Command {
    let mut command = Command::new(
        std::env::var_os("SHIKI_TEST_CLI").unwrap_or_else(|| env!("CARGO_BIN_EXE_shiki").into()),
    );
    command
        .env("RUSTC", "/nonexistent/rustc")
        .env("CARGO", "/nonexistent/cargo");
    command
}

fn write(dir: &Path, name: &str, source: &str) -> std::path::PathBuf {
    let path = dir.join(name);
    fs::write(&path, source).unwrap();
    path
}

/// Every lane type and operation of the surface, including `F32` and
/// fixed-width lanes, which the Core-only backends (`jit`, `wasm-gc`) do
/// not lower, as for scalar programs of those types.
const FULL: &str = r#"const LANES: Int = 8

fn dot(xs: Array[F64], ys: Array[F64]) -> F64 {
  let mut acc: Simd[F64, 4] = Simd.splat(0.0)
  let mut i = 0
  while i + 4 <= xs.len() {
    let a: Simd[F64, 4] = Simd.load(xs, i)
    let b: Simd[F64, 4] = Simd.load(ys, i)
    acc = a.fma(b, acc)
    i += 4
  }
  acc.reduce_add()
}

fn main() effects { Console } {
  let v: Simd[F32, LANES] = Simd.splat(1.5f32)
  let w = Simd.splat[F32, 8](0.25f32)
  let s = v + w * v - w / v
  println(s)
  println(s.reduce_add())
  println((-s).abs().sqrt())
  println(v.min(w).max(Simd.splat(0.5f32)))
  let m = v.lanes_gt(w)
  println(m.all())
  println(m.not().any())
  println(Simd.select(m, w, v))
  let xs = [1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0]
  println(dot(xs, xs))
  let mut out = [0.0, 0.0, 0.0, 0.0, 0.0, 0.0]
  let q: Simd[F64, 4] = Simd.load(xs, 2)
  out = q.store(out, 1)
  println(out)
  out = Simd.store(out, 2, Simd.fma(q, q, q))
  println(out)
  println(q[1])
  println(q.len())
  println(q.replace(0, 9.0).to_array())
  let u: Simd[U8, 16] = Simd.splat(7)
  println((u * u).reduce_max())
  let i: Simd[I16, 4] = Simd.load([1i16, -2i16, 3i16, -4i16], 0)
  println(i.abs().reduce_mul())
  println(i.lanes_lt(Simd.splat(0i16)).and(i.lanes_ne(Simd.splat(-4i16))))
  let r: Result[Simd[I32, 4], String] = Simd.from_array([1, 2, 3])
  println(r)
  let ok: Result[Simd[I64, 2], String] = Simd.from_array([5, 6])
  println(ok)
  let mut z: Simd[Int, 2] = Simd.splat(1)
  z += Simd.splat(2)
  println(z)
  println(z == Simd.splat(3))
  println(Simd.splat[F64, 2](0.0 / 0.0).reduce_min())
}
"#;

const FULL_OUTPUT: &str = "\
[1.7083334, 1.7083334, 1.7083334, 1.7083334, 1.7083334, 1.7083334, 1.7083334, 1.7083334]
13.666666
[1.3070322, 1.3070322, 1.3070322, 1.3070322, 1.3070322, 1.3070322, 1.3070322, 1.3070322]
[0.5, 0.5, 0.5, 0.5, 0.5, 0.5, 0.5, 0.5]
true
false
[0.25, 0.25, 0.25, 0.25, 0.25, 0.25, 0.25, 0.25]
204
[0, 3, 4, 5, 6, 0]
[0, 3, 12, 20, 30, 42]
4
4
[9, 4, 5, 6]
49
24
[false, true, false, false]
Err(\"Simd.from_array expected 4 lanes, got 3\")
Ok([5, 6])
[3, 3]
true
NaN
";

/// `F64`, `Int` and `Bool` lanes: lowered to Core IR on every backend.
const CORE: &str = r#"fn dot(xs: Array[F64], ys: Array[F64]) -> F64 {
  let mut acc: Simd[F64, 4] = Simd.splat(0.0)
  let mut i = 0
  while i + 4 <= xs.len() {
    let a: Simd[F64, 4] = Simd.load(xs, i)
    let b: Simd[F64, 4] = Simd.load(ys, i)
    acc = a.fma(b, acc)
    i += 4
  }
  acc.reduce_add()
}

fn main() effects { Console } {
  let xs = [1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.5]
  println(dot(xs, xs))
  let k: Simd[Int, 4] = Simd.load([1, 2, 3, 4], 0)
  let m = k.lanes_ge(Simd.splat(3))
  println(Simd.select(m, k, -k))
  println((k * k).reduce_add())
  println(m.any())
  println(m.or(m.not()).all())
  let f: Simd[F64, 2] = Simd.splat(2.0)
  println((f.sqrt() * f.sqrt() - f).abs().reduce_max() < 0.000001)
  println((f / Simd.splat(0.0)).to_array())
  println(Simd.store([0, 0, 0, 0, 0], 1, k))
  // (1 + 2^-27) * (1 - 2^-27) rounds to 1. A fused operation gives -2^-54.
  let a = Simd.splat[F64, 2](1.0000000074505806)
  let b = Simd.splat[F64, 2](0.9999999925494194)
  println(a.fma(b, Simd.splat(-1.0))[0] == 0.0)
}
"#;

const CORE_OUTPUT: &str = "\
212.25
[-1, -2, 3, 4]
30
true
true
true
[inf, inf]
[0, 1, 2, 3, 4]
true
";

fn run(path: &Path, target: &str) -> std::process::Output {
    shiki_command()
        .arg("run")
        .arg(path)
        .args(["--target", target])
        .output()
        .unwrap()
}

#[test]
fn every_lane_type_agrees_on_every_target_that_lowers_it() {
    let dir = tempdir().unwrap();
    let path = write(dir.path(), "full.shiki", FULL);
    build_and_run(&path, FULL_OUTPUT.as_bytes());
    for target in ["interpreter", "native", "wasm", "js"] {
        let out = run(&path, target);
        assert!(out.status.success(), "{target}: {out:?}");
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            FULL_OUTPUT,
            "{target}"
        );
        assert!(out.stderr.is_empty(), "{target}: {out:?}");
    }
}

#[test]
fn simd_typing_accepts_nested_timeouts() {
    let dir = tempdir().unwrap();
    let source = r#"fn now() -> Result[Int, String] { Ok(0) }
fn sleep(ms: Int) -> Result[Unit, String] { Ok(()) }
async fn work(x: Int) -> Int effects { Async } {
  let v: Simd[Int, 4] = Simd.splat(x)
  v.reduce_add()
}
async fn main() effects { Async, Console } {
  println(await Clock.handle(Task.timeout(200, Task.timeout(100, work(3))), now, now, sleep))
}
"#;
    let path = write(dir.path(), "nested.shiki", source);
    for target in ["interpreter", "native", "wasm", "js"] {
        let out = run(&path, target);
        assert!(out.status.success(), "{target}: {out:?}");
        assert_eq!(out.stdout, b"Ok(Ok(12))\n", "{target}");
        assert!(out.stderr.is_empty(), "{target}: {out:?}");
    }
}

#[test]
fn core_lanes_agree_on_all_six_targets() {
    let dir = tempdir().unwrap();
    let path = write(dir.path(), "core.shiki", CORE);
    for target in ["interpreter", "native", "jit", "wasm", "wasm-gc", "js"] {
        let out = run(&path, target);
        assert!(out.status.success(), "{target}: {out:?}");
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            CORE_OUTPUT,
            "{target}"
        );
        assert!(out.stderr.is_empty(), "{target}: {out:?}");
    }
}

/// NaN lanes follow the scalar methods (`F64.min` ignores a NaN operand)
/// and make `==` false; `Int` lane methods lower to Core comparisons.
const NAN: &str = r#"fn twice(v: Simd[F64, 2]) -> Simd[F64, 2] {
  v + v
}
fn main() effects { Console } {
  let n = 0.0 / 0.0
  let a: Simd[F64, 2] = Simd.load([n, 1.0], 0)
  let b: Simd[F64, 2] = Simd.load([1.0, n], 0)
  println(a.min(b))
  println(a.max(b))
  println(b.reduce_min())
  println(a.reduce_max())
  println(twice(a) == twice(a))
  let c = a
  println(c[1] + a[1])
  let k: Simd[Int, 4] = Simd.load([4, -3, 2, 9], 0)
  println(k.min(Simd.splat(0)).reduce_min())
  println(k.abs().reduce_max())
  println(k / Simd.splat(2))
}
"#;

#[test]
fn nan_lanes_and_int_methods_agree_on_all_six_targets() {
    let dir = tempdir().unwrap();
    let path = write(dir.path(), "nan.shiki", NAN);
    for target in ["interpreter", "native", "jit", "wasm", "wasm-gc", "js"] {
        let out = run(&path, target);
        assert!(out.status.success(), "{target}: {out:?}");
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            "[1, 1]\n[1, 1]\n1\n1\nfalse\n2\n-3\n9\n[2, -1, 1, 4]\n",
            "{target}"
        );
    }
}

#[test]
fn lane_traps_are_the_scalar_traps_on_every_target() {
    let dir = tempdir().unwrap();
    let cases = [
        (
            "overflow.shiki",
            "fn main() effects { Console } {\n  let a: Simd[Int, 4] = Simd.splat(9223372036854775807)\n  println((a + Simd.splat(1)).reduce_add())\n}\n",
            "SHK-R001",
        ),
        (
            "bounds.shiki",
            "fn main() effects { Console } {\n  let a: Simd[F64, 4] = Simd.load([1.0, 2.0, 3.0], 0)\n  println(a)\n}\n",
            "SHK-R007",
        ),
        (
            "store.shiki",
            "fn main() effects { Console } {\n  let a: Simd[Int, 2] = Simd.splat(1)\n  println(a.store([0, 0], 1))\n}\n",
            "SHK-R007",
        ),
    ];
    for (name, source, code) in cases {
        let path = write(dir.path(), name, source);
        let mut first = None;
        for target in ["interpreter", "native", "jit", "wasm", "wasm-gc", "js"] {
            let out = run(&path, target);
            assert!(!out.status.success(), "{name} {target}: {out:?}");
            let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
            let line = stderr.lines().next().unwrap_or_default().to_owned();
            assert!(line.contains(code), "{name} {target}: {stderr}");
            assert_eq!(
                first.get_or_insert_with(|| line.clone()),
                &line,
                "{name} {target}"
            );
        }
    }
}

/// Loads, stores and selections keep packed arrays packed. A shared array is
/// copied, a unique one is updated in place, and the lane that overflows
/// first is the one reported.
const MOVES: &str = r#"fn main() effects { Console } {
  let mut xs: Array[F64] = []
  let mut ks: Array[Int] = []
  for i in 0..<19 {
    xs = xs.push(i.to_f64() / 3.0)
    ks = ks.push(i * i - 40)
  }
  let kept = xs
  let mut i = 0
  while i + 8 <= xs.len() {
    let v: Simd[F64, 8] = Simd.load(xs, i)
    xs = (v * v - Simd.splat(1.5)).store(xs, i)
    i += 8
  }
  println(kept)
  println(xs)
  let a: Simd[Int, 16] = Simd.load(ks, 3)
  let mask = a.lanes_lt(Simd.splat(0))
  ks = Simd.select(mask, -a, a + Simd.iota()).store(ks, 1)
  println(ks)
  println(a.replace(15, 7).to_array())
  println(a)
  println(mask.any())
  // The lanes are written over the array they were loaded from.
  let low: Simd[F64, 4] = Simd.load(xs, 0)
  xs = low.store(xs, 2)
  println(xs)
}
"#;

#[test]
fn packed_lane_moves_agree_on_all_six_targets() {
    let dir = tempdir().unwrap();
    let path = write(dir.path(), "moves.shiki", MOVES);
    let reference = run(&path, "interpreter");
    assert!(reference.status.success(), "{reference:?}");
    assert_eq!(
        String::from_utf8_lossy(&reference.stdout).lines().count(),
        7
    );
    for target in ["native", "jit", "wasm", "wasm-gc", "js"] {
        let out = run(&path, target);
        assert!(out.status.success(), "{target}: {out:?}");
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&reference.stdout),
            "{target}"
        );
    }
}

/// Two lanes fail in different ways. The report names the first one, after
/// the output that came before the operation.
#[test]
fn the_first_failing_lane_is_reported() {
    let dir = tempdir().unwrap();
    for (name, first, second) in [
        ("zero", "1, 0", "-9223372036854775807 - 1, -1"),
        ("range", "-9223372036854775807 - 1, -1", "1, 0"),
    ] {
        let [x0, y0] = [0, 1].map(|i| first.split(", ").nth(i).unwrap());
        let [x1, y1] = [0, 1].map(|i| second.split(", ").nth(i).unwrap());
        let source = format!(
            "fn main() effects {{ Console }} {{\n  println(\"before\")\n  let a: Simd[Int, 8] = Simd.load([6, 6, 6, 6, 6, {x0}, {x1}, 6], 0)\n  let b: Simd[Int, 8] = Simd.load([2, 2, 2, 2, 2, {y0}, {y1}, 2], 0)\n  println(a / b)\n}}\n"
        );
        let path = write(dir.path(), &format!("{name}.shiki"), &source);
        let code = if name == "zero" {
            "SHK-R002"
        } else {
            "SHK-R001"
        };
        for target in ["interpreter", "native", "jit"] {
            let out = run(&path, target);
            assert!(!out.status.success(), "{name} {target}: {out:?}");
            assert_eq!(out.stdout, b"before\n", "{name} {target}");
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert!(stderr.contains(code), "{name} {target}: {stderr}");
        }
    }
}

#[test]
fn user_functions_named_like_kernels_keep_their_own_signatures_and_bodies() {
    let dir = tempdir().unwrap();
    let unary = "fn __simd_add_Int(a: Array[Int]) -> Int { a.len() }";
    let binary = "fn __simd_add_Int(a: Array[Int], b: Array[Int]) -> Array[Int] { [999] }";
    for (local, imported, calls) in [
        (
            unary,
            binary,
            "println(__simd_add_Int(xs))\n  println(other.__simd_add_Int(xs, xs))",
        ),
        (
            binary,
            unary,
            "println(other.__simd_add_Int(xs))\n  println(__simd_add_Int(xs, xs))",
        ),
    ] {
        write(
            dir.path(),
            "other.shiki",
            &format!("pub {imported}\npub fn __simd_splat(x: Int, n: Int) -> Int {{ x - n }}\n"),
        );
        for (lanes, suffix) in [
            ("", ""),
            (
                "let v = Simd.splat[Int, 2](4)\n  println(v + v)",
                "[8, 8]\n",
            ),
        ] {
            let source = format!(
                r#"import other
{local}
fn __simd_splat(x: Int, n: Int) -> Int {{ x + n }}
fn main() effects {{ Console }} {{
  let xs = [1, 2, 3]
  {calls}
  println(__simd_splat(7, 2))
  println(other.__simd_splat(7, 2))
  {lanes}
}}
"#
            );
            let path = write(dir.path(), "main.shiki", &source);
            for target in ["interpreter", "native", "jit", "js", "wasm", "wasm-gc"] {
                let out = run(&path, target);
                assert!(out.status.success(), "{target} {source}: {out:?}");
                assert_eq!(
                    String::from_utf8_lossy(&out.stdout),
                    format!("3\n[999]\n9\n5\n{suffix}"),
                    "{target} {source}"
                );
            }
        }
    }
}

#[test]
fn explicit_static_lane_counts_are_checked_with_and_without_all() {
    let dir = tempdir().unwrap();
    for call in [
        "Simd.splat[Int, 3](42)",
        "{ let x: Simd[Int, 2] = Simd.splat[Int, 3](42); x }",
        "Simd.splat[Int, 0](1)",
        "Simd.splat[F64, 128](1.5)",
        "Simd.load[Int, 3]([1, 2, 3], 0)",
        "Simd.from_array[Int, 3]([1, 2, 3])",
    ] {
        let path = write(
            dir.path(),
            "bad.shiki",
            &format!("fn main() {{ let v = {call} }}\n"),
        );
        for flags in [&[][..], &["--all"][..]] {
            let out = shiki_command()
                .arg("check")
                .arg(&path)
                .args(flags)
                .output()
                .unwrap();
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert!(
                !out.status.success()
                    && stderr.contains("SHK-T002")
                    && stderr.contains("power of two"),
                "{call} {flags:?}: {out:?}"
            );
        }
    }
}

#[test]
fn invalid_lane_types_and_counts_are_type_errors() {
    let dir = tempdir().unwrap();
    let cases = [
        (
            "let v: Simd[String, 4] = Simd.splat(\"a\")",
            "SHK-T002",
            "not String",
        ),
        (
            "let v: Simd[F64, 3] = Simd.splat(1.0)",
            "SHK-T002",
            "power of two",
        ),
        ("let v: Simd[F64, 0] = Simd.splat(1.0)", "SHK-T002", "not 0"),
        (
            "let v: Simd[F64, 128] = Simd.splat(1.0)",
            "SHK-T002",
            "not 128",
        ),
        (
            "let v: Simd[Bool, 4] = Simd.splat(true)\n  let w = v + v",
            "SHK-T001",
            "numeric lanes",
        ),
        (
            "let v: Simd[U8, 4] = Simd.splat(1)\n  let w = -v",
            "SHK-T001",
            "signed",
        ),
        (
            "let v: Simd[F64, 4] = Simd.splat(1.0)\n  let w: Simd[F64, 8] = v",
            "SHK-T001",
            "",
        ),
    ];
    for (i, (body, code, text)) in cases.into_iter().enumerate() {
        let path = write(
            dir.path(),
            &format!("bad{i}.shiki"),
            &format!("fn main() effects {{ Console }} {{\n  {body}\n}}\n"),
        );
        let out = shiki_command().arg("check").arg(&path).output().unwrap();
        assert!(!out.status.success(), "{body}: {out:?}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains(code) && stderr.contains(text),
            "{body}: {stderr}"
        );
    }
}

#[test]
fn a_program_may_declare_its_own_simd() {
    let dir = tempdir().unwrap();
    let path = write(
        dir.path(),
        "own.shiki",
        "struct Simd { x: Int }\nfn main() effects { Console } {\n  println(Simd { x: 3 }.x)\n}\n",
    );
    let out = run(&path, "interpreter");
    assert!(out.status.success(), "{out:?}");
    assert_eq!(out.stdout, b"3\n");
}

/// The ADR 0328 benchmark: the same dot product, scalar and in lanes, as
/// native executables. Timing is printed, not asserted; the results must
/// be identical.
#[test]
fn native_dot_product_benchmark() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../benchmarks/simd");
    let dir = tempdir().unwrap();
    let mut outputs = vec![];
    for name in [
        "dot_scalar",
        "dot_simd_f64x4",
        "dot_simd_f64x8",
        "dot_simd_f32x8",
    ] {
        let exe = dir.path().join(name);
        let out = shiki_command()
            .arg("build")
            .arg(root.join(format!("{name}.shiki")))
            .args(["--target", "native", "-o"])
            .arg(&exe)
            .output()
            .unwrap();
        assert!(out.status.success(), "{name}: {out:?}");
        let start = Instant::now();
        let out = Command::new(&exe).output().unwrap();
        let elapsed = start.elapsed();
        assert!(out.status.success(), "{name}: {out:?}");
        eprintln!("{name}: {elapsed:?}");
        outputs.push(out.stdout);
    }
    assert_eq!(outputs[0], b"16380625\n");
    assert!(outputs.iter().all(|o| o == &outputs[0]), "{outputs:?}");
}

#[test]
fn guest_nan_in_simd_sqrt() {
    let dir = tempdir().unwrap();
    let path = write(
        dir.path(),
        "negative_nan.shiki",
        r#"
fn main() effects { Console } {
  let n = -(0.0 / 0.0)
  let v: Simd[F64, 4] = Simd.splat(n)
  println(v.sqrt()[2].to_bits())
}
"#,
    );
    build_and_run(&path, b"9221120237041090560\n");
    for target in ["interpreter", "native"] {
        let out = run(&path, target);
        assert!(out.status.success(), "{target}: {out:?}");
        assert_eq!(out.stdout, b"9221120237041090560\n", "{target}");
    }
}

#[test]
fn built_vectors_run_as_native_and_direct_wasi() {
    let dir = tempdir().unwrap();
    write(
        dir.path(),
        "vectors.shiki",
        r#"module vectors
pub fn lanes() -> Simd[Int, 4,] {
  let mut v = Simd.load[Int, 4]([1, 2, 3, 4], 0)
  v += Simd.splat(1)
  v
}
"#,
    );
    let source = write(
        dir.path(),
        "main.shiki",
        r#"import vectors
fn main() effects { Console } {
  let v = vectors.lanes()
  println((v + v).to_array())
  let f: Simd[F64, 4] = Simd.splat(1.5)
  println(f.fma(f, f).reduce_add())
}
"#,
    );
    build_and_run(&source, b"[4, 6, 8, 10]\n15\n");
}

fn build_and_run(source: &Path, expected: &[u8]) {
    let dir = tempdir().unwrap();
    for target in ["native", "wasm", "wasip2"] {
        let artifact = dir.path().join(format!("output-{target}"));
        let trace = dir.path().join(format!("{target}.json"));
        let out = shiki_command()
            .env("SHIKI_PIPELINE_TRACE", &trace)
            .args(["build", "--target", target])
            .arg(source)
            .arg("-o")
            .arg(&artifact)
            .output()
            .unwrap();
        assert!(out.status.success(), "{target}: {out:?}");
        let trace: serde_json::Value = serde_json::from_slice(&fs::read(trace).unwrap()).unwrap();
        assert_eq!(trace["actualRoute"], "core", "{trace}");
        let out = if target == "native" {
            Command::new(&artifact).output().unwrap()
        } else {
            let run = run(source, target);
            assert!(run.status.success(), "{target}: {run:?}");
            assert_eq!(run.stdout, expected);
            Command::new("wasmtime").arg(&artifact).output().unwrap()
        };
        assert!(out.status.success(), "{target}: {out:?}");
        assert_eq!(out.stdout, expected, "{target}");
    }
}

#[test]
fn fixed_and_narrow_lane_extrema_build() {
    let dir = tempdir().unwrap();
    let source = write(
        dir.path(),
        "extrema.shiki",
        r#"fn main() effects { Console } {
  let f: Simd[F32, 2] = Simd.splat(1.5f32)
  let i: Simd[I32, 2] = Simd.load([-4i32, 3i32], 0)
  println((f.max(f).reduce_min(), i.abs().reduce_max(), i.min(i).reduce_min()))
}
"#,
    );
    build_and_run(&source, b"(1.5, 4, -4)\n");
}

#[test]
fn simd_and_comptime_closures_share_the_host_checker() {
    let dir = tempdir().unwrap();
    let source = write(
        dir.path(),
        "combined.shiki",
        r#"fn main() effects { Console } {
  let a = comptime { [1, 2].iter().map(fn(x: Int) { x * 2 }).collect() }
  let v: Simd[Int, 2] = Simd.load(a, 0)
  println(v)
}
"#,
    );
    let out = run(&source, "interpreter");
    assert!(out.status.success(), "{out:?}");
    assert_eq!(out.stdout, b"[2, 4]\n");
}

#[test]
fn wasi_vectors_keep_written_sites_and_debug_labels() {
    let dir = tempdir().unwrap();
    for (text, site) in [
        (
            "fn main() effects { Console } {\n  let v: Simd[Int, 2] = Simd.splat(3)\n  let idx = 2\n\n  println(v[idx])\n}\n",
            ":5:13:",
        ),
        (
            "fn main() effects { Console } {\n  let v: Simd[Int, 2] = Simd.splat(3); let idx = 2;                              println(v[idx])\n}\n",
            ":2:92:",
        ),
    ] {
        let source = write(dir.path(), "bounds.shiki", text);
        for target in ["wasm", "wasip2"] {
            let out = run(&source, target);
            let err = String::from_utf8_lossy(&out.stderr);
            assert!(
                !out.status.success() && err.contains(&format!("{site} error[SHK-R007]")),
                "{target}: {out:?}"
            );
        }
    }
    let source = write(
        dir.path(),
        "debug.shiki",
        r#"fn main() effects { Console } {
  let v: Simd[Int, 2] = Simd.splat(3)
  println(dbg!(v[0]))
}
"#,
    );
    for target in ["wasm", "wasip2"] {
        let out = run(&source, target);
        assert!(
            out.status.success()
                && String::from_utf8_lossy(&out.stderr).contains("debug.shiki:3] v[0] = 3"),
            "{target}: {out:?}"
        );
    }
}

#[test]
fn fma_loop_scalarizes_and_js_takes_core() {
    let dir = tempdir().unwrap();
    let path = write(
        dir.path(),
        "loop.shiki",
        r#"fn main() effects { Console } {
  let a = [1.0, 2.0, 3.0, 4.0]
  let mut acc: Simd[F64, 4] = Simd.splat(0.0)
  for i in 0..<1000 {
    let v: Simd[F64, 4] = Simd.load(a, 0)
    acc = v.fma(v, acc)
  }
  println(acc.reduce_add())
}
"#,
    );
    for target in ["native", "js"] {
        let mut cmd = shiki_command();
        cmd.env("SHIKI_FRONTEND", "stage0")
            .args(["run", "--target", target, "--pipeline", "core"])
            .arg(&path);
        if target == "native" {
            cmd.env("SHIKI_NATIVE_COUNTS", "full");
        }
        let out = cmd.output().unwrap();
        assert!(out.status.success(), "{target}: {out:?}");
        assert_eq!(out.stdout, b"30000\n");
        if target == "native" {
            let text = String::from_utf8_lossy(&out.stderr);
            let count = |field: &str| {
                text.split_whitespace()
                    .find_map(|word| word.strip_prefix(field)?.parse::<usize>().ok())
                    .unwrap_or_else(|| panic!("{text}"))
            };
            assert_eq!(count("realloc_count="), 0, "{text}");
            assert!(
                count("alloc_count=") < 10 && count("frame_count=") < 10,
                "{text}"
            );
            assert_eq!(count("alloc_count="), count("free_count="));
        }
    }
}

#[test]
fn scalarized_lanes_keep_signed_zero_and_reduce_left_to_right() {
    let dir = tempdir().unwrap();
    let path = write(
        dir.path(),
        "bits.shiki",
        r#"fn main() effects { Console } {
  let z = Simd.splat[F64, 4](-0.0)
  println(1.0 / z.reduce_add())
  let a = Simd.load[F64, 4]([1.0e30, 1.0, -1.0e30, 1.0], 0)
  println(a.reduce_add())
  let b = Simd.select(a.lanes_gt(z), z, a)
  println(1.0 / b[1])
  println(1.0 / b.abs()[1])
  println(b[2] == a[2])
}
"#,
    );
    for target in ["interpreter", "native", "wasm-gc", "wasm", "js"] {
        let out = run(&path, target);
        assert!(out.status.success(), "{target}: {out:?}");
        assert_eq!(out.stdout, b"-inf\n1\n-inf\ninf\ntrue\n", "{target}");
    }
}

#[test]
fn fixed_integer_overflow_uses_the_scalar_trap() {
    let dir = tempdir().unwrap();
    for (lane, max, one) in [
        ("I32", "2147483647", "1i32"),
        ("I64", "9223372036854775807", "1"),
    ] {
        let source = format!(
            r#"fn main() effects {{ Console }} {{
  let a: Simd[{lane}, 4] = Simd.splat({max})
  println((a + Simd.splat({one})).reduce_add())
}}
"#
        );
        let path = write(dir.path(), &format!("{lane}.shiki"), &source);
        for target in ["interpreter", "native", "wasm-gc", "wasm", "js"] {
            // Stage 0 WasmGC does not lower scalar I32 (ADR 0328).
            if lane == "I32" && target == "wasm-gc" {
                continue;
            }
            let out = run(&path, target);
            assert!(
                !out.status.success() && String::from_utf8_lossy(&out.stderr).contains("SHK-R001"),
                "{lane} {target}: {out:?}"
            );
        }
    }
}

#[test]
fn mixed_width_array_join_keeps_the_written_bounds_check() {
    let dir = tempdir().unwrap();
    let path = write(
        dir.path(),
        "mixed.shiki",
        r#"fn get(flag: Bool) -> Int {
  let v = if flag { Simd.iota[Int, 2]().to_array() } else { Simd.iota[Int, 4]().to_array() }
  v[3]
}
fn main() effects { Console } {
  println(get(false))
  println(get(true))
}
"#,
    );
    for target in ["interpreter", "native", "js", "wasm-gc", "wasm", "wasip2"] {
        let out = run(&path, target);
        assert_eq!(out.stdout, b"3\n", "{target}: {out:?}");
        assert!(
            !out.status.success()
                && String::from_utf8_lossy(&out.stderr)
                    .contains("mixed.shiki:3:5: error[SHK-R007]"),
            "{target}: {out:?}"
        );
    }
}

#[test]
fn simd_fma_with_tensor_and_struct_defaults_matches_interpreter() {
    let dir = tempdir().unwrap();
    for (declaration, scale) in [
        ("", "2.0"),
        ("struct Box { pub scale: F64 = 2.0 }", "Box { .. }.scale"),
        ("", "Tensor[F64, 2, 2]([2.0, 1.0, 3.0, 4.0]).data()[0]"),
    ] {
        let source = format!(
            r#"{declaration}
fn main() effects {{ Console }} {{
  let scale = {scale}
  let a = Simd.splat[F64, 4](scale)
  let b = Simd.load[F64, 4]([1.0, 2.0, 3.0, 4.0], 0)
  let c = Simd.fma(a, b, a)
  println(c.reduce_add())
}}
"#
        );
        let path = write(dir.path(), "fma.shiki", &source);
        let reference = run(&path, "interpreter");
        assert!(reference.status.success(), "{scale}: {reference:?}");
        assert_eq!(reference.stdout, b"28\n");
        for target in ["jit", "wasm-gc", "native", "wasm", "wasip2"] {
            let out = run(&path, target);
            assert!(out.status.success(), "{scale} {target}: {out:?}");
            assert_eq!(out.stdout, reference.stdout, "{scale} {target}");
        }
    }
}

#[test]
fn simd_with_tensor_keeps_written_trap_positions() {
    let dir = tempdir().unwrap();
    let path = write(
        dir.path(),
        "bounds.shiki",
        r#"fn main() effects { Console } {
  let t = Tensor[F64, 2, 2]([1.0, 2.0, 3.0, 4.0])
  let a = Simd.load[F64, 4](t.data(), 0)
  let i = 5
  println(a[i])
}
"#,
    );
    for target in ["interpreter", "jit", "wasm-gc"] {
        let out = run(&path, target);
        assert!(
            !out.status.success()
                && String::from_utf8_lossy(&out.stderr)
                    .contains("bounds.shiki:5:13: error[SHK-R007]"),
            "{target}: {out:?}"
        );
    }
}

#[test]
fn jit_simd_trap_uses_written_offsets_across_parameter_defaults() {
    let dir = tempdir().unwrap();
    let source = r#"struct Box { pub scale: F64 = 2.0 } // 前
fn f(a: Int, bbbb: Int = 1000000, cccc: Int = 2000000, dddd: Int = 3000000) -> Int { a }
fn at(xs: Array[Int], i: Int) -> Int {
  xs[i] // 後
}
fn main() effects { Console } {
  let v = Simd.splat[F64, 4](Box { .. }.scale)
  println(v.reduce_add())
  println(at([f(1)], 0))
  println(at([f(1)], 3))
}
"#;
    // The frozen parser lacks parameter defaults. Exercise the same
    // source displacement via dbg! expansion on a seed-only checkout.
    let stage = std::env::var_os("SHIKI_TEST_STAGE2");
    let seed;
    let source = if cfg!(shiki_embedded_stage2)
        || stage.is_some()
        || std::env::var_os("SHIKI_STAGE2_BIN").is_some()
        || std::env::var_os("SHIKI_TEST_CLI").is_some()
    {
        source
    } else {
        seed = source.replace(
            source.lines().nth(1).unwrap(),
            "fn f(a: Int) -> Int { dbg!(a) }",
        );
        &seed
    };
    let path = write(dir.path(), "defaults.shiki", source);
    let index = source.find("xs[i]").unwrap() + 3;
    for target in ["interpreter", "jit"] {
        let mut command = shiki_command();
        if let Some(stage) = &stage {
            command.env("SHIKI_STAGE2_BIN", stage);
        }
        let out = command
            .env("SHIKI_BACKTRACE", "1")
            .arg("run")
            .arg(&path)
            .args(["--target", target, "--format", "json"])
            .output()
            .unwrap();
        assert!(!out.status.success(), "{target}: {out:?}");
        let stderr = String::from_utf8(out.stderr).unwrap();
        let d: serde_json::Value = serde_json::from_str(stderr.lines().last().unwrap()).unwrap();
        assert_eq!(d["code"], "SHK-R007", "{target}: {d}");
        assert_eq!(d["line"], 4, "{target}: {d}");
        assert_eq!(d["column"], 6, "{target}: {d}");
        assert_eq!(d["span"]["startByte"], index, "{target}: {d}");
        assert_eq!(d["span"]["endByte"], index + 1, "{target}: {d}");
        assert_eq!(d["backtrace"][0]["line"], 4, "{target}: {d}");
        assert_eq!(d["backtrace"][1]["line"], 10, "{target}: {d}");
    }
}
