//! The evaluator's call path and Int method dispatch (#225): every program
//! runs three ways, which must agree on the output and on the trap, its
//! position and its backtrace. `run` takes every fast path (frames kept
//! small, Int methods dispatched first, loops compiled to registers),
//! `debug` is the reference evaluator, which takes none of them, and
//! `profile` times every call out of line.
use std::sync::Arc;

use shiki_interpreter::check;
use shiki_syntax::{Diagnostic, parse};

type Outcome = (String, Option<Diagnostic>);

fn outcomes(source: &str) -> [Outcome; 3] {
    let source = source.to_owned();
    // The reference evaluator of a debug build needs a deep stack for the
    // recursion tests.
    std::thread::Builder::new()
        .stack_size(1 << 30)
        .spawn(move || {
            let program = parse(&source).unwrap();
            let checked = check(&program).unwrap();
            let mut out = vec![];
            let fast = checked.run(&mut out).err();
            let fast = (String::from_utf8(out).unwrap(), fast);
            let mut out = vec![];
            let reference = checked.debug(&mut out, Arc::new(|_, _, _| true)).err();
            let reference = (String::from_utf8(out).unwrap(), reference);
            let mut out = vec![];
            let profiled = checked.profile(&mut out, &Default::default()).err();
            let profiled = (String::from_utf8(out).unwrap(), profiled);
            [fast, reference, profiled]
        })
        .unwrap()
        .join()
        .unwrap()
}

/// The output of `source`, the same on every path.
fn agreed(source: &str) -> Outcome {
    let [fast, reference, profiled] = outcomes(source);
    for (path, other) in [("debug", &reference), ("profile", &profiled)] {
        assert_eq!(fast.0, other.0, "output of run and {path}");
        match (&fast.1, &other.1) {
            (None, None) => {}
            (Some(a), Some(b)) => {
                assert_eq!(
                    (a.code, &a.message, a.span),
                    (b.code, &b.message, b.span),
                    "trap of run and {path}"
                );
                assert_eq!(a.backtrace, b.backtrace, "backtrace of run and {path}");
            }
            (a, b) => panic!("run trapped with {a:?}, {path} with {b:?}"),
        }
    }
    fast
}

fn output(source: &str) -> String {
    let (out, error) = agreed(source);
    assert!(error.is_none(), "{error:?}");
    out
}

fn trap(source: &str) -> (String, Diagnostic) {
    let (out, error) = agreed(source);
    (out, error.expect("a trap"))
}

fn frames(d: &Diagnostic) -> Vec<&str> {
    let backtrace = d.backtrace.as_ref().expect("a backtrace");
    backtrace
        .frames
        .iter()
        .map(|f| f.function.as_str())
        .collect()
}

#[test]
fn recursion_and_mutual_recursion() {
    let out = output(
        r#"
fn fib(n: Int) -> Int { if n < 2 { n } else { fib(n - 1) + fib(n - 2) } }
fn is_even(n: Int) -> Bool { if n == 0 { true } else { is_odd(n - 1) } }
fn is_odd(n: Int) -> Bool { if n == 0 { false } else { is_even(n - 1) } }
fn ack(m: Int, n: Int) -> Int {
  if m == 0 { n + 1 } else if n == 0 { ack(m - 1, 1) } else { ack(m - 1, ack(m, n - 1)) }
}
fn digits(n: Int) -> String { if n == 0 { "" } else { digits(n - 1) + n.to_string() } }
fn main() effects { Console } {
  println(fib(15))
  println((is_even(1000), is_odd(777), is_even(7)))
  println(ack(2, 3))
  println(digits(12))
}
"#,
    );
    assert_eq!(out, "610\n(true, true, false)\n9\n123456789101112\n");
}

#[test]
fn closures_capture_and_names_shadow_functions() {
    let out = output(
        r#"
fn double(x: Int) -> Int { x * 2 }
fn adder(k: Int) -> fn(Int) -> Int { fn(x: Int) { x + k } }
fn twice(f: fn(Int) -> Int, x: Int) -> Int { f(f(x)) }
fn shadowing(double: fn(Int) -> Int, x: Int) -> Int { double(double(x)) }
fn main() effects { Console } {
  println(double(5))
  let add3 = adder(3)
  println((twice(add3, 10), twice(double, 10), shadowing(fn(x: Int) { x + 1 }, 0)))
  let double = fn(x: Int) { x * 3 }
  println(double(5))
  {
    let double = fn(x: Int) { x * 4 }
    println(double(5))
  }
  println(double(5))
  let k = 7
  println([1, 2, 3].iter().map(fn(x: Int) { x + k }).collect())
  let mut total = 0
  for i in 0..<5 {
    let mut step = i
    if i % 2 == 0 { step = step * 10 }
    total += step
  }
  println(total)
}
"#,
    );
    assert_eq!(out, "10\n(16, 40, 2)\n15\n20\n15\n[8, 9, 10]\n64\n");
}

#[test]
fn a_method_named_like_a_function_runs_the_method() {
    // A compiled loop once called the function `twice` for `i.twice(1)`.
    let out = output(
        r#"
trait Twice { fn twice(self: Self, k: Int) -> Int }
impl Twice for Int { fn twice(self: Self, k: Int) -> Int { self * 2 + k } }
fn twice(a: Int, b: Int) -> Int { a + b + 1000 }
fn main() effects { Console } {
  let mut s = 0
  for i in 0..<3 { s = s + i.twice(1) }
  println(s)
  println(5.twice(1))
  println(twice(5, 1))
}
"#,
    );
    assert_eq!(out, "9\n11\n1006\n");
}

#[test]
fn the_call_depth_limit_traps_with_a_backtrace() {
    for (source, functions) in [
        (
            "fn down(n: Int) -> Int { down(n + 1) + 1 }\nfn main() { down(0); }",
            &["down"][..],
        ),
        (
            "fn grow(s: String) -> String { grow(s + \"x\") }\nfn main() { grow(\"\"); }",
            &["grow"],
        ),
        (
            "fn ping(n: Int) -> Int { pong(n + 1) }\nfn pong(n: Int) -> Int { ping(n + 1) }\nfn main() { ping(0); }",
            &["ping", "pong"],
        ),
        (
            "struct Node { n: Int }\nimpl Node { fn deeper(self: Self) -> Int { Node { n: self.n + 1 }.deeper() + 1 } }\nfn main() { Node { n: 0 }.deeper(); }",
            &["Node.deeper"],
        ),
    ] {
        // A recursion compiled to registers counts its depth in its own
        // frames, so it may stop in the other function of a mutual
        // recursion than the evaluator does (as before #225): each path
        // traps, without the same position.
        for (out, error) in &outcomes(source) {
            let error = error.as_ref().expect(source);
            assert_eq!(out, "");
            assert_eq!(
                (error.code, error.message.as_str()),
                ("SHK-R005", "call depth limit exceeded"),
                "{source}"
            );
            let frames = frames(error);
            assert!(frames.len() > 1, "{source}: {frames:?}");
            assert!(functions.contains(&frames[0]), "{source}: {frames:?}");
        }
    }
    // Just below the limit, the same recursion returns.
    let n = shiki_interpreter::CALL_DEPTH_LIMIT - 2;
    let out = output(&format!(
        "fn count(n: Int) -> String {{ if n == 0 {{ \"done\" }} else {{ count(n - 1) }} }}\nfn main() effects {{ Console }} {{ println(count({n})) }}"
    ));
    assert_eq!(out, "done\n");
}

#[test]
fn traps_inside_calls_keep_their_backtrace() {
    let (out, error) = trap(
        r#"
fn pick(xs: Array[Int], i: Int) -> Int { xs[i] }
fn label(xs: Array[Int], i: Int) -> String { "at " + pick(xs, i).to_string() }
fn main() effects { Console } {
  println(label([1, 2], 1))
  println(label([1, 2], 5))
}
"#,
    );
    assert_eq!(out, "at 2\n");
    assert_eq!(error.code, "SHK-R007");
    assert_eq!(frames(&error), ["pick", "label", "main"]);
}

#[test]
fn contracts_hold_at_every_call() {
    let source = "fn f(n: Int) -> Int\nrequires n > 0\nensures result > n\n{ n + if n == 3 { -1 } else { 1 } }\n";
    let out = output(&format!(
        "{source}fn main() effects {{ Console }} {{ println((f(1), f(2), f(f(1)))) }}"
    ));
    assert_eq!(out, "(2, 3, 3)\n");
    for (n, message) in [(0, "precondition failed"), (3, "postcondition failed")] {
        let (_, error) = trap(&format!("{source}fn main() {{ f({n}); }}"));
        assert_eq!((error.code, error.message.as_str()), ("SHK-R004", message));
    }
}

#[test]
fn deferred_cleanups_run_on_every_exit() {
    let out = output(
        r#"
fn work(n: Int) -> Int effects { Console } {
  defer { println("cleanup " + n.to_string()) }
  if n > 1 { return n * 10 }
  defer { println("second " + n.to_string()) }
  n
}
fn first(xs: Array[Int]) -> Option[Int] effects { Console } {
  defer { println("first done") }
  let x = xs.first()?
  Some(x + 1)
}
fn main() effects { Console } {
  println(work(1))
  println(work(2))
  println((first([4]), first([])))
  for i in 0..<3 {
    defer { println("iteration " + i.to_string()) }
    if i == 1 { continue }
    println("body " + i.to_string())
  }
}
"#,
    );
    assert_eq!(
        out,
        "second 1\ncleanup 1\n1\ncleanup 2\n20\nfirst done\nfirst done\n(Some(5), None)\nbody 0\niteration 0\niteration 1\nbody 2\niteration 2\n"
    );
}

#[test]
fn assignments_and_assertions() {
    let out = output(
        r#"
struct Q { x: Int }
struct P { items: Array[Q] }
fn main() effects { Console } {
  let mut x = 1
  x = x + 1
  x += 5
  let mut s = "a"
  s += "b"
  s = s + "c"
  let mut xs = [1, 2, 3]
  xs[1] += 10
  xs[2] = 7
  let mut p = P { items: [Q { x: 1 }, Q { x: 2 }] }
  p.items[1].x = 20
  p.items[0].x += 5
  assert x == 7
  assert s.len() == 3
  println((x, s, xs, p.items[0].x, p.items[1].x))
}
"#,
    );
    assert_eq!(out, "(7, \"abc\", [1, 12, 7], 6, 20)\n");
    for (assertion, message) in [
        (
            "x == 8",
            "assertion failed: left == right; left: 7, right: 8",
        ),
        ("x > 7 && x < 9", "assertion failed"),
    ] {
        let (_, error) = trap(&format!(
            "fn main() {{\n  let mut x = 3\n  x += 4\n  assert {assertion}\n}}"
        ));
        assert_eq!((error.code, error.message.as_str()), ("SHK-R003", message));
    }
    let (_, error) = trap("fn main() {\n  let mut xs = [1, 2]\n  xs[2] += 1\n}");
    assert_eq!(error.code, "SHK-R007");
}

#[test]
fn early_exits_through_blocks_and_loops() {
    let out = output(
        r#"
fn first_even(xs: Array[Int]) -> Option[Int] {
  for x in xs { if x % 2 == 0 { return Some(x) } }
  None
}
fn plus_one(xs: Array[Int]) -> Option[Int] { Some(first_even(xs)? + 1) }
fn main() effects { Console } {
  println((plus_one([1, 4, 5]), plus_one([1, 3])))
  let mut found = ""
  'outer: for i in 0..<10 {
    for j in 0..<10 {
      if i * j == 12 {
        found = i.to_string() + "*" + j.to_string()
        break 'outer
      }
      if j > i { continue 'outer }
    }
  }
  println(found)
}
"#,
    );
    assert_eq!(out, "(Some(5), None)\n3*4\n");
}

#[test]
fn int_methods_outside_compiled_loops() {
    let cases: [(&str, String); 30] = [
        ("5.wrapping_add(3)", 8.to_string()),
        ("Int.MAX.wrapping_add(1)", i64::MIN.to_string()),
        ("Int.MIN.wrapping_sub(1)", i64::MAX.to_string()),
        (
            "Int.MAX.wrapping_mul(3)",
            i64::MAX.wrapping_mul(3).to_string(),
        ),
        ("Int.MIN.wrapping_neg()", i64::MIN.to_string()),
        ("Int.MAX.saturating_add(1)", i64::MAX.to_string()),
        ("Int.MIN.saturating_sub(1)", i64::MIN.to_string()),
        ("Int.MAX.saturating_mul(-2)", i64::MIN.to_string()),
        ("Int.MAX.checked_add(1)", "None".to_owned()),
        ("7.checked_sub(9)", "Some(-2)".to_owned()),
        ("Int.MIN.checked_mul(-1)", "None".to_owned()),
        ("7.checked_div(0)", "None".to_owned()),
        ("7.checked_rem(4)", "Some(3)".to_owned()),
        ("Int.MIN.checked_neg()", "None".to_owned()),
        ("(-4).checked_abs()", "Some(4)".to_owned()),
        (
            "(3.checked_pow(39), 3.checked_pow(40), 2.checked_pow(-1))",
            format!("(Some({}), None, None)", 3i64.pow(39)),
        ),
        ("2.pow(62)", (1i64 << 62).to_string()),
        ("(-2).pow(63)", i64::MIN.to_string()),
        ("10.rem_euclid(-3)", 10i64.rem_euclid(-3).to_string()),
        ("(-7).div_euclid(2)", (-7i64).div_euclid(2).to_string()),
        ("(-5).signum()", "-1".to_owned()),
        (
            "(12.gcd(18), 4.lcm(6), 17.isqrt(), 1000.ilog10())",
            "(Some(6), Some(12), Some(4), Some(3))".to_owned(),
        ),
        ("(-1).ilog2()", "None".to_owned()),
        ("5.abs_diff(-5)", "Some(10)".to_owned()),
        ("255.to_string_radix(16)", "ff".to_owned()),
        (
            "(6.count_ones(), 6.count_zeros(), 6.leading_zeros(), 6.trailing_zeros())",
            "(2, 62, 61, 1)".to_owned(),
        ),
        (
            "(1.rotate_left(65), 1.rotate_right(1), 1.swap_bytes())",
            format!("(2, {}, {})", i64::MIN, 1i64.swap_bytes()),
        ),
        (
            "(8.is_power_of_two(), 5.bit(2), 5.with_bit(1, true))",
            "(true, true, 7)".to_owned(),
        ),
        (
            "(7.clamp(0, 5), (-7).clamp(-3, 3), (-7).abs(), 3.min(9), 3.max(9))",
            "(5, -3, 7, 3, 9)".to_owned(),
        ),
        (
            "12.to_string() + Int.MIN.to_string()",
            format!("12{}", i64::MIN),
        ),
    ];
    let mut body = String::new();
    let mut expected = String::new();
    for (expr, value) in &cases {
        body.push_str(&format!("  println({expr})\n"));
        expected.push_str(&format!("{value}\n"));
    }
    let out = output(&format!("fn main() effects {{ Console }} {{\n{body}}}"));
    assert_eq!(out, expected);
    for (expr, code, message) in [
        ("Int.MIN.abs()", "SHK-R001", "integer overflow"),
        ("2.pow(-1)", "SHK-R007", "negative integer exponent"),
        ("2.pow(64)", "SHK-R001", "integer overflow"),
        ("5.rem_euclid(0)", "SHK-R002", "division by zero"),
        ("Int.MIN.div_euclid(-1)", "SHK-R001", "integer overflow"),
        ("5.bit(64)", "SHK-R001", "bit index out of range"),
        ("5.clamp(3, 1)", "SHK-R003", "clamp bounds out of order"),
        (
            "(-1).to_string_radix(37)",
            "SHK-R007",
            "invalid radix: expected 2..=36",
        ),
    ] {
        let source = format!("fn main() {{\n  let x = {expr}\n}}");
        let (_, error) = trap(&source);
        assert_eq!(
            (error.code, error.message.as_str()),
            (code, message),
            "{expr}"
        );
        assert_eq!(&source[error.span.start..error.span.end], expr, "{expr}");
    }
}

#[test]
fn int_methods_in_recursion_agree_with_loops() {
    // The same fold in a compiled loop and in a recursion the evaluator runs.
    let out = output(
        r#"
fn fold(i: Int, n: Int, acc: Int) -> Int {
  if i == n { acc } else {
    let x = i * 7919 - 5000
    fold(i + 1, n, acc.wrapping_mul(31).wrapping_add(x.pow(2).rotate_left(i) ^ x.clamp(-99, 99).signum() ^ x.count_ones() ^ x.saturating_sub(Int.MAX)))
  }
}
fn main() effects { Console } {
  let n = 300
  let mut acc = 0
  for i in 0..<n {
    let x = i * 7919 - 5000
    acc = acc.wrapping_mul(31).wrapping_add(x.pow(2).rotate_left(i) ^ x.clamp(-99, 99).signum() ^ x.count_ones() ^ x.saturating_sub(Int.MAX))
  }
  println(acc == fold(0, n, 0))
}
"#,
    );
    assert_eq!(out, "true\n");
}

#[test]
fn profiles_count_every_call() {
    let program = parse(
        "fn fib(n: Int) -> Int { if n < 2 { n } else { fib(n - 1) + fib(n - 2) } }\nfn label(n: Int) -> String { n.to_string() }\nfn main() effects { Console } { println(label(fib(10))) }",
    )
    .unwrap();
    let checked = check(&program).unwrap();
    let mut out = vec![];
    let stats = checked.profile(&mut out, &Default::default()).unwrap();
    assert_eq!(out, b"55\n");
    let calls = |name: &str| {
        stats
            .values()
            .find(|s| s.name == name)
            .map_or(0, |s| s.calls)
    };
    assert_eq!((calls("fib"), calls("label"), calls("main")), (177, 1, 1));
}
