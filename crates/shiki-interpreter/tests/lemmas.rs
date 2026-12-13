//! Lemmas and structural measures (ADR 0089): where lemmas may be called,
//! which measures are accepted, and that execution never runs either. The
//! verifier tests live in shiki-cli/tests/proof.rs.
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

const LIST: &str = "
enum List {
  Nil,
  Cons(Int, List),
}

ghost fn length(l: List) -> Int
  decreases l
  ensures result >= 0
{
  match l {
    Nil => 0,
    Cons(_, rest) => 1 + length(rest),
  }
}

lemma fn nonempty(l: List)
  requires length(l) > 0
  ensures l != Nil
{
}
";

#[test]
fn lemma_calls_and_structural_measures_never_run() {
    // Every lemma call below would fail if it ran: its precondition is
    // false and its argument traps. The enum measure of `len` is never
    // compared, so the call on the same list is not a run-time error.
    let src = format!(
        "{LIST}
fn len(l: List) -> Int
  decreases l
{{
  match l {{
    Nil => 0,
    Cons(_, rest) => {{
      nonempty(Nil)
      1 + len(rest)
    }},
  }}
}}

fn same(l: List, again: Bool) -> Int
  decreases l
{{
  if again {{ same(l, false) }} else {{ len(l) }}
}}

fn main() effects {{ Console }} {{
  let xs = [1, 2]
  nonempty(Cons(xs[7], Nil))
  let unit = nonempty(Nil)
  let l = Cons(1, Cons(2, Cons(3, Nil)))
  if len(l) > 0 {{ nonempty(l) }}
  for _ in 0..<2 {{
    nonempty(Nil)
  }}
  let f = fn(k: Int) -> Int {{
    nonempty(Nil)
    k + 1
  }}
  println((len(l), same(l, true), f(1), unit == ()))
}}
"
    );
    assert_eq!(checked(&src).unwrap(), "(3, 3, 2, true)\n");
}

#[test]
fn lemmas_are_pure_terminating_proof_steps() {
    for (src, code, message) in [
        (
            "lemma fn f(x: Int) effects { Console } {}".to_string(),
            "SHK-E001",
            "lemmas must be pure",
        ),
        (
            "lemma fn main() {}".into(),
            "SHK-T005",
            "main cannot be a lemma",
        ),
        (
            "lemma fn f(n: Int) { f(n - 1) }".into(),
            "SHK-T005",
            "recursive lemma 'f' requires decreases",
        ),
        (
            "lemma fn a(n: Int)\n  decreases n\n{ b(n - 1) }\nlemma fn b(n: Int) { a(n - 1) }".into(),
            "SHK-T005",
            "'b' requires decreases",
        ),
        (
            "fn g(n: Int) -> Int { n }\nlemma fn f(n: Int)\n  ensures g(n) == n\n{}".into(),
            "SHK-T005",
            "can only call ghost functions",
        ),
        (
            "lemma fn f(n: Int) {\n  let mut x = n\n  x = 1\n}".into(),
            "SHK-T005",
            "assignment",
        ),
        (
            "lemma fn f(n: Int) {\n  for i in 0..<n {}\n}".into(),
            "SHK-T005",
            "cannot contain loops",
        ),
        // A lemma call is a proof step in a body, never a specification.
        (
            format!("{LIST}fn f(l: List) -> Int\n  requires nonempty(l) == ()\n{{ 0 }}"),
            "SHK-T005",
            "not in specifications",
        ),
        (
            format!("{LIST}fn f(l: List) -> Int\n  ensures {{ nonempty(l); true }}\n{{ 0 }}"),
            "SHK-T005",
            "not in specifications",
        ),
        (
            format!("{LIST}fn f(l: List) {{\n  assert {{ nonempty(l); true }}\n}}"),
            "SHK-T005",
            "not in specifications",
        ),
        (
            format!("{LIST}ghost fn g(l: List) -> Int {{\n  nonempty(l)\n  0\n}}"),
            "SHK-T005",
            "not in specifications or ghost functions",
        ),
        (
            format!("{LIST}lemma fn g(l: List)\n  ensures {{ nonempty(l); true }}\n{{}}"),
            "SHK-T005",
            "not in specifications",
        ),
        (
            format!("{LIST}lemma fn g(l: List)\n  ensures true\n{{ assert {{ nonempty(l); true }} }}"),
            "SHK-T005",
            "not in specifications",
        ),
        (
            format!("{LIST}fn g(l: List) -> Int\n  requires {{ let c = fn() {{ nonempty(l) }}; c(); true }}\n{{ 0 }}"),
            "SHK-T005",
            "not in specifications",
        ),
        (
            format!("{LIST}fn f() {{ let g = nonempty }}"),
            "SHK-T005",
            "not used as a value",
        ),
        (
            format!("{LIST}fn f(l: List) -> Int\n  decreases length(l)\n{{ 0 }}"),
            "SHK-T005",
            "can only be used in specifications",
        ),
        // Skipped at run time, so its arguments are specifications.
        (
            format!("{LIST}fn f(l: List) {{\n  let mut x = 0\n  nonempty({{ x = 1; l }})\n}}"),
            "SHK-T005",
            "a lemma call is skipped at run time, so its arguments cannot assign",
        ),
        (
            format!(
                "{LIST}fn f(l: List) effects {{ Console }} {{\n  nonempty({{ println(\"hi\"); l }})\n}}"
            ),
            "SHK-E001",
            "a lemma call is skipped at run time, so its arguments cannot perform effects",
        ),
        (
            format!(
                "{LIST}fn f(l: Option[List]) -> Option[Int] {{\n  nonempty(l?)\n  Some(0)\n}}"
            ),
            "SHK-T005",
            "cannot use '?'",
        ),
        // A measure is an Int or an enum value.
        (
            "fn f(s: String) -> Int\n  decreases s\n{ 0 }".into(),
            "SHK-T001",
            "",
        ),
        (
            "struct P { x: Int }\nghost fn f(p: P) -> Int\n  decreases p\n{ 0 }".into(),
            "SHK-T001",
            "",
        ),
        (
            "fn f(n: Int) {\n  let mut l = 0\n  while l < n\n    decreases Some(l)\n  { l += 1 }\n}".into(),
            "SHK-T001",
            "",
        ),
    ] {
        let error = checked(&src).unwrap_err();
        assert!(error.starts_with(code), "{src}: {error}");
        assert!(error.contains(message), "{src}: {error}");
    }
    // Lemmas may call ghost fns and other lemmas, use quantifiers, asserts,
    // lets and matches; arguments of a lemma call may call ghost fns.
    let src = format!(
        "{LIST}
lemma fn both(l: List)
  requires length(l) > 0
  decreases l
  ensures l != Nil && forall k: Int :: k == length(l) ==> k > 0
{{
  let n = length(l)
  assert n > 0
  nonempty(l)
  match l {{
    Nil => {{}},
    Cons(_, rest) => if length(rest) > 0 {{ both(rest) }},
  }}
}}

fn f(l: List) -> Int {{
  if l != Nil {{ both(Cons(length(l), l)) }}
  1
}}

fn main() effects {{ Console }} {{
  println(f(Nil))
}}
"
    );
    assert_eq!(checked(&src).unwrap(), "1\n");
}
