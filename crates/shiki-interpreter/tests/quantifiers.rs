//! Quantifiers and implication (ADR 0073): where they may appear and what
//! they do at run time. The verifier tests live in shiki-cli/tests/proof.rs.
use shiki_interpreter::check;
use shiki_syntax::load;
use std::io::ErrorKind;

fn checked(src: &str) -> Result<String, String> {
    let program = load(src, |_, _| Err(ErrorKind::NotFound.into())).map_err(|e| e.message)?;
    let mut out = Vec::new();
    check(&program)
        .map_err(|e| format!("{} {}", e.code, e.message))?
        .run(&mut out)
        .map_err(|e| e.message)?;
    Ok(String::from_utf8(out).unwrap())
}

#[test]
fn quantifiers_are_ghost_and_limited_to_specifications() {
    let src = r#"
fn total(a: Array[Int]) -> Int
  requires forall i: Int :: 0 <= i && i < a.len() ==> a[i] >= 0
  ensures exists b: Bool :: b == (result >= 0)
{
  let mut s = 0
  for (i, x) in a.iter().enumerate()
    invariant forall j: Int :: forall k: Int :: j < k ==> j < k
  {
    s += x
  }
  s
}

fn main() effects { Console } {
  // A violated quantifier is not evaluated at run time.
  println(total([-1, 2]))
  assert forall k: Int :: k == k + 1
  let exists = 2
  let forall = [exists]
  println(forall)
}
"#;
    assert_eq!(checked(src).unwrap(), "1\n[2]\n");
    for (src, code) in [
        ("fn f() -> Bool { forall i: Int :: i == i }", "SHK-T005"),
        (
            "struct P { x: Int, invariant forall i: Int :: i < x }\nfn main() {}",
            "SHK-T005",
        ),
        (
            "fn f(n: Int) -> Int\n  requires forall s: String :: s == s\n{ n }",
            "SHK-T001",
        ),
        (
            "fn f(n: Int) -> Int\n  requires forall i: Int :: i + 1\n{ n }",
            "SHK-T001",
        ),
        // Ghost bodies cannot change state, even inside assert.
        (
            "fn f() -> Int {\n  let mut x = 0\n  assert forall i: Int :: { x = 1; true }\n  x\n}",
            "SHK-T005",
        ),
    ] {
        let error = checked(src).unwrap_err();
        assert!(error.starts_with(code), "{src}: {error}");
    }
}

#[test]
fn implication_is_lazy_and_right_associative() {
    let out = checked(
        r#"
fn half(n: Int) -> Int
  requires n != 0 ==> 10 / n > 0
{ n / 2 }
fn main() effects { Console } {
  println(true ==> false)
  println(false ==> 1 / 0 == 0)
  println(false ==> true ==> false)
  println(half(0))
}
"#,
    )
    .unwrap();
    assert_eq!(out, "false\ntrue\ntrue\n0\n");
}
