//! Phase 13.1a (#605): string dispatch stays outside the Tensor element loops.
#![cfg(not(target_family = "wasm"))]
use serde_json::Value;
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

fn shiki() -> Command {
    Command::new(env!("CARGO_BIN_EXE_shiki"))
}

fn write_source(dir: &Path, name: &str, source: &str) -> PathBuf {
    let path = dir.join(name);
    fs::write(&path, source).unwrap();
    path
}

fn interpreter(source: &str) -> Output {
    let dir = tempfile::tempdir().unwrap();
    write_source(dir.path(), "main.shiki", source);
    shiki()
        .current_dir(dir.path())
        .args(["run", "main.shiki", "--target", "interpreter", "--no-cache"])
        .output()
        .unwrap()
}

struct Native {
    _dir: tempfile::TempDir,
    exe: PathBuf,
}

fn native_core(source: &str, name: &str) -> Native {
    let dir = tempfile::tempdir().unwrap();
    write_source(dir.path(), "main.shiki", source);
    let exe = dir.path().join("app.exe");
    let trace_path = dir.path().join("pipeline.jsonl");
    let build = shiki()
        .current_dir(dir.path())
        .env("SHIKI_PIPELINE_TRACE", &trace_path)
        .env("SHIKI_CACHE_DIR", dir.path().join("cache"))
        .args([
            "build",
            "main.shiki",
            "--target",
            "native",
            "--pipeline",
            "core",
            "--no-cache",
            "-o",
            "app.exe",
        ])
        .output()
        .unwrap();
    assert!(
        build.status.success(),
        "{name}: {}",
        String::from_utf8_lossy(&build.stderr)
    );
    let trace: Value =
        serde_json::from_str(fs::read_to_string(&trace_path).unwrap().trim()).unwrap();
    assert_eq!(trace["requestedPipeline"], "core", "{name}: {trace}");
    assert_eq!(trace["actualRoute"], "core", "{name}: {trace}");
    assert_eq!(trace["route"], "core", "{name}: {trace}");
    assert_eq!(trace["target"], "native", "{name}: {trace}");
    Native { _dir: dir, exe }
}

fn run_binary(exe: &Path, args: &[&str]) -> Output {
    Command::new(exe).args(args).output().unwrap()
}

const PARITY: &str = r#"
fn main() effects { Console } {
  let a = Tensor[F64, 2, 3]([1.0, -2.0, -0.0, 4.0, 0.25, 1.0000000002328306])
  let b = Tensor[F64, 2, 3]([0.5, 4.0, 0.0, -0.0, 2.0, 1.0])
  println((a + b).data())
  println((a - b).data())
  println((a * b).data())
  println((a / b).data())
  println(a.relu().data())
  println(a.sqrt().data())
  println(a.transpose().data())
  println(a.transpose().shape())
  println(a.transpose().matmul(Tensor[F64, 2, 3]([1.0, 2.0, 3.0, 4.0, 5.0, 6.0])).data())
  println(a.sum())
  println(a.mean())
  println(a.max())
  let one = Tensor[F64, 1, 1]([-0.0])
  println(one.data())
  println(one.transpose().data())
  println((one * -1.0).data())
  println(one.matmul(Tensor[F64, 1, 1]([3.5])).data())

  let f = Tensor[F32, 2, 3]([0.0 / 0.0, 1.0000000002328306, 16777217.0, -0.0, 3.4028234663852886e38, 0.1])
  let g = Tensor[F32, 2, 3]([1.0, 3.0, 2.0, 1.0, 2.0, 4.0])
  println((f + g).data())
  println((f - g).data())
  println((f * g).data())
  println((f / g).data())
  println(f.relu().data())
  println(f.sqrt().data())
  println(f.transpose().data())
  println(f.transpose().shape())
  println(f.transpose().matmul(Tensor[F32, 2, 3]([1.0, 0.5, -1.0, 2.0, 3.0, 0.25])).data())
  println(f.sum())
  println(f.mean())
  println(f.max())

  let t11 = Tensor[F64, 1, 1]([7.25])
  println(t11.transpose().data())
  let t31 = Tensor[F64, 3, 1]([1.0, 2.0, 3.0])
  println(t31.transpose().data())
  let t14 = Tensor[F64, 1, 4]([1.0, 2.0, 3.0, 4.0])
  println(t14.transpose().data())
  let mm = Tensor[F64, 2, 3]([1e16, 1.0, -1e16, 1.0, 2.0, 3.0]).matmul(Tensor[F64, 3, 2]([1.0, 0.0, 1.0, 1.0, 1.0, 2.0]))
  println(mm.data())
  println(mm.shape())
}
"#;

#[test]
fn native_core_and_interpreter_match_byte_for_byte() {
    let reference = interpreter(PARITY);
    assert!(
        reference.status.success(),
        "{}",
        String::from_utf8_lossy(&reference.stderr)
    );
    let native = native_core(PARITY, "parity");
    let actual = run_binary(&native.exe, &[]);
    assert!(
        actual.status.success(),
        "{}",
        String::from_utf8_lossy(&actual.stderr)
    );
    assert_eq!(actual.stdout, reference.stdout);
    assert_eq!(actual.stderr, reference.stderr);
    let text = String::from_utf8(reference.stdout.clone()).unwrap();
    assert!(
        text.contains("[1.5, 2, 0, 4, 2.25, 2.0000000002328306]"),
        "{text}"
    );
    assert!(
        text.contains("[2, -0.5, NaN, -inf, 0.125, 1.0000000002328306]"),
        "{text}"
    );
    assert!(text.contains("[3, 2]"), "{text}");
    assert!(
        text.contains(
            "[NaN, 4, 16777218, 1, 340282346638528860000000000000000000000, 4.099999904632568]"
        ),
        "{text}"
    );
    // 1e16 + 1 loses the 1 in left-to-right accumulation.
    assert!(text.contains("[0, -20000000000000000, 6, 8]"), "{text}");
}

#[test]
fn relu_maps_negative_zero_to_positive_zero_and_preserves_nan() {
    let source = r#"
fn main() effects { Console } {
  let xs = [-0.0, 0.0, -1.0, 1.0, 0.0 / 0.0]
  let a = Tensor[F16, 5](xs).relu().data()
  let b = Tensor[BF16, 5](xs).relu().data()
  let c = Tensor[F32, 5](xs).relu().data()
  let d = Tensor[F64, 5](xs).relu().data()
  println((1.0 / a[0], 1.0 / b[0], 1.0 / c[0], 1.0 / d[0]))
  println((a, b, c, d))
}
"#;
    let reference = interpreter(source);
    assert!(reference.status.success(), "{reference:?}");
    assert!(reference.stdout.starts_with(b"(inf, inf, inf, inf)\n"));
    let native = native_core(source, "relu signed zero");
    let aot = run_binary(&native.exe, &[]);
    assert!(aot.status.success(), "{aot:?}");
    assert_eq!(aot.stdout, reference.stdout);

    // The JIT uses the runtime built by the host C compiler, which can
    // optimize the zero comparison differently from the AOT compiler.
    let jit = shiki()
        .current_dir(native.exe.parent().unwrap())
        .args([
            "run",
            "main.shiki",
            "--target",
            "jit",
            "--pipeline",
            "core",
            "--no-cache",
        ])
        .output()
        .unwrap();
    assert!(jit.status.success(), "{jit:?}");
    assert_eq!(jit.stdout, reference.stdout);
}

#[test]
fn native_half_tensors_round_at_tensor_boundaries() {
    let source = r#"
fn main() effects { Console } {
  // The neighbours just above a midpoint would tie after a cast to F32.
  let xs = [1.00048828125, 1.00048828126, 1.00146484375, 0.1]
  let a = Tensor[F16, 2, 2](xs)
  let b = Tensor[BF16, 2, 2]([1.00390625, 1.0039062501, 1.01171875, 0.1])
  println((xs, a, a.data(), b, b.data()))
  println((a == a.transpose().transpose(), b == b + b, b.data()[1]))
  println(((a * 0.1).data(), (b + b).data(), (a - 1.00048828125).data()))
  println((a.sum(), b.mean(), a.max(), Tensor[BF16, 1]([1.003]).data()[0]))
  let row = Tensor[F16, 1, 3]([2048.0, 1.0, 1.0])
  println(row.matmul(Tensor[F16, 3, 1]([1.0, 1.0, 1.0])))
  println(b.matmul(b.transpose()).data())
  // These operations share the AD kernel even without a tape.
  println((a.exp().data(), b.tanh().data()))
  println(b.add_bias(Tensor[BF16, 2]([0.1, 0.2])).data())
  let nan = 0.0 / 0.0
  let x = Tensor[F16, 6]([-0.0, 2.98023223876953125e-8, 5.960464477539063e-8, 65504.0, 65520.0, nan])
  let y = Tensor[BF16, 5]([-0.0, 4.591774807899561e-41, 9.183549615799121e-41, -4e38, nan])
  println((x, x.data(), y, y.data(), x == x, y == y))
  println((1.0 / x.data()[0], 1.0 / y.data()[0]))
}
"#;
    let reference = interpreter(source);
    assert!(reference.status.success(), "{reference:?}");
    let native = native_core(source, "half tensors");
    let actual = run_binary(&native.exe, &[]);
    assert!(actual.status.success(), "{actual:?}");
    // The self-hosted frontend also decides whether a nested value needs
    // special scalar formatting before handing it to the native printer.
    if let Some(stage) = std::env::var_os("SHIKI_TEST_STAGE2") {
        let dir = tempfile::tempdir().unwrap();
        let path = write_source(dir.path(), "main.shiki", source);
        let jit = shiki()
            .env("SHIKI_STAGE2_BIN", stage)
            .arg("run")
            .arg(path)
            .args(["--target", "jit", "--pipeline", "core", "--no-cache"])
            .output()
            .unwrap();
        assert!(jit.status.success(), "{jit:?}");
        assert_eq!(jit.stdout, reference.stdout);
    }
    assert_eq!(
        String::from_utf8(actual.stdout).unwrap(),
        String::from_utf8(reference.stdout).unwrap()
    );
}

/// Shapes around the register blocks (2x4 and 4x8), the 8x8 transpose tiles and
/// the widened row blocks (32), with cancellation, signed zeros, NaN and values
/// that only some storage layouts hold exactly.
const BLOCKS: &str = r#"
fn lanes(n: Int, scale: F64) -> Array[F64] {
  let mut xs: Array[F64] = []
  for i in 0..<n {
    let k = i % 13
    let v = if k == 3 { 1e16 } else if k == 4 { 0.1 } else if k == 5 { -1e16 } else if k == 7 { -0.0 } else { (i % 29).to_f64() / 7.0 - 2.0 }
    xs = xs.push(v * scale)
  }
  xs
}

fn halves(n: Int) -> Array[F64] {
  let mut xs: Array[F64] = []
  for i in 0..<n { xs = xs.push((i % 23).to_f64() * 0.5 - 5.0) }
  xs
}

fn main() effects { Console } {
  let a = Tensor[F64, 9, 17](lanes(153, 1.0))
  let b = Tensor[F64, 17, 33](lanes(561, 0.3))
  println(a.matmul(b).data())
  println(b.transpose().data())
  println(b.transpose().matmul(a.transpose()).data())
  // Exact halves are stored as 32-bit lanes and widened by the kernels.
  let c = Tensor[F64, 33, 5](halves(165))
  let d = Tensor[F64, 5, 7](halves(35))
  println(c.matmul(d).data())
  println(c.transpose().data())
  let e = Tensor[F32, 33, 9](lanes(297, 0.7))
  let f = Tensor[F32, 9, 15](lanes(135, 1.1))
  println(e.matmul(f).data())
  println(e.transpose().data())
  // One NaN reaches exactly one row and one column.
  let mut ns = lanes(81, 1.0)
  ns[40] = 0.0 / 0.0
  let n = Tensor[F64, 9, 9](ns)
  let g = Tensor[F64, 9, 9](halves(81))
  println(n.matmul(g).data())
  println(g.matmul(n).data())
  println(n.max())
  println(n.sum())
  // 257 lanes: one full chunk and one lane.
  let x = Tensor[F64, 257](lanes(257, 1.0))
  let y = Tensor[F64, 257](halves(257))
  println((((x + y) * x - y) / x).relu().sqrt().data())
  println((x * -0.5).data())
  println([x.sum(), x.mean(), x.max(), y.sum()])
}
"#;

#[test]
fn blocked_kernels_match_interpreter_at_partial_blocks() {
    let reference = interpreter(BLOCKS);
    assert!(
        reference.status.success(),
        "{}",
        String::from_utf8_lossy(&reference.stderr)
    );
    let native = native_core(BLOCKS, "blocks");
    let actual = run_binary(&native.exe, &[]);
    assert!(
        actual.status.success(),
        "{}",
        String::from_utf8_lossy(&actual.stderr)
    );
    // Compare bits, not text: native prints 2142857142857143.25 as ....2 and
    // the interpreter as ....3. Both digits are shortest and read back the same.
    let lanes = |out: &Output| -> Vec<Vec<u64>> {
        let text = String::from_utf8(out.stdout.clone()).unwrap();
        text.lines()
            .map(|line| {
                line.trim_matches(['[', ']'])
                    .split(", ")
                    .map(|x| x.parse::<f64>().unwrap().to_bits())
                    .collect()
            })
            .collect()
    };
    let (expected, actual) = (lanes(&reference), lanes(&actual));
    let lengths: Vec<_> = expected.iter().map(Vec::len).collect();
    assert_eq!(
        lengths,
        [297, 561, 297, 231, 165, 495, 297, 81, 81, 1, 1, 257, 257, 4]
    );
    assert_eq!(actual.len(), expected.len());
    for (i, (actual, expected)) in actual.iter().zip(&expected).enumerate() {
        assert_eq!(actual, expected, "line {i}");
    }
}

const TRACE: &str = r#"
fn main() effects { Console } {
  let a = Tensor[F64, 2, 2]([1.0, 2.0, 3.0, 4.0])
  let b = Tensor[F64, 2, 2]([4.0, 3.0, 2.0, 1.0])
  let c = a + b
  let d = c.relu()
  let e = d - a
  let f = e * b
  let g = f / a
  let h = g.sqrt()
  let s = h.sum()
  let m = h.mean()
  let mx = h.max()
  let tr = a.transpose()
  let mm = a.matmul(b)
  let trd = tr.data()
  let mmd = mm.data()
  let sh = a.shape()
  println([s, m, mx])
  println(trd)
  println(mmd)
  println(sh)
}
"#;

#[test]
fn tensor_trace_counts_each_kernel_dispatch() {
    let native = native_core(TRACE, "trace");
    let output = Command::new(&native.exe)
        .env("SHIKI_TENSOR_TRACE", "1")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let mut counts = BTreeMap::new();
    for line in String::from_utf8_lossy(&output.stderr).lines() {
        if let Some(op) = line.strip_prefix("tensor op=") {
            *counts.entry(op.to_owned()).or_insert(0usize) += 1;
        }
    }
    for op in [
        "add",
        "sub",
        "mul",
        "div",
        "relu",
        "sqrt",
        "sum",
        "mean",
        "max",
        "transpose",
        "matmul",
        "shape",
    ] {
        assert_eq!(counts.get(op), Some(&1), "{op}: {counts:?}");
    }
    assert_eq!(counts.get("from_array"), Some(&2), "{counts:?}");
    assert_eq!(counts.get("data"), Some(&2), "{counts:?}");
    assert_eq!(counts.len(), 14, "{counts:?}");
    assert_eq!(output.stdout, interpreter(TRACE).stdout);
}

/// NaN lanes are skipped and the last of equal values stays. The reciprocal
/// shows the sign of a zero, which the output alone may hide.
const MAXIMA: &str = r#"
fn main() effects { Console } {
  let nan = 0.0 / 0.0
  println(1.0 / Tensor[F64, 2]([0.0, -0.0]).max())
  println(1.0 / Tensor[F64, 2]([-0.0, 0.0]).max())
  println(1.0 / Tensor[F32, 2]([0.0, -0.0]).max())
  println(1.0 / Tensor[F32, 2]([-0.0, 0.0]).max())
  println(Tensor[F64, 2]([nan, 3.0]).max())
  println(Tensor[F64, 2]([3.0, nan]).max())
  println(Tensor[F64, 2]([nan, nan]).max())
  println(Tensor[F64, 1]([F64.NEG_INFINITY]).max())
}
"#;

#[test]
fn maximum_keeps_the_last_equal_lane_and_skips_nan() {
    let reference = interpreter(MAXIMA);
    assert!(reference.status.success(), "{reference:?}");
    let lines = String::from_utf8(reference.stdout.clone()).unwrap();
    assert_eq!(lines, "-inf\ninf\n-inf\ninf\n3\n3\n-inf\n-inf\n");
    let native = native_core(MAXIMA, "maxima");
    let actual = run_binary(&native.exe, &[]);
    assert!(actual.status.success(), "{actual:?}");
    assert_eq!(actual.stdout, reference.stdout);
}

const RUNTIME_MISMATCH: &str = r#"
fn build(n: Int) -> Tensor[F64, 2] {
  let mut xs: Array[F64] = []
  for _ in 0..<n { xs = xs.push(1.0) }
  Tensor[F64, 2](xs)
}
fn main() effects { Console } {
  println(build(1))
}
"#;

#[test]
fn runtime_tensor_shape_diagnostic_matches_interpreter() {
    let native = native_core(RUNTIME_MISMATCH, "mismatch");
    let dir = native._dir.path();
    let reference = shiki()
        .current_dir(dir)
        .args([
            "run",
            "main.shiki",
            "--target",
            "interpreter",
            "--no-cache",
            "--format=json",
        ])
        .output()
        .unwrap();
    assert_eq!(reference.status.code(), Some(1));
    let actual = run_binary(&native.exe, &["--format=json"]);
    assert_eq!(actual.status.code(), Some(1));
    assert_eq!(actual.stdout, reference.stdout);
    assert_eq!(actual.stderr, reference.stderr);
    let diagnostic: Value = serde_json::from_slice(&actual.stderr).unwrap();
    assert_eq!(diagnostic["code"], "SHK-R008");
    assert_eq!(diagnostic["message"], "tensor element count mismatch");
    let span = diagnostic["span"].as_object().unwrap();
    assert!(span["startByte"].as_u64().unwrap() < span["endByte"].as_u64().unwrap());
    assert!(span["file"].as_str().unwrap().ends_with("main.shiki"));
}

#[test]
fn static_tensor_shape_errors_match_interpreter() {
    for bad in [
        "fn main() effects { Console } {\n  let a = Tensor[F64, 2, 2]([1.0, 2.0, 3.0, 4.0])\n  let b = a.matmul(Tensor[F64, 3, 2]([1.0, 2.0, 3.0, 4.0, 5.0, 6.0]))\n  println(b)\n}\n",
        "fn main() effects { Console } {\n  let a = Tensor[F64, 3]([1.0, 2.0, 3.0])\n  println(a.transpose())\n}\n",
        "fn main() effects { Console } {\n  let a = Tensor[F64, 2]([1.0])\n}\n",
    ] {
        let dir = tempfile::tempdir().unwrap();
        write_source(dir.path(), "main.shiki", bad);
        let run = |args: &[&str]| {
            shiki()
                .current_dir(dir.path())
                .args(["run", "main.shiki", "--no-cache", "--format=json"])
                .args(args)
                .output()
                .unwrap()
        };
        let reference = run(&["--target", "interpreter"]);
        let native = run(&["--target", "native", "--pipeline", "core"]);
        assert!(!reference.status.success(), "{bad}");
        assert_eq!(native.status.code(), reference.status.code(), "{bad}");
        assert_eq!(native.stdout, reference.stdout, "{bad}");
        assert_eq!(native.stderr, reference.stderr, "{bad}");
        let diagnostic: Value = serde_json::from_slice(&reference.stderr).unwrap();
        assert!(
            diagnostic["code"].as_str().unwrap().starts_with("SHK-T"),
            "{bad}: {diagnostic}"
        );
    }
}

/// The interpreter's output, from the default Core route. The legacy
/// evaluator has its own scalar operations.
fn core_interpreter(source: &str) -> String {
    let dir = tempfile::tempdir().unwrap();
    write_source(dir.path(), "main.shiki", source);
    let trace_path = dir.path().join("pipeline.jsonl");
    let out = shiki()
        .current_dir(dir.path())
        .env("SHIKI_PIPELINE_TRACE", &trace_path)
        .args(["run", "main.shiki", "--target", "interpreter", "--no-cache"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let trace: Value =
        serde_json::from_str(fs::read_to_string(&trace_path).unwrap().trim()).unwrap();
    assert_eq!(trace["actualRoute"], "core", "{trace}");
    String::from_utf8(out.stdout).unwrap()
}

/// ADR 0145: a scalar beside a tensor stays F64 and only the result rounds.
/// Recording the operation for a gradient must not change its value: rounding
/// the scalar to F16 first would make `1.0 - 1.00048828125` zero.
#[test]
fn differentiation_keeps_the_value_of_tensor_scalar_operations() {
    let out = core_interpreter(
        "fn f(x: Tensor[F16, 1]) -> F64 { (x - 1.00048828125).sum() }
fn g(x: Tensor[F16, 1]) -> F64 { (x - x.sum() * 1.00048828125).sum() }
fn main() effects { Console } {
  let t = Tensor[F16, 1]([1.0])
  println(f(t))
  println(t.value_and_grad(f))
  println(g(t))
  println(t.value_and_grad(g))
}",
    );
    assert_eq!(
        out,
        "-0.00048828125\nOk((-0.00048828125, Tensor[F16, 1] [1.0]))\n\
         -0.00048828125\nOk((-0.00048828125, Tensor[F16, 1] [-0.0004883]))\n"
    );
}

/// The lanes of a repeated scalar add up in ascending order, for gradients
/// and Hessian-vector products alike. In descending order the first sum
/// cancels to 0 and the second one passes through infinity. `lanes` repeats
/// a node inside the tensor instead, beside a literal.
#[test]
fn repeated_scalars_accumulate_in_lane_order() {
    let out = core_interpreter(
        "fn cancel(x: Tensor[F64, 1]) -> F64 {
  let c = Tensor[F64, 3]([36028797018963968.0, -36028797018963968.0, 1.0])
  (c * (x.sum() * x.sum())).sum()
}
fn swapped(x: Tensor[F64, 1]) -> F64 {
  let c = Tensor[F64, 3]([36028797018963968.0, -36028797018963968.0, 1.0])
  ((x.sum() * x.sum()) * c).sum()
}
fn overflow(x: Tensor[F64, 1]) -> F64 {
  let c = Tensor[F64, 3]([-1.0e308, 1.0e308, 1.0e308])
  (c * x.sum()).sum()
}
fn overflow_twice(x: Tensor[F64, 1]) -> F64 {
  let c = Tensor[F64, 3]([-1.0e308, 1.0e308, 1.0e308])
  (c * (x.sum() * x.sum() * 0.5)).sum()
}
fn lanes(x: Tensor[F64, 1]) -> F64 {
  let s = x.sum() * x.sum()
  let c = Tensor[F64, 3]([36028797018963968.0, -36028797018963968.0, 1.0])
  (c * (Tensor[F64, 3]([s, s, s]) * 1.0)).sum()
}
fn main() effects { Console } {
  let x = Tensor[F64, 1]([1.0])
  println(x.value_and_grad(cancel))
  println(x.hvp(cancel, x))
  println(x.value_and_grad(swapped))
  println(x.hvp(swapped, x))
  println(x.value_and_grad(overflow))
  println(x.hvp(overflow, x))
  println(x.value_and_grad(overflow_twice))
  println(x.hvp(overflow_twice, x))
  println(x.value_and_grad(lanes))
  println(x.hvp(lanes, x))
}",
    );
    let grad = |value: &str, slope: &str| format!("Ok(({value}, Tensor[F64, 1] [{slope}]))");
    let hvp = |change: &str| format!("Ok(Tensor[F64, 1] [{change}])");
    assert_eq!(
        out.lines().collect::<Vec<_>>(),
        [
            grad("1", "2.0"),
            hvp("2.0"),
            grad("1", "2.0"),
            hvp("2.0"),
            grad(&1e308_f64.to_string(), "1e308"),
            hvp("0.0"),
            grad(&5e307_f64.to_string(), "1e308"),
            hvp("1e308"),
            grad("1", "2.0"),
            hvp("2.0"),
        ]
    );
}

/// A value and its derivative in one direction.
#[derive(Clone, Copy)]
struct Dual(f64, f64);

impl std::ops::Add for Dual {
    type Output = Self;
    fn add(self, b: Self) -> Self {
        Self(self.0 + b.0, self.1 + b.1)
    }
}

impl std::ops::Mul for Dual {
    type Output = Self;
    fn mul(self, b: Self) -> Self {
        Self(self.0 * b.0, self.1 * b.0 + self.0 * b.1)
    }
}

impl Dual {
    fn inverse(self) -> Self {
        Self(1. / self.0, -self.1 / (self.0 * self.0))
    }
}

/// The gradient of `sum((x op k)^2)` in closed form, along a direction.
/// `k` is `scalar`, or `mean(x) * scalar` if `tracked`.
fn broadcast_gradient(op: char, x: &[Dual], scalar: f64, tracked: bool) -> Vec<Dual> {
    let real = |v| Dual(v, 0.);
    let zero = real(0.);
    let n = real(1. / x.len() as f64);
    let (k, dk) = if tracked {
        let mean = x.iter().fold(zero, |a, &b| a + b) * n;
        (mean * real(scalar), n * real(scalar))
    } else {
        (real(scalar), zero)
    };
    // The lane, and its partial derivatives in x and k.
    let lane = |x: Dual| match op {
        '+' => (x + k, real(1.), real(1.)),
        '-' => (x + k * real(-1.), real(1.), real(-1.)),
        '*' => (x * k, k, x),
        _ => {
            let r = k.inverse();
            (x * r, r, x * r * r * real(-1.))
        }
    };
    let shared = x.iter().fold(zero, |sum, &x| {
        let (y, _, by_k) = lane(x);
        sum + real(2.) * y * by_k
    });
    x.iter()
        .map(|&x| {
            let (y, by_x, _) = lane(x);
            real(2.) * y * by_x + dk * shared
        })
        .collect()
}

#[test]
fn tensor_scalar_derivatives_match_closed_forms() {
    const X: [f64; 3] = [1.1, 2.3, 0.7];
    const V: [f64; 3] = [0.5, -1.0, 2.0];
    let mut functions = String::new();
    let mut body = String::new();
    let mut cases = Vec::new();
    for (dtype, epsilon) in [
        ("F16", 2f64.powi(-10)),
        ("BF16", 2f64.powi(-7)),
        ("F32", 2f64.powi(-23)),
        ("F64", 2f64.powi(-52)),
    ] {
        for scalar in ["0.1", "1.00048828125", "0.3"] {
            // A literal, and a scalar that is on the tape itself.
            for tracked in [false, true] {
                let k = if tracked {
                    format!("(x.mean() * {scalar})")
                } else {
                    scalar.to_owned()
                };
                for (op, form) in [
                    ('+', "x + K"),
                    ('-', "x - K"),
                    ('*', "x * K"),
                    ('/', "x / K"),
                    ('+', "K + x"),
                    ('*', "K * x"),
                ] {
                    let i = cases.len();
                    let y = form.replace('K', &k);
                    functions += &format!(
                        "fn f{i}(x: Tensor[{dtype}, 3]) -> F64 {{
  let y = {y}
  (y * y).sum()
}}\n"
                    );
                    let t = |v: [f64; 3]| format!("Tensor[{dtype}, 3]({v:?})");
                    body += &format!(
                        "  println({x}.data())
  println(f{i}({x}))
  println({x}.value_and_grad(f{i}))
  println({x}.hvp(f{i}, {v}))\n",
                        x = t(X),
                        v = t(V)
                    );
                    cases.push((dtype, epsilon, op, scalar, tracked, y));
                }
            }
        }
    }
    let out = core_interpreter(&format!(
        "{functions}fn main() effects {{ Console }} {{\n{body}}}\n"
    ));
    // The numbers in the last brackets of a line.
    let numbers = |line: &str| -> Vec<f64> {
        let (_, tail) = line.rsplit_once('[').unwrap();
        tail.trim_end_matches([']', ')'])
            .split(", ")
            .map(|x| x.parse().unwrap())
            .collect()
    };
    let lines: Vec<_> = out.lines().collect();
    assert_eq!(lines.len(), 4 * cases.len());
    for (case, lines) in cases.iter().zip(lines.chunks(4)) {
        let &(_, epsilon, op, scalar, tracked, _) = case;
        assert!(
            lines[2].starts_with(&format!("Ok(({}, ", lines[1])),
            "{case:?}: {lines:?}"
        );
        assert!(lines[3].starts_with("Ok(Tensor["), "{case:?}: {lines:?}");
        let x: Vec<_> = numbers(lines[0])
            .into_iter()
            .zip(V)
            .map(|(x, v)| Dual(x, v))
            .collect();
        let wanted = broadcast_gradient(op, &x, scalar.parse().unwrap(), tracked);
        let gradient: Vec<_> = wanted.iter().map(|d| d.0).collect();
        let change: Vec<_> = wanted.iter().map(|d| d.1).collect();
        for (line, wanted) in [(lines[2], gradient), (lines[3], change)] {
            // Each lane rounds to the dtype before it is squared.
            let scale = wanted.iter().fold(1., |a: f64, b| a.max(b.abs()));
            let found = numbers(line);
            assert_eq!(found.len(), 3);
            for (a, b) in found.iter().zip(&wanted) {
                assert!(
                    (a - b).abs() <= 4. * epsilon * scale,
                    "{case:?}: {line}, expected {wanted:?}"
                );
            }
        }
    }
}
