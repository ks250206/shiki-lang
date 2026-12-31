//! Issues #1142 and #1146: virtual frames of leaf bodies, scalar payloads in
//! registers, and poll chunks of counted loops. Each program runs on the
//! legacy evaluator, on the JIT and as an executable. Only an executable
//! publishes a depth limit, and only without a deadline. So it runs twice, and
//! every entry and exit takes place in the runtime under the deadline. The exit
//! status, stdout and the diagnostic (code, span, depth, backtrace) agree.
#![cfg(not(target_family = "wasm"))]
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

const CLI: &str = env!("CARGO_BIN_EXE_shiki");
const LIMIT: usize = shiki_interpreter::CALL_DEPTH_LIMIT;

fn quiet(c: &mut Command, dir: &Path, disable: &str) {
    c.current_dir(dir)
        .env("SHIKI_CACHE_DIR", dir.join("cache"))
        .env("SHIKI_BACKTRACE", "full")
        .env("SHIKI_EXCERPT", "0")
        .env("SHIKI_OPT_DISABLE", disable)
        .env_remove("SHIKI_NATIVE_TIMEOUT_MS")
        .env_remove("SHIKI_NATIVE_OPT_DISABLE")
        .env_remove("SHIKI_NATIVE_OPT_ENABLE")
        .env_remove("SHIKI_NATIVE_COUNTS")
        .env_remove("SHIKI_NATIVE_INSTRUMENT")
        .env_remove("CC");
}

type Seen = (Option<i32>, String, String);

fn observed(o: Output) -> Seen {
    let text = |b: Vec<u8>| String::from_utf8(b).unwrap();
    (o.status.code(), text(o.stdout), text(o.stderr))
}

/// The observation of the evaluator, after every other route agreed with it.
fn agree(src: &str, disable: &[&str]) -> Seen {
    let legacy = ["--target", "interpreter", "--pipeline", "legacy"];
    agree_with(&legacy, "none", src, disable)
}

/// `route` with the disable list `plain` gives the expected observation.
fn agree_with(route: &[&str], plain: &str, src: &str, disable: &[&str]) -> Seen {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(dir.join("p.shiki"), src).unwrap();
    let run = |disable: &str, args: &[&str]| {
        let mut c = Command::new(CLI);
        quiet(&mut c, dir, disable);
        c.args(args).output().unwrap()
    };
    let expected = observed(run(plain, &[&["run", "p.shiki"], route].concat()));
    for disable in disable {
        let jit = ["run", "p.shiki", "--target", "jit", "--pipeline", "core"];
        let seen = observed(run(disable, &jit));
        assert_eq!(seen, expected, "jit {disable}: {src}");
        let build = ["build", "p.shiki", "--target", "native", "-o", "p.bin"];
        let built = run(disable, &build);
        assert!(built.status.success(), "{built:?}");
        for deadline in [None, Some("600000")] {
            let mut c = Command::new(dir.join("p.bin"));
            quiet(&mut c, dir, "none");
            c.envs(deadline.map(|ms| ("SHIKI_NATIVE_TIMEOUT_MS", ms)));
            let native = observed(c.output().unwrap());
            assert_eq!(native, expected, "native {disable} {deadline:?}: {src}");
        }
    }
    expected
}

/// With and without inlined calls.
const CALLS: [&str; 2] = ["none", "inline"];

#[test]
fn a_trap_in_a_virtual_frame_reports_every_caller() {
    let src = |last: &str| {
        format!(
            r#"
fn half(a: Int, b: Int) -> Int {{ (a + 1) / b }}
fn both(a: Int, b: Int) -> Int {{ half(a, 2) + half(a, b) }}
fn at(xs: Array[Int], i: Int) -> Int {{ xs[i] }}
fn pick(c: Char, i: Int) -> Option[Char] {{ if i == 9 {{ None }} else {{ Some(c) }} }}
fn work(xs: Array[Int], n: Int) -> Int {{
  let mut s = 0
  for i in 0..<n {{
    s += both(s % 97 + i, n - i)
    s += match pick('é', i) {{ Some(c) => if c == 'é' {{ 233 }} else {{ 0 }}, None => at(xs, i % 3) }}
  }}
  s + {last}
}}
fn main() effects {{ Console }} {{
  let xs = [4, 5, 6]
  defer {{ println("done") }}
  println(work(xs, 20))
  println(work(xs, 7) + both(1, 0))
}}
"#
        )
    };
    // The last statement of `main` traps two calls below it.
    let (status, out, err) = agree(&src("0"), &CALLS);
    assert_eq!(status, Some(1));
    assert!(out.ends_with("done\n"), "{out}");
    assert!(err.contains("SHK-R002"), "{err}");
    for name in ["half", "both", "main"] {
        assert!(err.contains(name), "{err}");
    }
    // An index and an overflow, each in a leaf that has no frame of its own.
    let (_, _, err) = agree(&src("at(xs, n)"), &CALLS);
    assert!(err.contains("SHK-R004") || err.contains("index"), "{err}");
    let (_, _, err) = agree(&src("half(Int.MAX, n)"), &CALLS);
    assert!(err.contains("SHK-R001"), "{err}");
}

#[test]
fn a_leaf_at_the_depth_limit_fails_at_the_same_call() {
    // `main`, `down` for each n, then `outer` and `inner`. The evaluator stops
    // at the same depth, but blames another call. So the reference is the JIT,
    // which publishes no limit, without inlined calls.
    let real = ["--target", "jit", "--pipeline", "core"];
    let calls = [
        (3, None),
        (2, Some("inner")),
        (1, Some("outer")),
        (0, Some("down")),
    ];
    for (spare, last) in calls {
        let src = format!(
            r#"
fn inner(x: Int) -> Option[Int] {{ if x < 0 {{ None }} else {{ Some(x * 2) }} }}
fn outer(x: Int) -> Int {{ match inner(x + 1) {{ Some(v) => v, None => 0 }} }}
fn down(n: Int) -> Int {{ if n == 0 {{ outer(n) }} else {{ 1 + down(n - 1) - 1 }} }}
fn main() effects {{ Console }} {{
  defer {{ println(42) }}
  println(down({}))
}}
"#,
            LIMIT - 1 - spare
        );
        let (status, out, err) = agree_with(&real, "inline", &src, &CALLS);
        let Some(last) = last else {
            assert_eq!((status, out.as_str()), (Some(0), "2\n42\n"), "{err}");
            continue;
        };
        assert_eq!((status, out.as_str()), (Some(1), "42\n"), "{spare}: {err}");
        assert!(err.contains("SHK-R005"), "{spare}: {err}");
        assert!(err.contains(&format!("  0: {last} at")), "{spare}: {err}");
    }
}

#[test]
fn scalar_payloads_keep_their_exact_values() {
    let src = r#"
enum Side { Left, Right }
fn some_f64(x: F64, keep: Bool) -> Option[F64] { if keep { Some(x) } else { None } }
fn some_f32(x: F32, keep: Bool) -> Option[F32] { if keep { Some(x) } else { None } }
fn some_char(c: Char, keep: Bool) -> Option[Char] { if keep { Some(c) } else { None } }
fn some_side(b: Bool, keep: Bool) -> Option[Side] {
  if keep { Some(if b { Side.Left } else { Side.Right }) } else { None }
}
fn root(x: F64) -> Result[F64, Char] { if x < 0.0 { Err('負') } else { Ok(x.sqrt()) } }
fn count(x: F32, n: Int) -> Result[Int, F32] { if n == 0 { Err(x) } else { Ok(10 / n) } }
fn chain(x: F64) -> Result[F64, Char] {
  let a = root(x)?
  let b = root(a - 1.0)?
  Ok(a + b)
}
fn div(a: Int, b: Int) -> Result[Int, Int] { if b == 0 { Err(a) } else { Ok(a / b) } }
fn twice(a: Int, b: Int) -> Result[Int, Int] {
  let x = div(a, b)?
  let y = div(x, b - 1)?
  Ok(x + y)
}
// The sign of a zero shows in its inverse.
fn inverse(x: Option[F64]) -> F64 { match x { Some(v) => 1.0 / v, None => 7.5 } }
fn code(c: Option[Char]) -> Int { match c { Some(v) => if v > 'é' { 2 } else { 1 }, None => -1 } }
fn main() effects { Console } {
  let zero = 0.0
  for x in [1.5, -0.0, 0.0, 1.0 / zero, -1.0 / zero, zero / zero, 5e-324, 1e300] {
    println(some_f64(x, true))
    println(inverse(some_f64(x, true)))
    println(inverse(some_f64(x + 0.0, x < 2.0)))
    println(chain(x))
  }
  for x in [1.1, -0.0, 3.4e38] {
    let y = x.to_f32()
    println(some_f32(y, true))
    println(some_f32(y, false))
    println(count(y, 0))
    println(count(y, 3))
  }
  for c in ['a', '\0', 'é', '日', '😀', '\u{10FFFF}'] {
    println(some_char(c, true) == Some(c))
    println(code(some_char(c, true)))
    println(some_char(c, c != 'a'))
  }
  println([some_char('x', true), some_char('y', false)])
  println([some_f64(0.1, true), None])
  println(some_side(true, true))
  println(some_side(false, true) == Some(Side.Right))
  println(some_side(true, false))
  println(twice(12, 3))
  println(twice(12, 1))
  println(twice(12, 0))
}
"#;
    let (status, out, err) = agree(src, &CALLS);
    assert_eq!(status, Some(0), "{err}");
    assert!(out.contains("Some(-0)\n-inf\n"), "{out}");
    assert!(out.contains("Some('\u{10ffff}')\n"), "{out}");
}

#[test]
fn payloads_of_differentiated_programs_keep_their_tape() {
    let src = r#"
fn positive(x: F64) -> Option[F64] { if x > 0.0 { Some(x * x) } else { None } }
fn f(x: F64) -> F64 { match positive(x) { Some(v) => v * x, None => 0.0 } }
fn main() effects { Console } {
  println(3.0.grad(f))
  println(positive(2.0))
}
"#;
    agree(src, &CALLS);
}

#[test]
fn counted_loops_end_at_the_same_iteration() {
    let src = r#"
fn sum(n: Int) -> Int { let mut s = 0
  for i in 0..<n { s += i }
  s }
fn from(a: Int, b: Int) -> Int { let mut s = 0
  for i in a..<b { s += 1 + i % 2 }
  s }
fn upto(a: Int, b: Int) -> Int { let mut s = 0
  let mut i = a
  while i <= b { s += i % 5
    i += 1 }
  s }
fn step(a: Int, b: Int) -> Int { let mut s = 0
  let mut i = a
  while i < b { s += i % 11
    i += 7 }
  s * 100 + i % 100 }
fn nest(n: Int) -> Int { let mut s = 0
  for i in 0..<n { for j in i..<n { s += j - i }
    for k in 0..<3 { s += k } }
  s }
fn early(n: Int, m: Int) -> Int { let mut s = 0
  for i in 0..<n { if i == m { break }
    if i % 3 == 0 { continue }
    s += i }
  for i in 0..<n { if i == m { return s * 1000 + i }
    s += 1 }
  s }
fn each(xs: Array[Int]) -> Int { let mut s = 0
  for x in xs { s += x }
  for i in 0..<xs.len() { s += xs[i] * i }
  s }
fn reals(xs: Array[F64]) -> F64 { let mut s = 0.0
  for x in xs { s = s * 0.5 + x }
  s }
fn main() effects { Console } {
  for n in [-3, 0, 1, 2, 63, 64, 65, 127, 128, 129, 1000] {
    println((sum(n), from(-n, n), upto(-1, n), step(3, n), nest(n % 70)))
    println((early(n, 64), early(n, 0), early(64, n)))
    let mut xs: Array[Int] = []
    let mut ys: Array[F64] = []
    for i in 0..<n { xs = xs.push(i * i % 17)
      ys = ys.push(i.to_f64()) }
    println((each(xs), reals(ys)))
  }
  println((sum(Int.MIN), from(Int.MAX, Int.MIN), upto(1, Int.MIN)))
  println((from(Int.MAX - 70, Int.MAX), from(Int.MIN, Int.MIN + 130)))
  println((upto(Int.MAX - 70, Int.MAX - 1), step(Int.MAX - 500, Int.MAX - 7)))
}
"#;
    let (status, out, err) = agree(src, &["none", "inline", "bce"]);
    assert_eq!(status, Some(0), "{err}");
    assert!(out.contains("499500"), "{out}");
}

/// The header of a `while` loop computes its bound, so the first chunk must not
/// use a bound from before the loop, or from the previous iteration around it.
#[test]
fn a_bound_from_the_loop_header_limits_the_first_chunk() {
    let src = r#"
fn below(from: Int) -> Int { let mut s = 0
  let mut i = from
  while i < -50 { s += 1
    i += 1 }
  s * 1000 + i }
fn upto(from: Int) -> Int { let mut s = 0
  let mut i = from
  while i <= -60 { s += 1
    i += 3 }
  s * 1000 + i }
fn hundred() -> Int { let mut s = 0
  let mut i = 0
  while i < 100 { s += i
    i += 1 }
  s * 1000 + i }
fn indices(xss: Array[Array[String]]) -> Int { let mut s = 0
  for k in 0..<xss.len() { let xs = xss[k]
    let mut i = 0
    while i < xs.len() { s += i
      i += 1 } }
  s }
fn items(xss: Array[Array[String]]) -> Int { let mut s = 0
  for k in 0..<xss.len() { let xs = xss[k]
    let mut i = 0
    while i < xs.len() { s += xs[i].len()
      i += 1 } }
  s }
fn numbers(xss: Array[Array[Int]]) -> Int { let mut s = 0
  for k in 0..<xss.len() { let xs = xss[k]
    let mut i = 0
    while i < xs.len() { s += xs[i]
      i += 1 } }
  s }
fn shown(xss: Array[Array[String]]) -> Int effects { Console } { let mut s = 0
  for k in 0..<xss.len() { let xs = xss[k]
    let mut i = 0
    while i < xs.len() { s += xs[i].len()
      i += 1 }
    let mut j = -100
    while j < -50 { s += 1
      j += 1 }
    println((k, s)) }
  s }
fn row(n: Int) -> Array[String] { let mut xs: Array[String] = []
  for i in 0..<n { xs = xs.push("ab") }
  xs }
fn main() effects { Console } {
  println((below(-100), below(-51), below(-50), below(7)))
  println((upto(-200), upto(-60), upto(-59), hundred()))
  let xss = [row(100), row(3), row(0), row(70), row(65), row(1)]
  println((indices(xss), items(xss), shown(xss)))
  println(numbers([[1, 2, 3, 4, 5], [6], [], [7, 8]]))
}
"#;
    let (status, out, err) = agree(src, &["none", "inline", "bce"]);
    assert_eq!(status, Some(0), "{err}");
    let first = "(49950, 950, -50, 7)\n(46941, 943, -59, 4950100)\n";
    assert!(out.starts_with(first), "{out}");
    // 4950 + 3 + 0 + 2415 + 2080 + 0, and two bytes for each of 239 strings.
    assert!(out.contains("(9448, 478, 778)\n36\n"), "{out}");
}

#[test]
fn a_chunked_loop_traps_at_the_original_addition() {
    for body in [
        // The counter itself overflows, past an inclusive bound.
        "let mut i = Int.MAX - 100\n  while i <= n { s += 1\n    i += 1 }",
        "let mut i = Int.MAX - 100\n  while i < n { s += 1\n    i += 7 }",
        "for i in 0..<100 { s += n / (70 - i) }",
        "for i in 0..<n { s += Int.MAX / 80 }",
    ] {
        let src = format!(
            "fn work(n: Int) -> Int {{\n  let mut s = 0\n  {body}\n  s\n}}\n\
             fn main() effects {{ Console }} {{\n  defer {{ println(1) }}\n  println(work(Int.MAX))\n}}\n"
        );
        let (status, out, err) = agree(&src, &CALLS);
        assert_eq!((status, out.as_str()), (Some(1), "1\n"), "{src}{err}");
    }
}

#[test]
fn a_deadline_still_stops_chunked_and_versioned_loops() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    for body in [
        "for i in 0..<Int.MAX { s = s ^ i }",
        "loop { for x in [1, 2, 3] { s = s ^ x } }",
        "loop { for i in 0..<1 { s = s ^ i } }",
    ] {
        let src = format!(
            "fn work() -> Int {{\n  let mut s = 0\n  {body}\n  s\n}}\n\
             fn main() effects {{ Console }} {{\n  defer {{ println(1) }}\n  println(work())\n}}\n"
        );
        fs::write(dir.join("p.shiki"), &src).unwrap();
        let mut build = Command::new(CLI);
        quiet(&mut build, dir, "none");
        let built = build
            .args(["build", "p.shiki", "--target", "native", "-o", "p.bin"])
            .output()
            .unwrap();
        assert!(built.status.success(), "{built:?}");
        let mut jit = Command::new(CLI);
        jit.args(["run", "p.shiki", "--target", "jit"]);
        for mut c in [jit, Command::new(dir.join("p.bin"))] {
            quiet(&mut c, dir, "none");
            let run = c.env("SHIKI_NATIVE_TIMEOUT_MS", "20").output().unwrap();
            let (status, out, err) = observed(run);
            assert_eq!((status, out.as_str()), (Some(1), "1\n"), "{src}{err}");
            assert!(err.contains("SHK-R009"), "{src}{err}");
        }
    }
}
