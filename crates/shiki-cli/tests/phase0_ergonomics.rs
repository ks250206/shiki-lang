// The CLI of these tests has no Stage 2, so their native builds ask for the
// deprecated bundle of the interpreter (ADR 0368). Machine code is compared
// with the interpreter by scripts/native_aot.py and the selfhost_* suites.
use std::{fs, process::Command};
use tempfile::tempdir;

fn shiki(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_shiki"))
        .args(args)
        .output()
        .unwrap()
}

fn run_all_targets(source: &str) -> String {
    let dir = tempdir().unwrap();
    let file = dir.path().join("main.shiki");
    fs::write(&file, source).unwrap();

    let interp = shiki(&["run", file.to_str().unwrap()]);
    assert!(
        interp.status.success(),
        "interpreter failed:\n{}",
        String::from_utf8_lossy(&interp.stderr)
    );
    let interp_out = String::from_utf8(interp.stdout).unwrap();

    let native_bin = dir.path().join("main_native");
    let build_native = shiki(&[
        "build",
        file.to_str().unwrap(),
        "--target",
        "native",
        "--pipeline",
        "legacy",
        "-o",
        native_bin.to_str().unwrap(),
    ]);
    assert!(
        build_native.status.success(),
        "native build failed:\n{}",
        String::from_utf8_lossy(&build_native.stderr)
    );
    let native_run = Command::new(&native_bin).output().unwrap();
    assert!(
        native_run.status.success(),
        "native run failed:\n{}",
        String::from_utf8_lossy(&native_run.stderr)
    );
    let native_out = String::from_utf8(native_run.stdout).unwrap();
    assert_eq!(interp_out, native_out, "native output mismatch");

    if Command::new("node").arg("--version").output().is_ok() {
        let js_out = dir.path().join("main.mjs");
        let build_js = shiki(&[
            "build",
            file.to_str().unwrap(),
            "--target",
            "js",
            "-o",
            js_out.to_str().unwrap(),
        ]);
        assert!(
            build_js.status.success(),
            "js build failed:\n{}",
            String::from_utf8_lossy(&build_js.stderr)
        );
        let node_run = Command::new("node").arg(&js_out).output().unwrap();
        assert!(
            node_run.status.success(),
            "js run failed:\n{}",
            String::from_utf8_lossy(&node_run.stderr)
        );
        let js_stdout = String::from_utf8(node_run.stdout).unwrap();
        assert_eq!(interp_out, js_stdout, "js output mismatch");
    }

    interp_out
}

fn check_fails(source: &str, expected_code: &str) {
    let dir = tempdir().unwrap();
    let file = dir.path().join("bad.shiki");
    fs::write(&file, source).unwrap();
    let out = shiki(&["check", file.to_str().unwrap()]);
    assert!(
        !out.status.success(),
        "expected check failure ({expected_code}) for:\n{source}"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains(expected_code),
        "expected {expected_code}, got:\n{stderr}"
    );
}

#[test]
fn issue_447_implicit_dot_optional_chain_coalesce_and_pipe_placeholder() {
    let source = r#"
enum Color { Red, Green, Rgb(Int, Int, Int), Named { label: String } }
struct Inner { tag: Option[String] }
struct Outer { inner: Option[Inner] }

impl Inner {
  fn greet(self: Inner, prefix: String) -> Option[String] {
    self.tag.map(fn(t) { prefix + t })
  }
}

fn pair_color(flag: Bool) -> (Color, Option[Int]) {
  if flag { (.Red, Some(1)) } else { (.Green, None) }
}

fn sub3(a: Int, b: Int, c: Int) -> Int { a - b - c }

fn early_default(x: Option[Int]) -> Int {
  let v = x ?? return -1
  v * 10
}

fn main() effects { Console, State } {
  let c: Color = .Rgb(1, 2, 3)
  let n: Color = .Named { label: "sky" }
  println((c == .Rgb(1, 2, 3), n == .Named { label: "sky" }, pair_color(true)))

  let hits = Cell.new(0)
  let bump = fn(s: String) effects { State } {
    hits.set(hits.get() + 1)
    s
  }
  let some_outer = Outer { inner: Some(Inner { tag: Some("shiki") }) }
  let none_outer = Outer { inner: None }
  println((
    some_outer.inner?.greet(bump("hi:")) ?? bump("fallback"),
    none_outer.inner?.greet(bump("never:")) ?? bump("fallback"),
    hits.get(),
  ))
  let opt_chain: Option[Int] = None ?? Some(7) ?? Some(9)
  println((opt_chain, early_default(None), early_default(Some(4))))
  println(2 |> sub3(10, _, 3))
}
"#;
    let out = run_all_targets(source);
    assert_eq!(
        out,
        "(true, true, (Red, Some(1)))\n(\"hi:shiki\", \"fallback\", 2)\n(Some(7), -1, 40)\n5\n"
    );

    // Unconstrained implicit dot and duplicate pipe placeholders must error.
    check_fails("fn main() { let x = .Pending }", "SHK-T003");
    check_fails(
        "fn f(a: Int, b: Int) -> Int { a + b }\nfn main() { let _ = 1 |> f(_, _) }",
        "SHK-P001",
    );
}

#[test]
fn issue_448_is_prefix_patterns_chained_comparisons_and_in() {
    let source = r#"
enum Status { Pending, Done(Int) }

fn in_range_direct(n: Int) -> Bool {
  n in 0..<10
}

fn chain_direct(x: Int) -> Bool {
  0 <= x < 10
}

fn main() effects { Console, State } {
  let s = Status.Done(42)
  println((s is .Done(40..=50), s is .Pending, "Bearer tok" is "Bearer " .. _))
  let city = match "予約:大阪" {
    "予約:" .. rest => rest,
    _ => "none",
  }
  println(city)

  let c = Cell.new(0)
  let bump = fn(v: Int) effects { State } {
    c.set(c.get() + 1)
    v
  }
  let short = 10 <= bump(5) < bump(20)
  println((short, c.get(), 3 == 3 == 3, 3 == 3 == 4, chain_direct(5), in_range_direct(5)))

  let longer = bump(1) == bump(1) != bump(1) == bump(9)
  println((longer, c.get(), (3 == 3) == true, (1 + 1) < 3 <= 3 < 4))

  let set = Set.from(["a", "b"])
  let m = Map.new().insert("k", 1)
  println((s in [.Pending, .Done(42)], "a" in set, "k" in m, "z" in m, "lo" in "hello", 0.5 in 0.0..=1.0))
  // Contextual identifier named `is` remains valid.
  let is = 3
  println(is)
}
"#;
    let out = run_all_targets(source);
    assert_eq!(
        out,
        "(true, false, true)\n大阪\n(false, 1, true, false, true, true)\n(false, 4, true, true)\n(true, true, true, false, true, true)\n3\n"
    );

    check_fails("fn main() { let _ = 1 in 2 }", "SHK-T001");
}

#[test]
fn issue_449_errdefer_async_cancellation_and_use_flattening() {
    let source = r#"
effect Tag(s: String) -> Unit

fn tx(mode: Int) -> Result[Int, String] effects { Console } {
  defer { println("d1") }
  errdefer { println("e1") }
  defer { println("d2") }
  errdefer { println("e2") }
  if mode == 1 {
    let e: Result[Int, String] = Err("try")
    let _ = e?
  }
  if mode == 2 {
    return Err("ret")
  }
  if mode == 3 {
    Err("tail")
  } else {
    Ok(7)
  }
}

async fn slow_cancel(flag: Cell[Int]) -> Unit effects { Async, Clock, State } {
  errdefer { flag.set(flag.get() + 10) }
  defer { flag.set(flag.get() + 1) }
  let _ = await Task.sleep(500)
}

async fn main() -> Result[Unit, String] effects { Async, Clock, Console, State } {
  println(tx(0))
  println(tx(1))
  println(tx(2))
  println(tx(3))

  let m = (await Mutex.new(10))?
  let got = {
    use n <- await Mutex.with(m)
    (n + 5, n * 3)
  }
  println(got)

  let (v, cap) = {
    use <- Console.capture()
    use <- Tag.handle(_, fn(s: String) effects { Console } { println("[" + s + "]") })
    Tag("a")
    let use = 40
    let errdefer = 2
    use + errdefer
  }
  println((v, cap))

  let flag = Cell.new(0)
  let _ = await Task.timeout(30, slow_cancel(flag))
  println(flag.get())
  Ok(())
}
"#;
    let out = run_all_targets(source);
    assert_eq!(
        out,
        "d2\nd1\nOk(7)\ne2\nd2\ne1\nd1\nErr(\"try\")\ne2\nd2\ne1\nd1\nErr(\"ret\")\ne2\nd2\ne1\nd1\nErr(\"tail\")\nOk(30)\n(42, \"[a]\\n\")\n11\n"
    );

    check_fails("fn main() { errdefer { return } }", "SHK-T005");
}

#[test]
fn issue_450_comptime_pure_user_functions_imported_and_diagnostics() {
    let dir = tempdir().unwrap();
    let helper = dir.path().join("helper.shiki");
    let main = dir.path().join("main.shiki");
    fs::write(
        &helper,
        r#"
module helper

pub const BASE: Int = 10

pub struct Summary {
  pub total: Int,
  pub tag: String,
}

pub fn sum_squares(n: Int) -> Int {
  let mut acc = 0
  for i in 1..=n {
    acc += i * i
  }
  acc
}

pub fn make_summary(n: Int) -> Summary {
  Summary { total: sum_squares(n) + BASE, tag: "ok" }
}
"#,
    )
    .unwrap();
    fs::write(
        &main,
        r#"
import helper

const N: Int = 5

fn main() effects { Console } {
  comptime { assert helper.sum_squares(N) == 55 }
  let s = comptime { helper.make_summary(N) }
  println((s.total, s.tag))
}
"#,
    )
    .unwrap();

    // Run on Interpreter, Native, and JS with imported pure comptime functions.
    let interp = shiki(&["run", main.to_str().unwrap()]);
    assert!(
        interp.status.success(),
        "interpreter failed:\n{}",
        String::from_utf8_lossy(&interp.stderr)
    );
    let interp_out = String::from_utf8(interp.stdout).unwrap();
    assert_eq!(interp_out, "(65, \"ok\")\n");

    let native_bin = dir.path().join("app_native");
    let build_native = shiki(&[
        "build",
        main.to_str().unwrap(),
        "--target",
        "native",
        "--pipeline",
        "legacy",
        "-o",
        native_bin.to_str().unwrap(),
    ]);
    assert!(
        build_native.status.success(),
        "native build failed:\n{}",
        String::from_utf8_lossy(&build_native.stderr)
    );
    let native_out = String::from_utf8(Command::new(&native_bin).output().unwrap().stdout).unwrap();
    assert_eq!(native_out, interp_out);

    if Command::new("node").arg("--version").output().is_ok() {
        let js_file = dir.path().join("app.mjs");
        let build_js = shiki(&[
            "build",
            main.to_str().unwrap(),
            "--target",
            "js",
            "-o",
            js_file.to_str().unwrap(),
        ]);
        assert!(
            build_js.status.success(),
            "js build failed:\n{}",
            String::from_utf8_lossy(&build_js.stderr)
        );
        let js_out =
            String::from_utf8(Command::new("node").arg(&js_file).output().unwrap().stdout).unwrap();
        assert_eq!(js_out, interp_out);
    }

    // Diagnostic checks: SHK-C001 (effectful / runtime capture), SHK-C002 (budget), SHK-C003 (assert/trap).
    check_fails(
        "fn noisy() -> Int effects { Console } { println(\"x\"); 1 }\nfn main() effects { Console } { let _ = comptime { noisy() } }",
        "SHK-C001",
    );
    check_fails(
        "fn id(x: Int) -> Int { x }\nfn main() { let x = 1; let _ = comptime { id(x) } }",
        "SHK-C001",
    );
    check_fails(
        "fn spin(n: Int) -> Int { let mut i = n; while true { i += 1 }; i }\nfn main() { let _ = comptime { spin(0) } }",
        "SHK-C002",
    );
    check_fails(
        "fn deep(n: Int) -> Int { if n == 0 { 0 } else { 1 + deep(n - 1) } }\nfn main() { let _ = comptime { deep(100) } }",
        "SHK-C002",
    );
    check_fails(
        "fn bad(n: Int) -> Bool { n > 10 }\nfn main() { comptime { assert bad(3) } }",
        "SHK-C003",
    );
}

#[test]
fn opus_review_regressions() {
    let source = r#"
enum Status { Pending, Running(Int), Named { label: String } }
enum Color { Red, Green }
struct Boxed { maybe: Option[Int] }
struct Inner { v: Int }

fn with_admin(s: String) -> Array[String] {
  [s, "admin"]
}

fn unwrap_maybe(o: Option[Boxed], log: Cell[Int]) -> Option[Int] effects { State } {
  let n: Option[Int] = o?.maybe
  log.set(log.get() + 1)
  n
}

fn double_try_ops(
  r_bool: Result[Result[Bool, String], String],
  r_int: Result[Result[Int, String], String],
  r_inner: Result[Result[Inner, String], String],
) -> Result[Int, String] {
  let a = if r_bool?? { 1 } else { 0 }
  let b = match r_int?? {
    10 => 2,
    _ => 3,
  }
  let c = r_int?? - 1
  let d = r_inner??.v
  let e = if r_int?? in [10, 20] { 10 } else { 0 }
  let g = if r_int?? is 10 { 0 } else { 99 }
  let Ok(f) = r_int? else { return Err("bad") }
  Ok(a + b + c + d + e + f + g)
}

fn double_try_else(r: Result[Result[Int, String], String]) -> Result[Int, String] {
  let 10 = r?? else { return Ok(-1) }
  Ok(10)
}

trait ComptimeDefault {
  fn answer(self: Self) -> Int {
    comptime { 20 + 22 }
  }
}

struct UnitImpl {}
impl ComptimeDefault for UnitImpl {}

fn main() effects { Console, State } {
  // P0-1: `lhs in rhs` evaluates `lhs` before `rhs` even when `rhs` moves `lhs`.
  let name = "alice"
  let in_fn = name in with_admin(name)
  let a = "bob"
  let in_arr = a in [a]
  let mut k = 3
  let in_mut_range = k in { k = 10; 0 }..<5
  println((in_fn, in_arr, in_mut_range, k))

  // P0-2: `let n: Option[Int] = o?.maybe` inside Option-returning fn early-returns.
  let log = Cell.new(0)
  let r1 = unwrap_maybe(None, log)
  let r2 = unwrap_maybe(Some(Boxed { maybe: Some(9) }), log)
  println((r1, r2, log.get()))

  // P0-3: double-try `??` disambiguation before `{`, `else`, `as`, `- 1`, `.v`.
  println((
    double_try_ops(Ok(Ok(true)), Ok(Ok(10)), Ok(Ok(Inner { v: 5 }))),
    double_try_else(Ok(Ok(7))),
  ))

  // P1-1: `if s is .Variant { ... }` without swallowing `{` as struct pattern.
  let s = Status.Pending
  let matched = if s is .Pending { 1 } else { 0 }
  let n = Status.Named { label: "ok" }
  let matched_struct = if n is (.Named { label: "ok" }) { 1 } else { 0 }
  println((matched, matched_struct))

  // P1-2: `in` and `is` bind tighter than `==`, and `<` binds tighter than `==`.
  println((false == 3 in [1, 2], false == s is .Running(_), 1 < 2 == true))

  // P1-4: deferred comptime inside trait default method.
  println(UnitImpl {}.answer())

  // P2-4: implicit dot inferred from earlier branch of `if` / `match`.
  let flag = false
  let c1 = if flag { Color.Red } else { .Green }
  let c2 = match 1 {
    0 => Color.Red,
    _ => .Green,
  }
  println((c1, c2))

  // P2-8: `use = a<-1` is assignment, not a `use` statement.
  let mut use = false
  let x = 0
  use = x<-1
  println(use)
}
"#;
    let out = run_all_targets(source);
    assert_eq!(
        out,
        "(true, true, true, 10)\n(None, Some(9), 1)\n(Ok(37), Ok(-1))\n(1, 1)\n(true, true, true)\n42\n(Green, Green)\nfalse\n"
    );

    // P1-4: failing deferred comptime inside a trait default method must fail check.
    check_fails(
        "fn fail_at(n: Int) -> Bool { n > 0 }\ntrait T { fn f(self: Self) -> Int { comptime { assert fail_at(0) }; 1 } }\nstruct S {}\nimpl T for S {}\nfn main() { let _ = S {}.f() }",
        "SHK-C003",
    );

    // P0-4, P1-3, P2-11: formatter preserves double-try, struct update `..r`,
    // `is.sorted()`, and `"Bearer " .. token`.
    let fmt_input = r#"struct Range {
  lo: Int,
  hi: Int,
}
struct Boxed {
  v: Int,
}

fn check_fmt(
  r: Result[Result[Int, String], String],
  q: Result[Result[Boxed, String], String],
  s: String,
) -> Result[Int, String] {
  let is = [3, 1, 2]
  let _ = is.sorted()
  let r0 = Range { lo: 0, hi: 5 }
  let _ = Range { hi: 10, ..r0 }
  let _ = match s {
    "Bearer " .. token => token,
    _ => "",
  }
  let a = r?? - 1
  let b = q??.v
  let c = if r?? == 1 { 1 } else { 0 }
  Ok(a + b + c)
}
"#;
    let dir = tempdir().unwrap();
    let file = dir.path().join("fmt.shiki");
    fs::write(&file, fmt_input).unwrap();
    let fmt_out = shiki(&["fmt", "--check", file.to_str().unwrap()]);
    assert!(
        fmt_out.status.success(),
        "formatter changed canonical source:\n{}",
        String::from_utf8_lossy(&fmt_out.stderr)
    );
}
