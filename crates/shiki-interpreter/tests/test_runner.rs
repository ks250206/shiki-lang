//! Test groups, fixture hooks, parameterized cases, snapshots and timeouts
//! (ADR 0087). Hooks run like nested blocks with `defer`.
use shiki_interpreter::{Probes, TestOptions, check};
use shiki_syntax::{Diagnostic, Span, load};

fn program(source: &str) -> shiki_syntax::Program {
    load(source, |_, _| Err(std::io::ErrorKind::NotFound.into())).unwrap()
}

fn check_error(source: &str) -> Diagnostic {
    match check(&program(source)) {
        Ok(_) => panic!("expected a diagnostic for {source}"),
        Err(d) => d,
    }
}

/// A test's name and its snapshot text or failure message.
type Outcome = (String, Result<Option<String>, String>);

/// (name, outcome) of every planned test and the combined output.
fn run(source: &str, options: &TestOptions) -> (Vec<Outcome>, String) {
    let program = program(source);
    let checked = check(&program).unwrap();
    let mut out = vec![];
    let results = checked
        .test_plan()
        .unwrap()
        .iter()
        .map(|case| {
            let result = checked
                .run_test_case(case, &mut out, options)
                .map_err(|d| format!("{}: {}", d.code, d.message));
            (case.name.clone(), result)
        })
        .collect();
    (results, String::from_utf8(out).unwrap())
}

const ACCOUNT: &str = r#"
struct Account { owner: String, balance: Int }

@before_each
fn opened() -> Account effects { Console } {
  println("open")
  Account { owner: "ada", balance: 100 }
}

@after_each
fn closed(a: Account) effects { Console } {
  println("close " + a.balance.to_string())
}

@test
fn starts(a: Account) effects { Console } {
  println("test starts")
  assert a.balance == 100
}

@describe("deposits") {
  @before_each
  fn plus_ten(a: Account) -> Account effects { Console } {
    println("plus ten")
    Account { owner: a.owner, balance: a.balance + 10 }
  }

  @after_each
  fn checked(a: Account) effects { Console } {
    println("check " + a.balance.to_string())
  }

  @test(cases = [(5, 115), (-10, 99)])
  fn adds(a: Account, amount: Int, expected: Int) {
    assert a.balance + amount == expected
  }

  @describe("logging") {
    @before_each
    fn note(a: Account) effects { Console } {
      println("note " + a.owner)
    }

    @test
    fn sees_inner_fixture(a: Account) {
      assert a.balance == 110
    }
  }
}
"#;

#[test]
fn hooks_thread_fixtures_and_run_like_nested_defer() {
    let (results, output) = run(ACCOUNT, &TestOptions::default());
    let names: Vec<_> = results.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(
        names,
        [
            "starts",
            "deposits/adds[0]",
            "deposits/adds[1]",
            "deposits/logging/sees_inner_fixture"
        ]
    );
    assert_eq!(results[0].1, Ok(None));
    assert_eq!(results[1].1, Ok(None));
    assert_eq!(
        results[2].1,
        Err("SHK-R003: assertion failed: left == right; left: 100, right: 99".into())
    );
    assert_eq!(results[3].1, Ok(None));
    // Outer before_each first, after_each innermost first, each receiving
    // the fixture of its own scope. A Unit before_each keeps the fixture.
    assert_eq!(
        output,
        "open\ntest starts\nclose 100\n\
         open\nplus ten\ncheck 110\nclose 100\n\
         open\nplus ten\ncheck 110\nclose 100\n\
         open\nplus ten\nnote ada\ncheck 110\nclose 100\n"
    );
}

#[test]
fn a_failing_hook_skips_inner_scopes_but_cleans_up_entered_ones() {
    let source = r#"
@after_each
fn outer() effects { Console } { println("outer after") }

@describe("g") {
  @before_each
  fn setup() effects { Console } {
    println("setup")
    assert 1 == 2
  }
  @after_each
  fn teardown() effects { Console } { println("inner after") }
  @test
  fn never() effects { Console } { println("never") }
}

@describe("h") {
  @after_each
  fn broken() { assert false }
  @test
  fn passes() {}
  @test
  fn fails() { assert 2 < 1 }
}
"#;
    let (results, output) = run(source, &TestOptions::default());
    assert_eq!(
        results[0].1,
        Err("SHK-R003: assertion failed: left == right; left: 1, right: 2".into())
    );
    assert_eq!(output, "setup\nouter after\nouter after\nouter after\n");
    // A cleanup failure fails a passing test; the test's own failure wins.
    assert_eq!(results[1].1, Err("SHK-R003: assertion failed".into()));
    assert_eq!(
        results[2].1,
        Err("SHK-R003: assertion failed: left < right; left: 2, right: 1".into())
    );
}

#[test]
fn parameterized_cases_cover_literals_tuples_and_arrays() {
    let source = r#"
@test(cases = [[1, 2, 3], [], [-4]])
fn sums(xs: Array[Int]) {
  let mut total = 0
  for x in xs { total += x }
  assert total <= 6
}

@test(cases = [("a", 'a', true, 1.5), ("bc", 'z', false, -0.5)])
fn mixed(s: String, c: Char, b: Bool, x: F64) {
  assert s.len() > 0
}

@test(cases = [((1, 2), 3)])
fn nested(pair: (Int, Int), sum: Int) {
  let (a, b) = pair
  assert a + b == sum
}

@test(cases = [(1, 2)])
fn whole(pair: (Int, Int)) {
  let (a, b) = pair
  assert a < b
}
"#;
    let program = program(source);
    let checked = check(&program).unwrap();
    let plan = checked.test_plan().unwrap();
    let rows: Vec<_> = plan
        .iter()
        .map(|c| (c.name.as_str(), c.case, c.arguments.as_deref()))
        .collect();
    assert_eq!(
        rows,
        [
            ("sums[0]", Some(0), Some("([1, 2, 3])")),
            ("sums[1]", Some(1), Some("([])")),
            ("sums[2]", Some(2), Some("([-4])")),
            ("mixed[0]", Some(0), Some("(\"a\", 'a', true, 1.5)")),
            ("mixed[1]", Some(1), Some("(\"bc\", 'z', false, -0.5)")),
            ("nested[0]", Some(0), Some("((1, 2), 3)")),
            ("whole[0]", Some(0), Some("((1, 2))")),
        ]
    );
    let mut out = vec![];
    for case in &plan {
        checked
            .run_test_case(case, &mut out, &TestOptions::default())
            .unwrap_or_else(|d| panic!("{}: {d:?}", case.name));
    }
}

#[test]
fn snapshot_tests_return_their_text() {
    let (results, _) = run(
        "@test(snapshot)\nfn table() -> String { \"a | b\\n1 | 2\\n\" }\n\
         @test(snapshot, cases = [1, 2])\nfn square(n: Int) -> String { (n * n).to_string() }",
        &TestOptions::default(),
    );
    assert_eq!(
        results,
        [
            ("table".into(), Ok(Some("a | b\n1 | 2\n".into()))),
            ("square[0]".into(), Ok(Some("1".into()))),
            ("square[1]".into(), Ok(Some("4".into()))),
        ]
    );
}

#[test]
fn timeouts_cancel_cooperatively_and_name_the_function() {
    let source = r#"
@test
fn spins() effects { Console } {
  defer { println("cleanup") }
  let mut i = 0
  while true { i += 1 }
}

@test(timeout_ms = 30)
async fn sleeps() effects { Async, Clock } {
  let _ = await Task.sleep(10000)
}

@test
fn quick() {}
"#;
    let started = std::time::Instant::now();
    let (results, output) = run(
        source,
        &TestOptions {
            timeout_ms: Some(40),
            ..Default::default()
        },
    );
    assert!(started.elapsed() < std::time::Duration::from_secs(20));
    assert_eq!(
        results,
        [
            (
                "spins".into(),
                Err("SHK-R009: test timed out after 40 ms".into())
            ),
            (
                "sleeps".into(),
                Err("SHK-R009: test timed out after 30 ms".into())
            ),
            ("quick".into(), Ok(None)),
        ]
    );
    // A deferred block still runs within the cancellation grace period.
    assert_eq!(output, "cleanup\n");
}

#[test]
fn async_tests_run_to_completion() {
    let (results, _) = run(
        r#"
async fn later(x: Int) -> Int effects { Async, Clock } {
  let _ = await Task.sleep(1)
  x + 1
}

@test
async fn waits() effects { Async, Clock } {
  assert await later(1) == 2
}
"#,
        &TestOptions::default(),
    );
    assert_eq!(results, [("waits".into(), Ok(None))]);
}

#[test]
fn signatures_are_checked_against_their_scope() {
    for (source, message) in [
        // A plain test may also return Result[Unit, E] or Option[Unit]
        // (#253); the rest says what does not fit (#250).
        (
            "@test fn a(x: Int) {}",
            "@test requires a parameterless function that returns Unit, Result[Unit, E] or Option[Unit]; parameters receive case values with @test(cases = [...]) or the fixture of an enclosing @before_each",
        ),
        (
            "@test fn a() -> Int { 1 }",
            "@test requires a parameterless function that returns Unit, Result[Unit, E] or Option[Unit]; this one returns Int",
        ),
        (
            "@test fn a() -> Result[Int, String] { Ok(1) }",
            "@test requires a parameterless function that returns Unit, Result[Unit, E] or Option[Unit]; this one returns Result[Int, String]",
        ),
        (
            "@test(cases = [1]) fn a() {}",
            "@test(cases = ...) needs a parameter for the case values",
        ),
        (
            "@test(cases = [1, \"x\"]) fn a(x: Int) {}",
            "test case \"x\" does not match the parameters (Int)",
        ),
        (
            "@test(cases = [1]) fn a(x: F64) {}",
            "test case 1 does not match the parameters (F64)",
        ),
        (
            "@test(cases = [(1, 2)]) fn a(x: Int, y: String) {}",
            "test case (1, 2) does not match the parameters (Int, String)",
        ),
        (
            "@test(cases = [1]) fn a(x: Int, y: Int) {}",
            "test case 1 does not match the parameters (Int, Int)",
        ),
        (
            "@test(cases = [1]) fn a(x: Option[Int]) {}",
            "test case 1 does not match the parameters (Option[Int])",
        ),
        (
            "@test(snapshot) fn a() {}",
            "@test(snapshot) must return the snapshot String",
        ),
        // A timeout alone keeps the plain rule.
        (
            "@test(timeout_ms = 5) fn a() -> Int { 1 }",
            "@test requires a parameterless function that returns Unit, Result[Unit, E] or Option[Unit]; this one returns Int",
        ),
        (
            "@test(cases = [1]) fn a(x: Int) -> Int { x }",
            "@test must return Unit, Result[Unit, E] or Option[Unit]",
        ),
        (
            "@before_each fn s() -> Int { 1 }\n@test fn a(n: Int, x: Int) {}",
            "@test takes parameters for case values only with cases = [...]",
        ),
        (
            "@before_each fn s() -> Int { 1 }\n@test fn a() {}",
            "@test in this scope takes the fixture of type Int as its first parameter",
        ),
        (
            "@before_each fn s() -> Int { 1 }\n@test fn a(x: String) {}",
            "@test in this scope takes the fixture of type Int as its first parameter",
        ),
        (
            "@before_each fn s(x: Int) {}\n@test fn a() {}",
            "@before_each takes no parameters: no enclosing @before_each returns a fixture",
        ),
        (
            "@before_each fn s() -> Int { 1 }\n@after_each fn e() {}\n@test fn a(x: Int) {}",
            "@after_each takes the fixture of type Int as its only parameter",
        ),
        (
            "@after_each fn e() -> Int { 1 }\n@test fn a() {}",
            "@after_each must return Unit",
        ),
        (
            "@before_each fn s() {}\n@before_each fn t() {}\n@test fn a() {}",
            "a test scope has at most one @before_each",
        ),
        (
            "@describe(\"g\") {\n@after_each fn e() {}\n@after_each fn f() {}\n}",
            "a test scope has at most one @after_each",
        ),
        (
            "@before_each fn s() -> Int { 1 }\n@describe(\"g\") {\n@before_each fn t() -> String { \"\" }\n@test fn a(x: Int) {}\n}",
            "@before_each takes the fixture of type Int as its only parameter",
        ),
        (
            "@before_each fn s[T]() {}",
            "invalid or shadowed type parameter",
        ),
        (
            "effect Ask() -> Int\n@before_each fn s() effects { Ask } {}",
            "unhandled effect Ask at entry point",
        ),
    ] {
        let d = check_error(source);
        assert_eq!(d.message, message, "{source}");
    }
    // Hook scopes are per file and per group: an inner group may produce a
    // fixture that its tests receive while outer tests take none.
    let (results, _) = run(
        "@describe(\"g\") {\n@before_each\nfn s() -> Int { 41 }\n@test\nfn a(n: Int) { assert n + 1 == 42 }\n}\n@test\nfn b() {}",
        &TestOptions::default(),
    );
    assert_eq!(results, [("g/a".into(), Ok(None)), ("b".into(), Ok(None))]);
}

#[test]
fn edition_2026_test_apis_keep_their_behavior() {
    let program = program(
        "@test fn ok() {}\n@test(cases = [1, 2]) fn small(n: Int) { assert n < 2 }\n@test fn later() {}",
    );
    let checked = check(&program).unwrap();
    let results = checked.run_tests(&mut vec![]);
    let names: Vec<_> = results
        .iter()
        .map(|(n, r)| (n.as_str(), r.is_ok()))
        .collect();
    assert_eq!(
        names,
        [
            ("ok", true),
            ("small[0]", true),
            ("small[1]", false),
            ("later", true)
        ]
    );
    // tests() stops at the first failure.
    assert_eq!(checked.tests(&mut vec![]).unwrap_err().code, "SHK-R003");
}

#[test]
fn coverage_counts_one_probe_per_executed_line() {
    let source = "fn pick(x: Int) -> Int {\n  if x > 0 {\n    1\n  } else {\n    2\n  }\n}\n\n@test\nfn positive() {\n  let mut i = 0\n  while i < 3 {\n    i += 1\n  }\n  assert pick(i) == 1\n}\n";
    let program = program(source);
    let checked = check(&program).unwrap();
    let line = |span: Span| Some(source[..span.start].matches('\n').count() + 1);
    let probes = checked.coverage_probes(line);
    let lines: Vec<_> = probes.iter().map(|(_, l)| *l).collect();
    assert_eq!(lines, [1, 2, 3, 5, 10, 11, 12, 13, 15]);
    let counts = Probes::new(probes.iter().map(|(s, _)| *s));
    let options = TestOptions {
        coverage: Some(counts.clone()),
        ..Default::default()
    };
    for case in checked.test_plan().unwrap() {
        checked.run_test_case(&case, &mut vec![], &options).unwrap();
    }
    let hits: Vec<_> = probes.iter().map(|(s, l)| (*l, counts.count(*s))).collect();
    // The loop body runs three times even where a fast path would skip it.
    assert_eq!(
        hits,
        [
            (1, 1),
            (2, 1),
            (3, 1),
            (5, 0),
            (10, 1),
            (11, 1),
            (12, 1),
            (13, 3),
            (15, 1)
        ]
    );
    // Files the caller does not map are left out.
    assert!(checked.coverage_probes(|_| None).is_empty());
}

/// Probe lines and their counts after running every test of `source`.
fn coverage(source: &str) -> Vec<(usize, u64)> {
    let program = program(source);
    let checked = check(&program).unwrap();
    let probes =
        checked.coverage_probes(|span| Some(source[..span.start].matches('\n').count() + 1));
    let counts = Probes::new(probes.iter().map(|(s, _)| *s));
    let options = TestOptions {
        coverage: Some(counts.clone()),
        ..Default::default()
    };
    for case in checked.test_plan().unwrap() {
        checked.run_test_case(&case, &mut vec![], &options).unwrap();
    }
    probes.iter().map(|(s, l)| (*l, counts.count(*s))).collect()
}

#[test]
fn coverage_counts_in_place_updates_defer_and_multiline_declarations() {
    // `s = s + "z"` and `xs = xs.push(..)` normally update in place without
    // evaluating the right-hand side as one expression.
    let source = r#"fn grow(
  n: Int,
) -> String {
  let mut s = ""
  let mut xs = [0]
  for i in 0..<n {
    s = s + "z"
    xs = xs.push(i)
  }
  s
}

@test
fn grows() {
  defer { let _ = 1 }
  defer {
    let _ = 2
  }
  assert grow(2) == "zz"
}
"#;
    assert_eq!(
        coverage(source),
        [
            (1, 1),
            (4, 1),
            (5, 1),
            (6, 1),
            (7, 2),
            (8, 2),
            (10, 1),
            (14, 1),
            (15, 1),
            (16, 1),
            (17, 1),
            (19, 1)
        ]
    );
}

#[test]
fn a_call_that_returns_after_its_deadline_times_out() {
    // The cleanup grace period lets `defer` finish, but the test still took
    // longer than its limit. Hooks are measured the same way.
    let (results, _) = run(
        r#"
@test(timeout_ms = 5)
async fn grace() effects { Async, Clock } {
  defer {
    let _ = await Task.sleep(80)
  }
}

@describe("slow setup") {
  @before_each
  async fn setup() effects { Async, Clock } {
    defer {
      let _ = await Task.sleep(80)
    }
  }

  @test(timeout_ms = 5)
  fn skipped() {}
}

@test(timeout_ms = 5)
fn fails_first() {
  assert 1 == 2
}
"#,
        &TestOptions::default(),
    );
    assert_eq!(
        results,
        [
            (
                "grace".into(),
                Err("SHK-R009: test timed out after 5 ms".into())
            ),
            (
                "slow setup/skipped".into(),
                Err("SHK-R009: test timed out after 5 ms".into())
            ),
            (
                "fails_first".into(),
                Err("SHK-R003: assertion failed: left == right; left: 1, right: 2".into())
            ),
        ]
    );
}

#[test]
fn fixtures_must_be_copyable() {
    for (fixture, setup) in [
        ("Ticket", "Ticket { id: 1 }"),
        ("(Int, Ticket)", "(1, Ticket { id: 1 })"),
        ("Option[Ticket]", "Some(Ticket { id: 1 })"),
    ] {
        let d = check_error(&format!(
            "affine struct Ticket {{ id: Int }}\n\n@before_each\nfn start() -> {fixture} {{ {setup} }}\n\n@after_each\nfn stop(t: {fixture}) {{}}\n\n@test\nfn uses(t: {fixture}) {{}}\n"
        ));
        assert_eq!(d.code, "SHK-T013", "{fixture}: {}", d.message);
        assert_eq!(
            d.message,
            format!(
                "a @before_each fixture is shared by every test of its scope: {fixture} is affine"
            )
        );
    }
}

#[test]
fn snapshot_keys_use_the_name_in_the_source_file() {
    let lib = "module report\n\n@describe(\"text\") {\n  @test(snapshot)\n  fn shows() -> String { \"x\" }\n\n  @test(snapshot, cases = [1, 2])\n  fn counts(n: Int) -> String { n.to_string() }\n}\n";
    let main = "import report\n\n@test(snapshot)\nfn local() -> String { \"y\" }\n";
    let imported = load(main, |path, _| {
        assert_eq!(path, "report");
        Ok(lib.to_owned())
    })
    .unwrap();
    let names = |program: &shiki_syntax::Program| {
        let checked = check(program).unwrap();
        let mut names: Vec<(String, String)> = checked
            .test_plan()
            .unwrap()
            .iter()
            .map(|c| (c.name.clone(), c.key.clone()))
            .collect();
        names.sort();
        names
    };
    let keys = |names: &[(String, String)]| {
        let mut keys: Vec<String> = names.iter().map(|(_, k)| k.clone()).collect();
        keys.sort();
        keys
    };
    let through_import = names(&imported);
    let direct = names(&program(lib));
    assert!(
        through_import
            .iter()
            .any(|(n, k)| n == "report.text/shows" && k == "text/shows")
    );
    assert_eq!(
        keys(&direct),
        ["text/counts[0]", "text/counts[1]", "text/shows"]
    );
    assert_eq!(
        keys(&through_import),
        ["local", "text/counts[0]", "text/counts[1]", "text/shows"]
    );
}

#[test]
fn tests_returning_result_or_option_fail_on_err_and_none() {
    // #253: a test may return Result[Unit, E] or Option[Unit] and use `?`;
    // `Err(e)` and `None` fail it with the value shown.
    let (results, _) = run(
        r#"
fn parse(s: String) -> Result[Int, String] {
  match s.parse[Int]() { Ok(n) => Ok(n), Err(_) => Err("bad number: " + s) }
}

async fn later(s: String) -> Result[Int, String] effects { Async } { parse(s) }

@test
fn passes() -> Result[Unit, String] {
  assert parse("42")? == 42
  Ok(())
}

@test
fn fails() -> Result[Unit, String] {
  assert parse("x")? == 0
  Ok(())
}

@test
fn missing() -> Option[Unit] {
  let empty: Array[Int] = []
  assert empty.first()? == 0
  Some(())
}

@test
async fn waits() -> Result[Unit, String] effects { Async } {
  assert await later("y")? == 0
  Ok(())
}

@test(cases = [1, 2])
fn cases(n: Int) -> Result[Unit, String] {
  if n == 2 { Err("two") } else { Ok(()) }
}
"#,
        &TestOptions::default(),
    );
    let failure = |text: &str| Err(format!("SHK-R011: the test returned {text}"));
    assert_eq!(
        results,
        [
            ("passes".into(), Ok(None)),
            ("fails".into(), failure("Err(\"bad number: x\")")),
            ("missing".into(), failure("None")),
            ("waits".into(), failure("Err(\"bad number: y\")")),
            ("cases[0]".into(), Ok(None)),
            ("cases[1]".into(), failure("Err(\"two\")")),
        ]
    );
}
