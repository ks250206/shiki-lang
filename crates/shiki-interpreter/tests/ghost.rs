//! Specification-only functions (ADR 0074): where they may appear and what
//! execution does with them. The verifier tests live in shiki-cli/tests/proof.rs.
use shiki_interpreter::check;
use shiki_syntax::load;
use std::io::ErrorKind;

fn checked(src: &str) -> Result<String, String> {
    let program = load(src, |_, _| Err(ErrorKind::NotFound.into())).map_err(|e| e.message)?;
    let mut out = Vec::new();
    check(&program)
        .map_err(|e| format!("{} {}", e.code, e.message))?
        .run(&mut out)
        .map_err(|e| format!("{} {}", e.code, e.message))?;
    Ok(String::from_utf8(out).unwrap())
}

const SUM_TO: &str = "
ghost fn sum_to(n: Int) -> Int
  requires n >= 0
  decreases n
{
  if n == 0 { 0 } else { sum_to(n - 1) + n }
}
";

#[test]
fn ghost_clauses_are_skipped_at_run_time_and_other_clauses_still_run() {
    // Every clause below that calls a ghost fn is false at run time.
    let src = format!(
        "{SUM_TO}
fn total(n: Int) -> Int
  requires sum_to(n) < 0
  ensures result == sum_to(n) + 1
{{
  let mut s = 0
  for i in 0..<n
    invariant s == sum_to(i) + 7
  {{
    s += i + 1
  }}
  assert s == sum_to(n) - 1
  s
}}

fn main() effects {{ Console }} {{
  println(total(4))
}}
"
    );
    assert_eq!(checked(&src).unwrap(), "10\n");
    // An ordinary clause next to a ghost one is still checked.
    let src = format!(
        "{SUM_TO}
fn f(n: Int) -> Int
  requires sum_to(n) >= 0
  requires n > 0
{{ n }}

fn main() effects {{ Console }} {{
  println(f(0))
}}
"
    );
    let error = checked(&src).unwrap_err();
    assert!(error.starts_with("SHK-R004 precondition failed"), "{error}");
}

#[test]
fn ghost_functions_are_pure_terminating_closed_and_only_specify() {
    for (src, code, message) in [
        (
            "ghost fn f(x: Int) -> Int effects { Console } { x }",
            "SHK-E001",
            "must be pure",
        ),
        (
            "ghost fn f(n: Int) -> Int { if n == 0 { 0 } else { f(n - 1) } }",
            "SHK-T005",
            "requires decreases",
        ),
        (
            "ghost fn a(n: Int) -> Bool\n  decreases n\n{ n == 0 || b(n - 1) }\nghost fn b(n: Int) -> Bool { n != 0 && a(n - 1) }",
            "SHK-T005",
            "'b' requires decreases",
        ),
        (
            &format!("{SUM_TO}fn main() {{ let x = sum_to(3) }}"),
            "SHK-T005",
            "can only be used in specifications",
        ),
        (
            &format!("{SUM_TO}fn main() {{ let f = sum_to }}"),
            "SHK-T005",
            "not used as a value",
        ),
        (
            "fn g(n: Int) -> Int { n }\nghost fn f(n: Int) -> Int { g(n) }",
            "SHK-T005",
            "can only call ghost functions",
        ),
        (
            "ghost fn f(n: Int) -> Int {\n  let mut s = 0\n  for i in 0..<n { s += i }\n  s\n}",
            "SHK-T005",
            "cannot contain loops",
        ),
        (
            "ghost fn f(n: Int) -> Int {\n  while n > 0 {}\n  n\n}",
            "SHK-T005",
            "cannot contain loops",
        ),
        (
            "ghost fn f(n: Int) -> Int { let mut x = n\n x = 1\n x }",
            "SHK-T005",
            "assignment",
        ),
        (
            &format!("{SUM_TO}fn g(n: Int) -> Int\n  decreases sum_to(n)\n{{ n }}"),
            "SHK-T005",
            "can only be used in specifications",
        ),
        (
            &format!(
                "{SUM_TO}fn g(n: Int) {{\n  let mut i = 0\n  while i < n\n    decreases sum_to(n - i)\n  {{ i += 1 }}\n}}"
            ),
            "SHK-T005",
            "can only be used in specifications",
        ),
        (
            "ghost fn pos(x: Int) -> Bool { x > 0 }\nstruct P { x: Int, invariant pos(x) }",
            "SHK-T005",
            "can only be used in specifications",
        ),
        (
            "ghost fn main() {}",
            "SHK-T005",
            "main cannot be a ghost function",
        ),
    ] {
        let error = checked(src).unwrap_err();
        assert!(error.starts_with(code), "{src}: {error}");
        assert!(error.contains(message), "{src}: {error}");
    }
    // Execution skips an assert that calls a ghost fn, so it must not change
    // state or perform an effect that skipping would silently drop.
    let skipped = "an assert that calls a ghost function is skipped at run time";
    for (body, code) in [
        (
            "let mut x = 0\n  assert { x = 1; sum_to(x) == 1 }",
            "SHK-T005",
        ),
        (
            "let x = 0\n  assert { println(\"hi\"); sum_to(x) == 0 }",
            "SHK-E001",
        ),
        (
            "for x in [1] {\n    assert { if x > 0 { break }; sum_to(x) >= 0 }\n  }",
            "SHK-T005",
        ),
        (
            "let x: Option[Int] = None\n  assert { sum_to(x?) >= 0 }",
            "SHK-T005",
        ),
    ] {
        let src = format!("{SUM_TO}fn main() effects {{ Console }} {{\n  {body}\n}}");
        let error = checked(&src).unwrap_err();
        assert!(error.starts_with(code), "{src}: {error}");
        assert!(error.contains(skipped), "{src}: {error}");
    }
    // A pure ghost assert may bind locals. A local closure with the same
    // name shadows the ghost fn: that assert runs.
    let src = format!(
        "{SUM_TO}fn main() effects {{ Console }} {{
  let x = 2
  assert {{ let y = x + 1; sum_to(y) == 6 }}
  let sum_to = fn(v: Int) -> Int {{ v + 1 }}
  assert {{ println(\"ran\"); sum_to(x) == 3 }}
  println(x)
}}"
    );
    assert_eq!(checked(&src).unwrap(), "ran\n2\n");
    // Ghost fns may use quantifiers, other ghost fns, built-in methods and
    // asserts. A runtime closure in a contract cannot reach a ghost fn.
    let src = format!(
        "{SUM_TO}
ghost fn all_small(a: Array[Int], n: Int) -> Bool
  requires 0 <= n && n <= a.len()
{{
  assert n >= 0
  forall i: Int :: 0 <= i && i < n ==> a[i].abs() <= sum_to(n)
}}

fn f(a: Array[Int]) -> Int
  requires all_small(a, a.len())
{{ a.len() }}

fn main() effects {{ Console }} {{
  println(f([1, -2]))
}}
"
    );
    assert_eq!(checked(&src).unwrap(), "2\n");
}
