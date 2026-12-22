//! #645 (ADR 0338): every CPU Tensor operation and element type on
//! wasm-gc, wasm (Preview 1) and wasip2, generated directly from Core. The
//! interpreter is the reference. Values are compared by their exact bits.
#![cfg(not(target_family = "wasm"))]
#[path = "selfhost_link/capture.rs"]
mod capture;
#[path = "selfhost/stage1.rs"]
mod stage1;
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

const TARGETS: [&str; 3] = ["wasm-gc", "wasm", "wasip2"];
const DTYPES: [&str; 4] = ["F16", "BF16", "F32", "F64"];

/// `show` prints each value as sign, 53-bit integer and binary exponent.
/// It keeps the comparison independent of each target's decimal printer.
const BITS: &str = r#"
fn bits(x: F64) -> String {
  if !(x == x) { return "nan" }
  let sign = if 1.0 / x < 0.0 || x < 0.0 { "-" } else { "+" }
  let mut m = if x < 0.0 { 0.0 - x } else { x }
  if m == 0.0 { return sign + "0" }
  if m == m / 2.0 { return sign + "inf" }
  let mut e = 0
  while m < 4503599627370496.0 { m = m * 2.0; e -= 1 }
  while m >= 9007199254740992.0 { m = m / 2.0; e += 1 }
  sign + m.to_string() + "p" + e.to_string()
}
fn show(name: String, xs: Array[F64]) effects { Console } {
  let mut out = name
  for x in xs { out = out + " " + bits(x) }
  println(out)
}
"#;

fn available() -> bool {
    let found = ["wasmtime", "node"]
        .iter()
        .all(|exe| Command::new(exe).arg("--version").output().is_ok());
    if !found {
        assert!(
            std::env::var_os("SHIKI_REQUIRE_WASI").is_none(),
            "missing Wasmtime or Node"
        );
        eprintln!("Wasmtime or Node unavailable");
    }
    found
}

fn run(dir: &Path, target: &str, stage2: Option<&Path>, flags: &[&str]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_shiki"));
    command
        .current_dir(dir)
        .env_remove("SHIKI_PIPELINE")
        .env_remove("SHIKI_FRONTEND")
        .env_remove("SHIKI_STAGE2_BIN")
        .env_remove("SHIKI_PIPELINE_TRACE")
        .args(["run", "main.shiki", "--no-cache", "--target", target])
        .args(flags);
    match stage2 {
        // A trace would send the request to the host's front end.
        Some(exe) => command.env("SHIKI_STAGE2_BIN", exe),
        None => command.env("SHIKI_PIPELINE_TRACE", dir.join(format!("{target}.jsonl"))),
    };
    if stage2.is_none() && target != "interpreter" {
        command.args(["--pipeline", "core"]);
    }
    command.output().unwrap()
}

/// The program was generated from Core and did not bundle the interpreter.
fn assert_direct(dir: &Path, target: &str) {
    let trace = fs::read_to_string(dir.join(format!("{target}.jsonl"))).unwrap();
    assert!(!trace.is_empty());
    for line in trace.lines() {
        let record: Value = serde_json::from_str(line).unwrap();
        assert_eq!(record["actualRoute"], "core", "{line}");
        assert_eq!(record["reason"], Value::Null, "{line}");
    }
}

/// `f` for each target, at the same time.
fn each_target(f: impl Fn(&'static str) + Sync) {
    std::thread::scope(|s| {
        for target in TARGETS {
            let f = &f;
            s.spawn(move || f(target));
        }
    });
}

/// The packaged compiler's artifact has no room for a bundled interpreter.
fn assert_small(dir: &Path, target: &str, stage2: &Path) {
    let artifact = format!("app-{target}.wasm");
    let out = Command::new(env!("CARGO_BIN_EXE_shiki"))
        .current_dir(dir)
        .env_remove("SHIKI_PIPELINE")
        .env_remove("SHIKI_FRONTEND")
        .env_remove("SHIKI_PIPELINE_TRACE")
        .env("SHIKI_STAGE2_BIN", stage2)
        .args(["build", "main.shiki", "--target", target, "-o", &artifact])
        .output()
        .unwrap();
    assert!(out.status.success(), "{target}: {out:?}");
    let bytes = fs::read(dir.join(artifact)).unwrap();
    assert!(bytes.starts_with(b"\0asm"), "{target}");
    assert!(bytes.len() < 200_000, "{target}: {}", bytes.len());
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// The interpreter's stdout, after every target has printed the same bytes
/// and ended with the same diagnostic.
fn parity(source: &str, status: i32) -> (String, String) {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(dir.join("main.shiki"), source).unwrap();
    let expected = run(dir, "interpreter", None, &[]);
    assert_eq!(expected.status.code(), Some(status), "{expected:?}");
    each_target(|target| {
        let out = run(dir, target, None, &[]);
        assert_eq!(text(&out.stderr), text(&expected.stderr), "{target}");
        let (actual, wanted) = (text(&out.stdout), text(&expected.stdout));
        for (a, b) in actual.lines().zip(wanted.lines()) {
            assert_eq!(a, b, "{target}");
        }
        assert_eq!(actual.len(), wanted.len(), "{target}");
        assert_eq!(out.status.code(), Some(status), "{target}");
        assert_direct(dir, target);
    });
    (text(&expected.stdout), text(&expected.stderr))
}

/// Element-wise operations, broadcasts, reductions, products and shapes.
const OPERATIONS: &str = r#"
fn main() effects { Console } {
  let nan = 0.0 / 0.0
  let a = Tensor[DTYPE, 2, 3]([1.1, -2.7, 0.0, -0.0, nan, 1000.3])
  let b = Tensor[DTYPE, 2, 3]([0.3, 3.3, -0.0, 0.0, 2.0, -7.7])
  let c = Tensor[DTYPE, 3, 2]([0.1, 0.2, 0.3, 0.7, 1.9, -3.3])
  let p = Tensor[DTYPE, 2, 3]([0.0001, 0.3, 1.0, 2.5, 7.7, 0.9])
  let v = Tensor[DTYPE, 3]([0.1, -0.2, -0.0])
  let one = Tensor[DTYPE, 1]([0.1])
  let k = 0.1
  show("add", (a + b).data())
  show("sub", (a - b).data())
  show("mul", (a * b).data())
  show("div", (a / b).data())
  show("add scalar", (a + k).data())
  show("scalar add", (k + a).data())
  show("sub scalar", (a - k).data())
  show("mul scalar", (a * k).data())
  show("scalar mul", (k * a).data())
  show("div scalar", (a / k).data())
  show("div zero", (a / 0.0).data())
  show("relu", a.relu().data())
  show("tanh", a.tanh().data())
  show("exp", a.exp().data())
  show("sqrt", a.sqrt().data())
  show("stop", a.stop_gradient().data())
  show("map", p.map(fn(x: F64) { x * 3.1 + k }).data())
  show("sum", [a.sum(), b.sum(), p.sum(), one.sum()])
  show("mean", [a.mean(), b.mean(), p.mean(), one.mean()])
  show("max", [a.max(), b.max(), p.max(), one.max()])
  show("row_sum", p.row_sum().data())
  show("row_mean", p.row_mean().data())
  show("row_max", a.row_max().data())
  show("softmax", p.softmax().data())
  show("softmax nan", a.softmax().data())
  show("matmul", p.matmul(c).data())
  show("matmul nan", a.matmul(c).data())
  show("bias", p.add_bias(v).data())
  show("bias one", Tensor[DTYPE, 3, 1]([0.1, 0.2, 0.3]).add_bias(one).data())
  show("transpose", a.transpose().data())
  show("one", (one * one + one).softmax().data())
  println(a.shape())
  println([p == p, p != p, p == b, a == a])
  println(p)
  println(a)
  println([one, one * 3.0])
  let cube = Tensor[DTYPE, 2, 2, 2]([1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0])
  show("cube", (cube.softmax() * cube - cube).data())
  println(Tensor[DTYPE, 1, 2, 1, 2, 1, 1, 1, 2](cube.data()).shape())
  show("with_data", v.with_data([k, k * k, nan]).data())
}
"#;

#[test]
fn operations_match_for_every_element_type() {
    if !available() {
        return;
    }
    for dtype in DTYPES {
        let source = format!("{BITS}{OPERATIONS}").replace("DTYPE", dtype);
        let (out, _) = parity(&source, 0);
        assert_eq!(out.lines().count(), 39, "{out}");
    }
}

#[test]
fn rounding_nan_and_signed_zeros_are_pinned() {
    if !available() {
        return;
    }
    // Values fixed here, so that the reference cannot drift unnoticed.
    let (out, _) = parity(
        r#"fn main() effects { Console } {
  let nan = 0.0 / 0.0
  let a = Tensor[F32, 2]([0.1, 16777216.0])
  let b = Tensor[F32, 2]([0.2, 1.0])
  // Each lane rounds to F32. In F64 these are 0.3 and 16777217.
  println(a + b)
  // An F32 sum is one F64 chain and does not round between steps.
  println(Tensor[F32, 3]([16777216.0, 1.0, 1.0]).sum())
  // A matmul cell accumulates in F64 and rounds once.
  println(Tensor[F32, 1, 3]([16777216.0, 1.0, 1.0]).matmul(Tensor[F32, 3, 1]([1.0, 1.0, 1.0])))
  // A scalar operand keeps its F64 bits (ADR 0145).
  println((Tensor[F16, 1]([1.1]) * 0.1).data()[0] == 0.1099853515625)
  // max skips NaN and keeps the last of equal values. All NaN is -inf.
  println(Tensor[F32, 3]([nan, 2.0, nan]).max())
  println(Tensor[F32, 2]([nan, nan]).max())
  println(1.0 / Tensor[F64, 2]([0.0, -0.0]).max())
  println(1.0 / Tensor[F64, 2]([-0.0, 0.0]).max())
  // A sum starts at -0.0, a matmul cell at +0.0.
  println(1.0 / Tensor[F64, 2]([-0.0, -0.0]).sum())
  println(1.0 / Tensor[F64, 1, 1]([-0.0]).matmul(Tensor[F64, 1, 1]([1.0])).sum())
  // relu maps -0.0 to +0.0 and keeps NaN.
  println(Tensor[BF16, 3]([-0.0, nan, -1.0]).relu())
  println((1.0).max(nan))
  println(1.0 / (-0.0).max(0.0))
  println(1.0 / (0.0).min(-0.0))
}"#,
        0,
    );
    assert_eq!(
        out,
        "Tensor[F32, 2] [0.3, 16777216.0]
16777218
Tensor[F32, 1, 1] [16777218.0]
true
2
-inf
-inf
inf
-inf
inf
Tensor[BF16, 3] [0.0, NaN, 0.0]
1
-inf
inf
"
    );
}

#[test]
fn transcendental_lanes_match_bit_for_bit() {
    if !available() {
        return;
    }
    // Branch limits of the msun functions, then a deterministic sweep.
    let source = format!(
        "{BITS}{}",
        r#"
fn all(name: String, xs: Array[F64]) effects { Console } {
  let a = Tensor[F64, 64](xs)
  let b = Tensor[F32, 64](xs)
  show(name + " exp", a.exp().data())
  show(name + " tanh", a.tanh().data())
  show(name + " softmax", a.softmax().data())
  show(name + " exp F32", b.exp().data())
  show(name + " tanh F32", b.tanh().data())
}
fn main() effects { Console } {
  let inf = 1.0 / 0.0
  all("limits", [
    0.0, -0.0, 5.0e-324, 2.2250738585072014e-308, 1.0e-300, -1.0e-300, 3.7252902984619140625e-9, -3.7252902984619140625e-9,
    5.5511151231257827e-17, 2.7755575615628914e-17, -2.7755575615628914e-17, 1.0e-9, 0.25, -0.25, 0.2554128, -0.2554129,
    0.34657, 0.34658, -0.34657, -0.34658, 0.5493, 0.5494, -0.5493, -0.5494, 1.0397, 1.0398, -1.0397, -1.0398, 1.0, -1.0, 2.0, 3.0,
    19.9, 20.0, 20.1, 22.0, -22.0, 38.8, 38.9, 39.0, 56.5, 100.0, -100.0, 700.0, 709.0, 709.78, 709.782712893384, 709.79,
    -708.0, -708.5, -744.0, -745.1, -745.1332191019411, -745.2, 1.0e308, -1.0e308, inf, 0.0 - inf, inf - inf, 88.72, 88.73, -87.4, -103.9, -104.0,
  ])
  let mut state = 20250645
  for scale in [0.001, 0.3, 1.0, 3.0, 20.0, 100.0, 700.0] {
    let mut xs: Array[F64] = []
    for _ in 0..<64 {
      state = (state * 1103515245 + 12345) % 2147483648
      xs = xs.push((state.to_f64() / 1073741824.0 - 1.0) * scale)
    }
    all(scale.to_string(), xs)
  }
}
"#
    );
    let (out, _) = parity(&source, 0);
    assert_eq!(out.lines().count(), 40);
}

#[test]
fn narrow_elements_print_their_shortest_decimal() {
    if !available() {
        return;
    }
    // Every finite nonnegative F16 and BF16 value.
    let (out, _) = parity(
        r#"
fn value(i: Int, fraction: Int, bias: Int) -> F64 {
  let mut e = i / fraction
  let mut x = (i % fraction + (if e == 0 { 0 } else { fraction })).to_f64()
  if e == 0 { e = 1 }
  let mut k = e - bias
  while k > 0 { x = x * 2.0; k -= 1 }
  while k < 0 { x = x / 2.0; k += 1 }
  x
}
fn main() effects { Console } {
  for block in 0..<31 {
    let mut xs: Array[F64] = []
    for i in 0..<1024 { xs = xs.push(value(block * 1024 + i, 1024, 25)) }
    println(Tensor[F16, 1024](xs))
  }
  for block in 0..<32 {
    let mut xs: Array[F64] = []
    for i in 0..<1020 { xs = xs.push(value(block * 1020 + i, 128, 134)) }
    println(Tensor[BF16, 1020](xs))
  }
}
"#,
        0,
    );
    assert!(out.starts_with("Tensor[F16, 1024] [0.0, 6e-8, 1e-7,"));
    assert!(out.lines().nth(30).unwrap().ends_with(" 65500.0]"));
}

#[test]
fn f64_values_print_their_shortest_decimal() {
    if !available() {
        return;
    }
    // Range limits, halfway cases, powers of two and pseudorandom values that
    // need 15 to 17 digits. WASI has its own printer.
    let mut values: Vec<f64> = vec![
        5e-324,
        2.225_073_858_507_201e-308,
        f64::MIN_POSITIVE,
        f64::MAX,
        1e-5,
        9.999_999_999_999_999e-5,
        1e-4,
        999_999_999_999_999.0,
        999_999_999_999_999.9,
        1e15,
        1e16,
        9_007_199_254_740_992.0,
        1e22,
        1e23,
        0.1 + 0.2,
        1.799_999_952_316_284_2,
        4.35,
        100.0,
    ];
    values.extend(
        (-1074..1024)
            .step_by(41)
            .map(|e| 2_f64.powi(e / 2) * 2_f64.powi(e - e / 2)),
    );
    let mut state = 645_u64;
    while values.len() < 600 {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        let x = f64::from_bits(state >> 1);
        if x.is_finite() {
            values.push(x);
            values.push((state >> 11) as f64 / 1e13);
        }
    }
    values.truncate(600);
    let literals: Vec<String> = values
        .iter()
        .map(|x| {
            let text = format!("{x:e}");
            if text.contains('.') {
                text
            } else {
                text.replace('e', ".0e")
            }
        })
        .collect();
    let list = literals.join(", ");
    let (out, _) = parity(
        &format!(
            "fn main() effects {{ Console }} {{\n  let xs = [{list}]\n  println(Tensor[F64, 600](xs))\n  println(Tensor[F64, 600](xs) * -1.0)\n  for x in xs {{ println(x) }}\n}}\n"
        ),
        0,
    );
    assert_eq!(out.lines().count(), 602);
}

#[test]
fn linear_systems_match() {
    if !available() {
        return;
    }
    let mut body = String::from("fn main() effects { Console } {\n  let nan = 0.0 / 0.0\n");
    let mut state = 7_u64;
    let mut random = |n: usize| {
        let mut out = Vec::new();
        for _ in 0..n {
            state = (state * 1_103_515_245 + 12345) % (1 << 31);
            out.push(format!("{:.2}", state as f64 / f64::from(1 << 28) - 4.0));
        }
        out.join(", ")
    };
    let mut case = |op: &str, a: String, b: String| {
        body += &format!(
            "  match {a}.{op}({b}) {{ Ok(x) => show(\"{op}\", x.data()), Err(e) => println(e) }}\n"
        );
    };
    for dtype in DTYPES {
        for (m, n) in [(1, 1), (2, 2), (3, 3), (5, 5), (3, 2), (5, 3), (4, 1)] {
            for width in [None, Some(3)] {
                let shape = width.map_or(format!("{m}"), |w| format!("{m}, {w}"));
                case(
                    if m == n { "solve" } else { "least_squares" },
                    format!("Tensor[{dtype}, {m}, {n}]([{}])", random(m * n)),
                    format!(
                        "Tensor[{dtype}, {shape}]([{}])",
                        random(m * width.unwrap_or(1))
                    ),
                );
            }
        }
    }
    // Pivoting, rank, non-finite values and scales near the exponent limits.
    for (a, b) in [
        ("0.0, 1.0, 1.0, 0.0", "3.0, 4.0"),
        ("-1.0, 0.0, 0.0, -1.0", "0.0, -0.0"),
        ("1.0, 2.0, 2.0, 4.0", "1.0, 2.0"),
        ("0.0, 0.0, 0.0, 0.0", "1.0, 2.0"),
        ("1.0, 1.0, 1.0, 1.0000000000000004", "1.0, 2.0"),
        ("1.0, 1.0, 1.0, 1.00000001", "1.0, 2.0"),
        ("nan, 1.0, 1.0, 1.0", "1.0, 2.0"),
        ("1.0, 0.0, 0.0, 1.0", "1.0 / 0.0, 1.0"),
        ("1.0e300, 2.0e300, 3.0e300, -1.0e300", "1.0e300, 2.0"),
        (
            "1.0e-300, 2.0e-300, 3.0e-300, -1.0e-300",
            "1.0e-300, 2.0e-300",
        ),
        ("1.0e-300, 2.0e-300, 3.0e-300, -1.0e-300", "1.0e300, 2.0"),
        ("1.0e200, 1.0, 1.0, 1.0e-200", "1.0, 1.0"),
    ] {
        for op in ["solve", "least_squares"] {
            case(
                op,
                format!("Tensor[F64, 2, 2]([{a}])"),
                format!("Tensor[F64, 2]([{b}])"),
            );
        }
    }
    body += "}\n";
    let (out, _) = parity(&format!("{BITS}{body}"), 0);
    assert_eq!(out.lines().count(), 80);
    assert!(out.contains("rank-deficient linear system"));
    assert!(out.contains("non-finite linear system or solution"));
}

#[test]
fn tensors_compose_with_the_rest_of_the_language() {
    if !available() {
        return;
    }
    let (out, _) = parity(
        r#"struct Layer { w: Tensor[F32, 2, 2], b: Tensor[F32, 2] }
fn step(l: Layer, x: Tensor[F32, 1, 2]) -> Tensor[F32, 1, 2] { x.matmul(l.w).add_bias(l.b).relu() }
fn deep(n: Int, t: Tensor[F16, 1]) -> Tensor[F16, 1] { if n == 0 { t } else { deep(n - 1, t).map(fn(x: F64) { x + 0.5 }) } }
fn main() effects { Console } {
  let l = Layer { w: Tensor[F32, 2, 2]([0.1, 0.2, 0.3, 0.4]), b: Tensor[F32, 2]([0.0, -9.0]) }
  let mut x = Tensor[F32, 1, 2]([1.0, 2.0])
  for _ in 0..<5 { x = step(l, x) + x * 0.5 }
  println(x)
  println(l)
  println(l == Layer { w: l.w, b: l.b * 1.0 })
  println([Some(l.b), None])
  println(deep(20, Tensor[F16, 1]([0.25])))
}"#,
        0,
    );
    assert!(out.ends_with("Tensor[F16, 1] [10.25]\n"), "{out}");
}

#[test]
fn runtime_failures_keep_code_message_and_position() {
    if !available() {
        return;
    }
    let count = "error[SHK-R008]: tensor element count mismatch";
    for (source, diagnostic) in [
        (
            "fn build(xs: Array[F64]) -> Tensor[F32, 2] {\n  Tensor[F32, 2](xs)\n}\nfn main() effects { Console } {\n  println(build([1.0, 2.0]))\n  println(build([1.0]))\n}",
            format!("main.shiki:2:3: {count}"),
        ),
        // A tensor has no zero-sized axis, so an empty array never fits.
        (
            "fn main() effects { Console } {\n  let xs: Array[F64] = []\n  println(Tensor[BF16, 1](xs))\n}",
            format!("main.shiki:3:11: {count}"),
        ),
        (
            "fn main() effects { Console } {\n  let t = Tensor[F16, 2]([1.0, 2.0])\n  println(t.with_data([0.1]))\n}",
            format!("main.shiki:3:11: {count}"),
        ),
        (
            "fn main() effects { Console } {\n  let d = [4, 0]\n  println(Tensor[F64, 2]([1.0, 2.0]).map(fn(x: F64) { x + (d[if x > 1.0 { 7 } else { 0 }]).to_f64() }))\n}",
            "main.shiki:3:62: error[SHK-R007]: index 7 out of bounds for length 2".into(),
        ),
    ] {
        let (_, err) = parity(source, 1);
        assert!(err.contains(&diagnostic), "{err}");
    }
}

#[test]
fn static_errors_are_the_interpreters() {
    if !available() {
        return;
    }
    for (expression, code) in [
        ("Tensor[Int, 2]([1, 2])", "SHK-P001"),
        ("Tensor[I32, 2]([1, 2])", "SHK-P001"),
        ("Tensor[Bool, 1]([true])", "SHK-P001"),
        ("Tensor[F64, 0]([])", "SHK-"),
        ("Tensor[F64, 2]([1.0])", "SHK-T009"),
        (
            "Tensor[F64, 2]([1.0, 2.0]) + Tensor[F64, 3]([1.0, 2.0, 3.0])",
            "SHK-T009",
        ),
        (
            "Tensor[F64, 2]([1.0, 2.0]) + Tensor[F32, 2]([1.0, 2.0])",
            "SHK-T009",
        ),
        (
            "Tensor[F64, 1, 2]([1.0, 2.0]).matmul(Tensor[F64, 1, 2]([1.0, 2.0]))",
            "SHK-T009",
        ),
        ("1.0 - Tensor[F64, 1]([1.0])", "SHK-T009"),
    ] {
        let source = format!("fn main() effects {{ Console }} {{\n  println({expression})\n}}\n");
        let (out, err) = parity_static(&source);
        assert_eq!(out, "");
        assert!(
            err.contains(&format!("error[{code}")),
            "{expression}: {err}"
        );
    }
}

/// As `parity` for a program the front end refuses, so nothing is routed.
fn parity_static(source: &str) -> (String, String) {
    let tmp = tempfile::tempdir().unwrap();
    fs::write(tmp.path().join("main.shiki"), source).unwrap();
    let expected = run(tmp.path(), "interpreter", None, &[]);
    assert_eq!(expected.status.code(), Some(1), "{expected:?}");
    each_target(|target| {
        let out = run(tmp.path(), target, None, &[]);
        assert_eq!(text(&out.stderr), text(&expected.stderr), "{target}");
        assert_eq!(out.status.code(), Some(1), "{target}");
    });
    (text(&expected.stdout), text(&expected.stderr))
}

#[test]
fn unsupported_operations_are_positioned() {
    if !available() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let source = |body: &str| {
        format!(
            "// unsupported\nfn main() effects {{ Console }} {{\n  let a = Tensor[F64, 2, 2]([1.0, 2.0, 3.0, 5.0])\n  {body}\n}}\n"
        )
    };
    for body in [
        "println(a.determinant())",
        "println(a.inverse())",
        "println(a.lu())",
        "println(a.cholesky())",
        "println(a.eigh())",
        "println(a.svd())",
        "println(a.to_csv())",
        "println(a.grad(fn(x: Tensor[F64, 2, 2]) { x.sum() }))",
    ] {
        fs::write(dir.join("main.shiki"), source(body)).unwrap();
        each_target(|target| {
            let out = run(dir, target, None, &["--format=json"]);
            assert_eq!(out.status.code(), Some(1), "{target} {body}: {out:?}");
            assert_eq!(text(&out.stdout), "", "{target} {body}");
            let d: Value = serde_json::from_slice(&out.stderr)
                .unwrap_or_else(|e| panic!("{target} {body}: {e} {}", text(&out.stderr)));
            assert_eq!(d["code"], "SHK-B001", "{target} {body}: {d}");
            assert_eq!(d["line"], 4, "{target} {body}: {d}");
            assert!(d["column"].as_u64() > Some(3), "{target} {body}: {d}");
            // The emitter's own source position stays out of the message.
            assert!(
                !d["message"].as_str().unwrap().contains("main.shiki"),
                "{d}"
            );
        });
    }
    // The position belongs to the imported file (Preview 1 needs Stage 2 for
    // a second file).
    fs::write(
        dir.join("lib.shiki"),
        "// padding\n\npub fn det(a: Tensor[F64, 1, 1]) -> Bool { a.inverse().is_ok() }\n",
    )
    .unwrap();
    fs::write(
        dir.join("main.shiki"),
        "import lib\nfn main() effects { Console } { println(lib.det(Tensor[F64, 1, 1]([2.0]))) }\n",
    )
    .unwrap();
    for target in ["wasm-gc", "wasip2"] {
        let out = run(dir, target, None, &[]);
        let err = text(&out.stderr);
        assert!(err.contains("lib.shiki:3:"), "{target}: {err}");
        assert!(
            err.contains("error[SHK-B001]: unsupported Core method inverse"),
            "{target}: {err}"
        );
    }
}

/// `zeros`, `ones`, `filled`, `reshape`, `item`, `log` and unary minus exist
/// only in the Stage 2 front end. The seed computes the expected lanes from
/// their definitions.
#[test]
fn stage2_operations_generate_directly() {
    if !available() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().canonicalize().unwrap();
    let seed = dir.join("seed.exe");
    stage1::build(&seed);
    let stage: PathBuf = dir.join("stage/app.exe");
    capture::stage2_or_capture(&seed, &stage);
    let inputs = "[0.0, -0.0, 0.1, 1.0, 1.0000001, 0.99999, 2.718281828459045, 1000.3, 1.0e-7, -1.0, 0.0 / 0.0, 1.0 / 0.0, 0.7071, 0.7072, 1.4142, 1.4143]";
    let program = |body: &str| format!("{BITS}fn main() effects {{ Console }} {{\n{body}}}\n");
    for dtype in DTYPES {
        let t = format!("Tensor[{dtype}, 2, 8]");
        let direct = program(&format!(
            r#"  let a = {t}({inputs})
  show("zeros", {t}.zeros().data())
  show("ones", {t}.ones().data())
  show("filled", {t}.filled(0.1).data())
  show("neg", (-a).data())
  show("log", a.log().data())
  println(a.reshape([4, 4]).shape())
  show("reshape", a.reshape([4, 4]).data())
  show("item", [Tensor[{dtype}, 1, 1].filled(0.1).item()])
  show("sum", [a.reshape([4, 4]).row_max().sum()])
"#
        ));
        let reference = program(&format!(
            r#"  let a = {t}({inputs})
  show("zeros", (a.map(fn(_: F64) {{ 0.0 }})).data())
  show("ones", (a.map(fn(_: F64) {{ 1.0 }})).data())
  show("filled", (a.map(fn(_: F64) {{ 0.1 }})).data())
  show("neg", a.map(fn(x: F64) {{ -x }}).data())
  show("log", a.map(fn(x: F64) {{ x.ln() }}).data())
  println([4, 4])
  show("reshape", a.data())
  show("item", Tensor[{dtype}, 1]([0.1]).data())
  show("sum", [Tensor[{dtype}, 4, 4](a.data()).row_max().sum()])
"#
        ));
        fs::write(dir.join("main.shiki"), reference).unwrap();
        let expected = run(&dir, "interpreter", None, &[]);
        assert!(expected.status.success(), "{expected:?}");
        fs::write(dir.join("main.shiki"), direct).unwrap();
        each_target(|target| {
            let out = run(&dir, target, Some(&stage), &[]);
            assert_eq!(text(&out.stderr), "", "{dtype} {target}");
            assert_eq!(
                text(&out.stdout),
                text(&expected.stdout),
                "{dtype} {target}"
            );
            assert_small(&dir, target, &stage);
        });
    }
    // The packaged compiler reports the same runtime failure by itself.
    fs::write(
        dir.join("main.shiki"),
        "fn main() effects { Console } {\n  let xs = [1.0]\n  println(Tensor[F32, 2](xs))\n}\n",
    )
    .unwrap();
    each_target(|target| {
        let out = run(&dir, target, Some(&stage), &[]);
        let err = text(&out.stderr);
        assert_eq!(out.status.code(), Some(1), "{target}: {err}");
        assert!(
            err.contains("main.shiki:3:11: error[SHK-R008]: tensor element count mismatch"),
            "{target}: {err}"
        );
        assert_small(&dir, target, &stage);
    });
}
