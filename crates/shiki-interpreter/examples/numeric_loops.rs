//! Time per element of small numeric loops on the evaluator, one for each
//! construct of #1159, and the loop routes of #1160's reproducer:
//! `cargo run --release -p shiki-interpreter --example numeric_loops --
//! [filter] [runs]`. Parsing and checking are not measured; the printed
//! value lets two builds be compared for equal results.
use std::time::Instant;

/// A name, the setup before the timer and the measured loop, which leaves
/// its result in `s`.
const CASES: &[(&str, &str, &str)] = &[
    ("baseline_sqrt", "", "for i in 0..<n { s += xs[i].sqrt() }"),
    ("atan2", "", "for i in 0..<n { s += xs[i].atan2(ys[i]) }"),
    ("atan", "", "for i in 0..<n { s += xs[i].atan() }"),
    ("tan", "", "for i in 0..<n { s += xs[i].tan() }"),
    ("asin", "", "for i in 0..<n { s += xs[i].asin() }"),
    ("acos", "", "for i in 0..<n { s += xs[i].acos() }"),
    ("sinh", "", "for i in 0..<n { s += xs[i].sinh() }"),
    ("cosh", "", "for i in 0..<n { s += xs[i].cosh() }"),
    ("log10", "", "for i in 0..<n { s += xs[i].log10() }"),
    ("log2", "", "for i in 0..<n { s += xs[i].log2() }"),
    ("cbrt", "", "for i in 0..<n { s += xs[i].cbrt() }"),
    ("pow", "", "for i in 0..<n { s += xs[i].pow(1.5) }"),
    ("powi", "", "for i in 0..<n { s += xs[i].powi(3) }"),
    (
        "mul_add",
        "",
        "for i in 0..<n { s += xs[i].mul_add(2.0, 1.0) }",
    ),
    (
        "clamp",
        "",
        "for i in 0..<n { s += xs[i].clamp(0.25, 0.75) }",
    ),
    ("signum", "", "for i in 0..<n { s += xs[i].signum() }"),
    ("fract", "", "for i in 0..<n { s += xs[i].fract() }"),
    ("ln_1p", "", "for i in 0..<n { s += xs[i].ln_1p() }"),
    ("exp_m1", "", "for i in 0..<n { s += xs[i].exp_m1() }"),
    ("exp2", "", "for i in 0..<n { s += xs[i].exp2() }"),
    ("recip", "", "for i in 0..<n { s += xs[i].recip() }"),
    (
        "enumerate",
        "",
        "for (i, x) in xs.iter().enumerate() { s += x * i.to_f64() }",
    ),
    (
        "zip",
        "",
        "for (a, b) in xs.iter().zip(ys.iter()) { s += a * b }",
    ),
    (
        "step_by",
        "",
        "for i in (0..<n * 2).step_by(2) { s += i.to_f64() }",
    ),
    ("rev", "", "for i in (0..<n).rev() { s += xs[i] }"),
    (
        "nested_write",
        "let mut c = [[0.0, 0.0, 0.0, 0.0], [0.0, 0.0, 0.0, 0.0]]\n",
        "for i in 0..<n { c[i & 1][i & 3] += xs[i] }\n  s = c[1][3]",
    ),
    (
        "assert",
        "",
        "for i in 0..<n { assert xs[i] > 0.0\n s += xs[i] }",
    ),
    (
        "unwrap_or",
        "",
        "for i in 0..<n { s += xs.get(i).unwrap_or(0.0) }",
    ),
    ("try", "", "for i in 0..<n { s += half(xs[i])? }"),
    (
        "complex",
        "let mut z = Complex(0.0, 0.0)\n  let w = Complex(0.5, 0.25)\n",
        "for i in 0..<n { z = z * w + w }\n  s = z.real()",
    ),
    (
        "quantity",
        "let mut q = Quantity[F64, Meter](0.0)\n  let d = Quantity[F64, Meter](0.5)\n",
        "for i in 0..<n { q = q + d }\n  s = q.value()",
    ),
    (
        "f32",
        "let mut t = 0.0f32\n  let h = 0.5f32\n",
        "for i in 0..<n { t = t * h + h }\n  s = t.to_f64()",
    ),
    (
        "i32",
        "let mut t: I32 = 0\n  let h: I32 = 1\n",
        "for i in 0..<n { t = t + h }\n  s = Int.from(t).to_f64()",
    ),
];

fn program(setup: &str, body: &str, n: usize) -> String {
    format!(
        "fn half(x: F64) -> Result[F64, String] {{ if x < 0.0 {{ Err(\"negative\") }} else {{ Ok(x * 0.5) }} }}\n\
         fn work(xs: Array[F64], ys: Array[F64], n: Int) -> Result[F64, String] {{\n\
           let mut s = 0.0\n  {setup}  {body}\n  Ok(s)\n}}\n\
         fn main() effects {{ Console }} {{\n\
           let xs = Array.filled({n}, 0.6)\n  let ys = Array.filled({n}, 0.3)\n\
           println(work(xs, ys, {n}))\n}}\n"
    )
}

const PROFILED: &str = r#"
fn helper(x: F64) -> F64 { x * x + 1.0 }
fn a_call(a: Array[F64]) -> F64 {
  let mut s = 0.0
  for i in 0..<a.len() { s += helper(a[i]) }
  s
}
fn b_inline(a: Array[F64]) -> F64 {
  let mut s = 0.0
  for _ in 0..<5 { for i in 0..<a.len() { s += (a[i] * a[i] + 1.0).sqrt().sin() } }
  s
}
fn main() effects { Console } {
  let a = Array.filled(1000000, 0.5)
  println(a_call(a) + b_inline(a))
}
"#;

/// The median time of a run in nanoseconds, and what it printed.
fn time(source: &str, runs: usize) -> Result<(f64, String), String> {
    let program = shiki_syntax::parse(source).map_err(|d| d.message)?;
    let checked = shiki_interpreter::check(&program).map_err(|d| d.message)?;
    let mut times = vec![];
    let mut out = vec![];
    for _ in 0..runs {
        out.clear();
        let start = Instant::now();
        checked.run(&mut out).map_err(|d| d.message)?;
        times.push(start.elapsed().as_nanos() as f64);
    }
    times.sort_by(f64::total_cmp);
    Ok((times[runs / 2], String::from_utf8_lossy(&out).trim().into()))
}

fn main() {
    let mut args = std::env::args().skip(1);
    let filter = args.next().unwrap_or_default();
    let runs = args.next().map_or(5, |n| n.parse().expect("runs"));
    const N: usize = 100_000;
    for (name, setup, body) in CASES.iter().filter(|c| c.0.contains(&filter)) {
        // An empty loop's program is subtracted: array setup and printing.
        let empty = time(&program("", "", N), runs).expect("empty program").0;
        match time(&program(setup, body, N), runs) {
            Ok((ns, out)) => println!("{name}\t{:.1} ns\t{out}", (ns - empty) / N as f64),
            Err(message) => println!("{name}\tERROR {message}"),
        }
    }
    if "profile".contains(&filter) {
        let (ns, out) = time(PROFILED, runs).expect("reproducer");
        println!("profile: run\t{:.1} ms\t{out}", ns / 1e6);
        let program = shiki_syntax::parse(PROFILED).expect("reproducer");
        let checked = shiki_interpreter::check(&program).expect("reproducer");
        let profile = checked
            .profile_with_loops(&mut std::io::sink(), &Default::default(), || (0, 0))
            .expect("profile");
        for row in profile.loops {
            println!(
                "profile: loop {}\t{}\t{} iterations\t{:.1} ms",
                row.function,
                row.route,
                row.iterations,
                row.inclusive.as_secs_f64() * 1e3
            );
        }
        for row in profile.functions.values() {
            println!(
                "profile: fn {}\t{} calls\t{:.1} ms",
                row.name,
                row.calls,
                row.inclusive.as_secs_f64() * 1e3
            );
        }
    }
}
