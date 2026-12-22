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

/// ADR 0145: a scalar beside a tensor stays F64 and only the result rounds.
/// Recording the operation for a gradient must not change its value: rounding
/// the scalar to F16 first would make `1.0 - 1.00048828125` zero.
#[test]
fn differentiation_keeps_the_value_of_tensor_scalar_operations() {
    let evaluate = |source: &str| {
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
        // The legacy evaluator has its own scalar operations.
        let trace: Value =
            serde_json::from_str(fs::read_to_string(&trace_path).unwrap().trim()).unwrap();
        assert_eq!(trace["actualRoute"], "core", "{trace}");
        String::from_utf8(out.stdout).unwrap()
    };
    let out = evaluate(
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
    let mut functions = String::new();
    let mut body = String::new();
    let mut count = 0;
    for dtype in ["F16", "BF16", "F32", "F64"] {
        for scalar in ["0.1", "1.00048828125", "3.0e-3"] {
            // A literal, and a scalar that is on the tape itself.
            for k in [scalar.to_owned(), format!("(x.mean() * {scalar})")] {
                for e in ["x + K", "x - K", "x * K", "x / K", "K + x", "K * x"] {
                    let e = e.replace('K', &k);
                    functions +=
                        &format!("fn f{count}(x: Tensor[{dtype}, 3]) -> F64 {{ ({e}).sum() }}\n");
                    body += &format!(
                        "  println(f{count}(Tensor[{dtype}, 3]([1.1, 2.3, 0.7])))\n  println(Tensor[{dtype}, 3]([1.1, 2.3, 0.7]).value_and_grad(f{count}))\n"
                    );
                    count += 1;
                }
            }
        }
    }
    let out = evaluate(&format!(
        "{functions}fn main() effects {{ Console }} {{\n{body}}}\n"
    ));
    let lines: Vec<_> = out.lines().collect();
    assert_eq!(lines.len(), 2 * count);
    for (i, pair) in lines.chunks(2).enumerate() {
        assert!(
            pair[1].starts_with(&format!("Ok(({}, ", pair[0])),
            "f{i}: {pair:?}"
        );
    }
}
