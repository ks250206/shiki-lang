//! ADR 0086: operators and display for std.exact, number theory in std.math
//! and adaptive Gauss-Kronrod quadrature in std.numeric.
use shiki_interpreter::check;
use shiki_syntax::{Diagnostic, Fallible, load};
use std::io::ErrorKind;

fn run(source: &str) -> Fallible<String> {
    let program = load(source, |_, _| Err(ErrorKind::NotFound.into()))?;
    let mut output = vec![];
    check(&program)?.run(&mut output)?;
    Ok(String::from_utf8(output).unwrap())
}

fn failure(source: &str) -> Diagnostic {
    run(source).expect_err("expected a diagnostic")
}

fn verify(body: &str) {
    let source = format!(
        r#"import std.exact as e
import std.math
import std.numeric
fn test() -> Result[Bool, String] {{
{body}
  Ok(true)
}}
fn main() effects {{ Console }} {{ println(test()) }}"#
    );
    assert_eq!(run(&source).unwrap(), "Ok(true)\n");
}

#[test]
fn exact_numbers_print_as_numbers() {
    let source = r#"
import std.exact as e
fn main() effects { Console } {
  let n = e.bigint("-123456789012345678901234567890").unwrap()
  println(n)
  println(e.ratio(6, -8).unwrap())
  println(e.decimal("12.340").unwrap())
  println(e.bigfloat("0.1", 8, e.HalfEven).unwrap())
  println([e.bigint_from_int(1), e.bigint_from_int(-2)])
  println(Some(e.ratio(1, 3).unwrap()))
  println(e.bigint("x"))
}
"#;
    assert_eq!(
        run(source).unwrap(),
        "-123456789012345678901234567890\n-3/4\n12.340\n0.10009765625\n[1, -2]\nSome(1/3)\nErr(\"invalid integer\")\n"
    );
}

#[test]
fn bigint_operators_match_the_methods() {
    verify(
        r#"
  let a = e.bigint("123456789012345678901234567890")?
  let b = e.bigint_from_int(-97)
  assert a + b == a.add(b)?
  assert a - b == a.sub(b)?
  assert a * b == a.mul(b)?
  assert a / b == a.div(b)?
  assert a % b == a.rem(b)?
  assert (-a).to_string() == "-123456789012345678901234567890"
  assert -(-a) == a
  assert -e.bigint_from_int(0) == e.bigint("-0")?
  // Truncating division and remainder agree with Int.
  for x in [-7, 7] {
    for y in [-2, 2] {
      let q = e.bigint_from_int(x) / e.bigint_from_int(y)
      let r = e.bigint_from_int(x) % e.bigint_from_int(y)
      assert q.to_int() == Some(x / y) && r.to_int() == Some(x % y)
    }
  }
  assert b < a && a > b && a >= a && a <= a && !(a < a)
  assert a != b
  let mut acc = e.bigint_from_int(1)
  for i in 1..=25 { acc *= e.bigint_from_int(i) }
  assert acc.to_string() == "15511210043330985984000000"
  acc -= acc
  assert acc == e.bigint_from_int(0)
  acc += b
  acc %= e.bigint_from_int(10)
  assert acc.to_string() == "-7"
  // `x = x + y` takes the in-place string path only for strings.
  acc = acc + e.bigint_from_int(10)
  assert acc.to_string() == "3"
"#,
    );
}

#[test]
fn rational_and_decimal_operators_are_exact() {
    verify(
        r#"
  let half = e.ratio(1, 2)?
  let third = e.ratio(-2, -6)?
  assert (half + third).to_string() == "5/6"
  assert (half - third).to_string() == "1/6"
  assert (half * third).to_string() == "1/6"
  assert (half / third).to_string() == "3/2"
  assert (-half).to_string() == "-1/2"
  assert third < half && half > third && half == e.rational("2/4")?
  assert (half / third).numerator().to_string() == "3"
  assert (half / third).denominator().to_string() == "2"
  assert e.ratio(1, 0).is_err()

  let sum = e.decimal("0.10")? + e.decimal("0.20")?
  assert sum.to_string() == "0.30"
  // Ordering is numeric; `==` keeps comparing the scale as in Edition 2026.
  let point_three = e.decimal("0.3")?
  assert sum <= point_three && sum >= point_three && !(sum < point_three)
  assert sum != point_three && sum.compare(point_three)? == 0
  assert sum == e.decimal("0.30")? && e.decimal_from_int(1) == e.decimal("1")?
  assert e.decimal("1.05")? != e.decimal("1.5")? && e.decimal("1.05")? < e.decimal("1.5")?
  assert e.decimal("-1.5")? < e.decimal("-1.25")?
  assert (e.decimal("19.95")? * e.decimal("3")?).to_string() == "59.85"
  assert (e.decimal("1")? - e.decimal("0.001")?).to_string() == "0.999"
  assert (-e.decimal("0.00")?).to_string() == "0.00"
  assert (-e.decimal("2.50")?).to_string() == "-2.50"
  assert sum.scale() == 2 && e.decimal_from_int(7).scale() == 0
  assert e.decimal("12.30")?.to_rational()?.to_string() == "123/10"
  assert e.decimal("-0.5")?.to_rational()? == e.ratio(-1, 2)?
"#,
    );
}

#[test]
fn conversions_with_int_are_total_and_checked() {
    verify(
        r#"
  assert e.bigint_from_int(Int.MIN).to_int() == Some(Int.MIN)
  assert e.bigint_from_int(Int.MAX).to_int() == Some(Int.MAX)
  assert (e.bigint_from_int(Int.MAX) + e.bigint_from_int(1)).to_int() == None
  assert (e.bigint_from_int(Int.MIN) - e.bigint_from_int(1)).to_string() == "-9223372036854775809"
  assert e.bigint_from_int(-5).abs().to_string() == "5"
  assert e.bigint_from_int(-5).to_rational() == e.ratio(-5, 1)?
  assert e.bigint_from_int(-5).to_decimal() == e.decimal("-5")?
  assert e.rational_from_int(3) == e.ratio(6, 2)?
  assert e.ratio(-3, 4)?.abs().to_string() == "3/4"
  assert e.decimal("-0.25")?.abs().to_string() == "0.25"
"#,
    );
}

#[test]
fn bigint_number_theory_rejects_unbounded_work() {
    verify(
        r#"
  let two = e.bigint_from_int(2)
  assert two.pow(100)?.to_string() == "1267650600228229401496703205376"
  assert two.pow(13000)?.to_string().len() == 3914
  assert two.pow(100000000) == Err("exact number exceeds 1048576 bytes")
  assert two.pow(Int.MAX) == Err("exact number exceeds 1048576 bytes")
  assert two.pow(-1) == Err("negative exponent")
  assert e.bigint_from_int(0).pow(0)?.to_string() == "1"
  assert e.bigint_from_int(0).pow(Int.MAX)?.to_string() == "0"
  assert e.bigint_from_int(-1).pow(Int.MAX)?.to_string() == "-1"
  assert e.bigint_from_int(-1).pow(Int.MAX - 1)?.to_string() == "1"
  assert e.bigint_from_int(1).pow(Int.MAX)?.to_string() == "1"
  assert e.bigint_from_int(-48).gcd(e.bigint_from_int(18))?.to_string() == "6"
  assert e.bigint_from_int(0).gcd(e.bigint_from_int(0))?.to_string() == "0"
  assert e.bigint("1000000000000000000000")?.isqrt()?.to_string() == "31622776601"
  assert e.bigint_from_int(0).isqrt()?.to_string() == "0"
  assert e.bigint_from_int(-4).isqrt() == Err("isqrt of a negative number")
"#,
    );
}

#[test]
fn exact_operator_failures_trap() {
    let prelude = "import std.exact as e\nfn main() effects { Console } {\n";
    let zero = failure(&format!(
        "{prelude}  println(e.bigint_from_int(1) / e.bigint_from_int(0))\n}}"
    ));
    assert_eq!(
        (zero.code, zero.message.as_str()),
        ("SHK-R002", "division by zero")
    );
    let zero = failure(&format!(
        "{prelude}  println(e.bigint_from_int(1) % e.bigint_from_int(0))\n}}"
    ));
    assert_eq!(zero.code, "SHK-R002");
    let zero = failure(&format!(
        "{prelude}  println(e.ratio(1, 2).unwrap() / e.rational_from_int(0))\n}}"
    ));
    assert_eq!(zero.code, "SHK-R002");
    // Repeated squaring stops at the 1 MiB cap instead of exhausting memory.
    let cap = failure(&format!(
        "{prelude}  let mut x = e.bigint_from_int(3)\n  loop {{ x *= x }}\n}}"
    ));
    assert_eq!(
        (cap.code, cap.message.as_str()),
        ("SHK-R001", "exact number exceeds 1048576 bytes")
    );
}

/// ADR 0245: the cap is exact at 1,048,576 bytes, sign included, though
/// results are kept in binary and checked without writing them out.
#[test]
fn exact_cap_is_exact_at_one_mebibyte() {
    verify(
        r#"
  let one = e.bigint_from_int(1)
  let ten = e.bigint_from_int(10)
  let over = "exact number exceeds 1048576 bytes"
  let top = ten.pow(1048575)?
  let nines = top - one
  let most = nines * ten + e.bigint_from_int(9)
  assert most > top && most.compare(top)? == 1
  assert most.add(one) == Err(over)
  assert ten.pow(1048576) == Err(over)
  assert (-nines).sub(one) == Err(over)
  assert (-nines).add(one)?.abs() == nines - one
  assert top.to_int() == None && (-nines).to_int() == None
  let r = e.rational_from_int(1).div((ten.pow(1048570)? - one).to_rational())?
  assert r.mul(e.ratio(1, 100000)?) == Err(over)
  assert r.mul(e.ratio(-1, 10)?)?.numerator() == -one
  assert e.decimal("0.5")?.mul(nines.to_decimal()) == Err(over)
"#,
    );
    let prelude = "import std.exact as e\nfn main() effects { Console } {\n";
    // 1,048,576 digits are at the cap, so the minus sign is one byte over.
    let negated = failure(&format!(
        "{prelude}  let x = e.bigint_from_int(10).pow(1048575).unwrap()\n  println(-x)\n}}"
    ));
    assert_eq!(
        (negated.code, negated.message.as_str()),
        ("SHK-R001", "exact number exceeds 1048576 bytes")
    );
}

/// ADR 0245: a result kept in binary reads, compares, hashes and prints as
/// its canonical text.
#[test]
fn kept_values_behave_as_their_text() {
    let source = r#"import std.exact as e
fn main() effects { Console } {
  let a = e.bigint("-123456789012345678901234567890").unwrap()
  let b = a * e.bigint_from_int(97)
  let text = "-11975308534197530853419753085330"
  println(b)
  println([b.to_string() == text, text == b.format(), b == e.bigint(text).unwrap(), b == a * e.bigint_from_int(97), b != a])
  println([-b, b.abs(), -(-b), e.bigint_from_int(0) * a])
  println([b.to_string().len(), b.to_string().substring(0, 4).unwrap().len()])
  let m: Map[String, Int] = Map.new().insert(b.to_string(), 1).insert(text + "0", 2)
  println([m.get(text), m.get((b * e.bigint_from_int(10)).to_string()), Some(m.len())])
  println([(a / e.bigint("1000000000000000000000").unwrap()).to_int(), b.to_int()])
  let half = e.ratio(1, 2).unwrap() + e.ratio(1, 3).unwrap()
  println([half, -half, half.abs()])
  println([half == e.ratio(5, 6).unwrap(), half == -(-half)])
  println([half.numerator().to_int(), half.denominator().to_int()])
  println(b.to_rational() / a.to_rational())
  println([b.to_decimal() + e.decimal("0.25").unwrap(), b.to_decimal()])
}
"#;
    assert_eq!(
        run(source).unwrap(),
        "-11975308534197530853419753085330
[true, true, true, true, true]
[11975308534197530853419753085330, 11975308534197530853419753085330, -11975308534197530853419753085330, 0]
[33, 4]
[Some(1), Some(2), Some(2)]
[Some(-123456789), None]
[5/6, -5/6, 5/6]
[true, true]
[Some(5), Some(6)]
97
[-11975308534197530853419753085329.75, -11975308534197530853419753085330]
"
    );
}

#[test]
fn exact_operators_are_checked_statically() {
    let prelude = "import std.exact as e\nfn main() effects { Console } {\n";
    for (body, message) in [
        (
            "println(e.decimal_from_int(1) / e.decimal_from_int(3))",
            "operator '/' needs an explicit scale and rounding for std.exact.Decimal; use div(other, scale, rounding)",
        ),
        (
            "let mut d = e.decimal_from_int(1)\n  d %= d",
            "operator '%' needs an explicit scale and rounding for std.exact.Decimal; use div(other, scale, rounding)",
        ),
        (
            "println(e.rational_from_int(1) % e.rational_from_int(3))",
            "operator '%' is not defined for std.exact.Rational",
        ),
        (
            "let x = e.bigfloat(\"1\", 8, e.HalfEven).unwrap()\n  println(x + x)",
            "operator '+' is not defined for std.exact.BigFloat",
        ),
        (
            "let x = e.bigfloat(\"1\", 8, e.HalfEven).unwrap()\n  println(-x)",
            "operator '-' is not defined for std.exact.BigFloat",
        ),
    ] {
        let error = failure(&format!("{prelude}  {body}\n}}"));
        assert_eq!((error.code, error.message.as_str()), ("SHK-T001", message));
    }
    // No implicit conversion between exact types or from Int.
    let mixed = failure(&format!(
        "{prelude}  println(e.bigint_from_int(1) + e.rational_from_int(1))\n}}"
    ));
    assert_eq!(mixed.code, "SHK-T001");
    let mixed = failure(&format!("{prelude}  println(e.bigint_from_int(1) + 1)\n}}"));
    assert_eq!(mixed.code, "SHK-T001");
}

#[test]
fn a_user_record_named_bigint_keeps_record_rules() {
    let source = r#"
struct BigInt { canonical: String }
fn main() effects { Console } {
  println(BigInt { canonical: "7" })
}
"#;
    assert_eq!(run(source).unwrap(), "BigInt { canonical: \"7\" }\n");
    let error = failure(
        r#"
struct BigInt { canonical: String }
fn main() effects { Console } {
  let x = BigInt { canonical: "7" }
  println(x + x)
}
"#,
    );
    assert_eq!(error.code, "SHK-T001");
}

#[test]
fn modular_arithmetic_is_overflow_free() {
    verify(
        r#"
  assert math.mod_pow(2, 10, 1000) == Ok(24)
  assert math.mod_pow(-3, 3, 7) == Ok(1)
  assert math.mod_pow(5, 0, 1) == Ok(0)
  assert math.mod_pow(0, 0, 7) == Ok(1)
  assert math.mod_pow(5, 3, 0) == Err("modulus must be positive")
  assert math.mod_pow(5, 3, -7) == Err("modulus must be positive")
  assert math.mod_pow(3, -1, 7) == Ok(5)
  assert math.mod_pow(3, Int.MIN, 7) == Ok(4)
  assert math.mod_pow(2, -1, 4).is_err()
  assert math.mod_pow(Int.MAX, Int.MAX, Int.MAX - 1) == Ok(1)
  // Python: pow(123456789, 987654321, 9223372036854775783)
  assert math.mod_pow(123456789, 987654321, 9223372036854775783) == Ok(7304489514424542795)
  assert math.mod_pow(Int.MIN, 3, Int.MAX) == Ok(Int.MAX - 1)
  assert math.mod_inverse(3, 11) == Ok(4)
  assert math.mod_inverse(-3, 11) == Ok(7)
  assert math.mod_inverse(5, 1) == Ok(0)
  assert math.mod_inverse(6, 9) == Err("no modular inverse: value and modulus are not coprime")
  assert math.mod_inverse(Int.MIN, Int.MAX) == Ok(Int.MAX - 1)
  assert math.mod_inverse(1, 0).is_err()
"#,
    );
}

#[test]
fn factorization_and_primality_cover_every_int() {
    verify(
        r#"
  assert math.factorize(1) == Ok([])
  assert math.factorize(0) == Err("factorize requires a positive integer")
  assert math.factorize(-12).is_err() && math.factorize(Int.MIN).is_err()
  assert math.factorize(360) == Ok([2, 2, 2, 3, 3, 5])
  assert math.factorize(Int.MAX) == Ok([7, 7, 73, 127, 337, 92737, 649657])
  assert math.factorize(9223372036854775783) == Ok([9223372036854775783])
  assert math.factorize(4611686014132420609) == Ok([2147483647, 2147483647])
  assert math.factorize(1000000016000000063) == Ok([1000000007, 1000000009])
  assert math.factorize(600851475143) == Ok([71, 839, 1471, 6857])
  assert math.factorize(1048576) == Ok([2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2])
  for n in 1..=200 {
    let mut product = 1
    for p in math.factorize(n)? {
      assert math.is_prime(p)
      product *= p
    }
    assert product == n
  }
  assert math.is_prime(9223372036854775783)
  assert !math.is_prime(9223372036854775807)
  // Strong pseudoprimes to bases 2, 3, 5 and 7.
  assert !math.is_prime(3215031751) && !math.is_prime(3825123056546413051)
  assert !math.is_prime(1681) && math.is_prime(1601) && !math.is_prime(Int.MIN)
  assert math.primes_up_to(30) == Ok([2, 3, 5, 7, 11, 13, 17, 19, 23, 29])
  assert math.primes_up_to(2) == Ok([2]) && math.primes_up_to(1) == Ok([])
  assert math.primes_up_to(Int.MIN) == Ok([])
  assert math.primes_up_to(10000001) == Err("primes_up_to supports n <= 10000000")
  let primes = math.primes_up_to(100000)?
  assert primes.len() == 9592 && primes[9591] == 99991
  for p in primes { if p < 2000 { assert math.is_prime(p) } }
"#,
    );
}

#[test]
fn adaptive_quadrature_meets_its_tolerance() {
    verify(
        r#"
  let inf = numeric.inf()
  let close = fn(x: F64, y: F64, tol: F64) { (x - y).abs() <= tol }
  assert close(numeric.quad(fn(x: F64) { x.sin() }, 0.0, F64.PI, 1e-12)?, 2.0, 1e-12)
  assert numeric.quad(fn(x: F64) { x * x }, 1.0, 0.0, 1e-12)? == -1.0 / 3.0
  assert numeric.quad(fn(x: F64) { x * x }, 2.0, 2.0, 1e-12)? == 0.0
  // Integrable endpoint singularities: no node lies on an endpoint.
  assert close(numeric.quad(fn(x: F64) { 1.0 / x.sqrt() }, 0.0, 1.0, 1e-10)?, 2.0, 4e-10)
  assert close(numeric.quad(fn(x: F64) { x.ln() }, 0.0, 1.0, 1e-12)?, -1.0, 1e-12)
  // A kink inside the interval.
  assert close(numeric.quad(fn(x: F64) { (x - 0.3).abs() }, 0.0, 1.0, 1e-12)?, 0.29, 1e-12)
  // Si(100).
  assert close(numeric.quad(fn(x: F64) { x.sin() / x }, 1e-300, 100.0, 1e-10)?, 1.5622254668890563, 1e-10)
  let (value, error) = numeric.quad_error(fn(x: F64) { (10.0 * x).cos() * x.exp() }, 0.0, 3.0, 1e-12)?
  let exact = (3.0.exp() * (30.0.cos() + 10.0 * 30.0.sin()) - 1.0) / 101.0
  assert close(value, exact, 1e-11) && error <= 2e-12
  // Infinite and semi-infinite intervals.
  assert close(numeric.quad(fn(x: F64) { (-x).exp() }, 0.0, inf, 1e-12)?, 1.0, 1e-12)
  assert close(numeric.quad(fn(x: F64) { x.exp() }, -inf, 0.0, 1e-12)?, 1.0, 1e-12)
  assert close(numeric.quad(fn(x: F64) { (-x * x).exp() }, -inf, inf, 1e-12)?, F64.PI.sqrt(), 1e-12)
  assert close(numeric.quad(fn(x: F64) { 1.0 / (1.0 + x * x) }, -inf, inf, 1e-12)?, F64.PI, 1e-11)
  assert close(numeric.quad(fn(x: F64) { 1.0 / (1.0 + x * x) }, inf, 0.0, 1e-12)?, -F64.PI / 2.0, 1e-11)
  assert numeric.quad(fn(x: F64) { x }, inf, inf, 1e-12)? == 0.0
"#,
    );
}

#[test]
fn adaptive_quadrature_fails_closed() {
    verify(
        r#"
  let inf = numeric.inf()
  let nan = 0.0 / 0.0
  assert numeric.quad(fn(x: F64) { 1.0 / x }, -1.0, 1.0, 1e-10) == Err("quad integrand is not finite at x = 0")
  assert numeric.quad(fn(x: F64) { nan }, 0.0, 1.0, 1e-10) == Err("quad integrand is not finite at x = 0.5")
  assert numeric.quad(fn(x: F64) { 1.0 }, 0.0, inf, 1e-10).is_err()
  assert numeric.quad(fn(x: F64) { x }, nan, 1.0, 1e-10) == Err("quad endpoints must not be NaN")
  assert numeric.quad(fn(x: F64) { x }, 0.0, 1.0, 0.0) == Err("quad tolerance must be finite and positive")
  assert numeric.quad(fn(x: F64) { x }, 0.0, 1.0, nan).is_err()
  assert numeric.quad(fn(x: F64) { x }, 0.0, 1.0, inf).is_err()
  // An oscillation the budget cannot resolve is an error, not a guess.
  let result = numeric.quad(fn(x: F64) { (1.0 / x).sin() }, 0.0, 1.0, 1e-15)
  assert result.is_err() && result.err().unwrap().starts_with("quad did not converge in 2000 subintervals")
"#,
    );
}

#[test]
fn compiled_exact_operators_use_the_exact_runtime() {
    let source = r#"
import std.exact as e
fn main() effects { Console } {
  let x = e.bigint_from_int(2)
  println(x * x + x)
}
"#;
    let program = load(source, |_, _| Err(ErrorKind::NotFound.into())).unwrap();
    let checked = check(&program).unwrap();
    assert_eq!(checked.runtime_features(), ["exact"]);
    assert!(
        checked
            .lower()
            .unwrap()
            .contains("standard::exact::binary(")
    );
    // Programs without std.exact keep the direct scalar operator.
    let program = load(
        "fn main() effects { Console } { println(1 + 2) }",
        |_, _| Err(ErrorKind::NotFound.into()),
    )
    .unwrap();
    assert!(
        !check(&program)
            .unwrap()
            .lower()
            .unwrap()
            .contains("standard::exact::binary(")
    );
}

#[test]
fn async_functions_use_exact_operators() {
    let source = r#"
import std.exact as e
async fn total(n: Int) -> e.BigInt effects { Async } {
  let mut acc = e.bigint_from_int(0)
  for i in 0..<n { acc = acc + e.bigint_from_int(i) * e.bigint_from_int(i) }
  acc
}
async fn main() effects { Async, Console } {
  let x = await total(10)
  println(x - e.bigint_from_int(1))
  println(x < e.bigint_from_int(300))
}
"#;
    assert_eq!(run(source).unwrap(), "284\ntrue\n");
}

#[test]
fn review_fixes_negate_cap_and_quad_sum_overflow() {
    // Negating a text with as many digits as the cap needs one byte more
    // and must trap SHK-R001, also when no binary value is kept for it.
    let err = run(r#"
import std.exact as e
fn main() {
  let big = e.bigint_from_int(10).pow(1048575).unwrap().to_rational().numerator()
  let _ = -big
}
"#)
    .unwrap_err();
    assert_eq!(err.code, "SHK-R001");

    // Negating a text one digit shorter stays within the cap and succeeds.
    assert_eq!(
        run(r#"
import std.exact as e
fn main() effects { Console } {
  let big = (e.bigint_from_int(10).pow(1048574).unwrap() * e.bigint_from_int(9)).to_rational().numerator()
  let neg = -big
  println(neg.format().len())
}
"#)
        .unwrap(),
        "1048576\n"
    );

    // quad_error must reject non-finite total sums instead of returning Ok((inf, err)).
    assert_eq!(
        run(r#"
import std.numeric as num
fn main() effects { Console } {
  let r = num.quad_error(fn(x: F64) { if x < 0.5 { 1.0e308 } else { 1.0e308 } }, 0.0, 2.0, 1e-6)
  println(r.is_err())
}
"#)
        .unwrap(),
        "true\n"
    );
}

#[test]
fn compound_field_assignment_dispatches_exact_operators() {
    let source = r#"
import std.exact as e
struct Holder { value: e.BigInt, ratio: e.Rational, dec: e.Decimal }
fn main() effects { Console } {
  let mut h = Holder {
    value: e.bigint_from_int(10),
    ratio: e.rational("1/2").unwrap(),
    dec: e.decimal("1.25").unwrap(),
  }
  h.value += e.bigint_from_int(5)
  h.ratio *= e.rational("2/3").unwrap()
  h.dec -= e.decimal("0.50").unwrap()
  println(h.value)
  println(h.ratio)
  println(h.dec)
}
"#;
    assert_eq!(run(source).unwrap(), "15\n1/3\n0.75\n");
    let program = load(source, |_, _| Err(ErrorKind::NotFound.into())).unwrap();
    let lowered = check(&program).unwrap().lower().unwrap();
    assert!(lowered.contains("standard::exact::binary(old,"));
    assert!(!lowered.contains("old.binary("));
}

#[test]
fn subquadratic_gcd_matches_identities_across_all_tiers() {
    // Exercises <=128-bit u128 Euclid, 129..=4096-bit Lehmer, and >4096-bit
    // Half-GCD (ADR 0248, #435) using exact mathematical identities:
    //   gcd(F(m), F(n)) == F(gcd(m, n))  (Fibonacci worst-case quotients)
    //   gcd(g * a, g * b) == g * gcd(a, b)
    //   Rational reduction, parse, add, sub, mul, div with multi-thousand-bit operands.
    let source = r#"
import std.exact as e

fn fib(n: Int) -> e.BigInt {
  let mut a = e.bigint_from_int(0)
  let mut b = e.bigint_from_int(1)
  let mut k = n
  // Fast doubling: O(log n) multiplications.
  let mut mask = 1
  while mask * 2 <= k {
    mask = mask * 2
  }
  while mask > 0 {
    let two = e.bigint_from_int(2)
    let c = a * (two * b - a)
    let d = a * a + b * b
    if (k / mask) % 2 == 1 {
      a = d
      b = c + d
    } else {
      a = c
      b = d
    }
    mask = mask / 2
  }
  a
}

fn main() effects { Console } {
  // Zero, negative, and small (<=128-bit) edge cases.
  let zero = e.bigint_from_int(0)
  let neg = e.bigint("-123456789012345678901234567890").unwrap()
  assert zero.gcd(zero).unwrap() == zero
  assert neg.gcd(zero).unwrap() == neg.abs()
  assert zero.gcd(neg).unwrap() == neg.abs()
  assert neg.gcd(neg).unwrap() == neg.abs()

  // Lehmer tier (~1000..3000 bits): F(2000) & F(1500) -> F(500).
  let f500 = fib(500)
  let f1500 = fib(1500)
  let f2000 = fib(2000)
  assert f2000.gcd(f1500).unwrap() == f500
  assert (-f2000).gcd(f1500).unwrap() == f500

  // Half-GCD tier (>4096 bits): F(12000) (~8330 bits) & F(9000) (~6248 bits) -> F(3000).
  let f3000 = fib(3000)
  let f9000 = fib(9000)
  let f12000 = fib(12000)
  assert f12000.gcd(f9000).unwrap() == f3000
  // Consecutive huge Fibonacci numbers are coprime (all quotients == 1).
  let f12001 = fib(12001)
  assert f12001.gcd(f12000).unwrap() == e.bigint_from_int(1)

  // Deep Half-GCD (~30,000 bits) with huge shared factor and unbalanced quotient.
  let two = e.bigint_from_int(2)
  let three = e.bigint_from_int(3)
  let five = e.bigint_from_int(5)
  let shared = three.pow(6000).unwrap() + e.bigint_from_int(1)
  let p = two.pow(20000).unwrap() + e.bigint_from_int(1)
  let q = five.pow(8500).unwrap() + e.bigint_from_int(2)
  let base_g = p.gcd(q).unwrap()
  assert (shared * p).gcd(shared * q).unwrap() == shared * base_g
  // Unbalanced sizes: 30k-bit vs 200-bit.
  let small = three.pow(120).unwrap() + e.bigint_from_int(7)
  assert (small * p).gcd(small).unwrap() == small

  // Rational reduction via parse, div, and add in Half-GCD range.
  let r1 = e.rational((shared * p).to_string() + "/" + (shared * q).to_string()).unwrap()
  let r2 = (shared * p).to_rational().div((shared * q).to_rational()).unwrap()
  assert r1 == r2
  assert r1.numerator() == p.div(base_g).unwrap()
  assert r1.denominator() == q.div(base_g).unwrap()
  let sum = r1 + r2
  assert sum == r1 * e.rational_from_int(2)
  println("ok")
}
"#;
    assert_eq!(run(source).unwrap(), "ok\n");
}

#[test]
fn interval_elementary_and_set_ops() {
    verify(
        r#"
  // Unary & set operations
  let a = e.interval(-2.0, 3.0)?
  let b = e.interval(1.0, 5.0)?
  let c = e.interval(3.0, 4.0)?
  let d = e.interval(4.0, 6.0)?
  assert a.neg() == e.interval(-3.0, 2.0)?
  assert e.interval(0.0, 0.0)?.neg().lower().to_bits() == 0
  assert a.abs() == e.interval(0.0, 3.0)?
  assert e.interval(-5.0, -2.0)?.abs() == e.interval(2.0, 5.0)?
  assert b.abs() == b
  assert a.sqr()? == e.interval(0.0, 9.0)?
  assert a.hull(b) == e.interval(-2.0, 5.0)?
  assert a.intersect(b) == Some(e.interval(1.0, 3.0)?)
  assert a.intersect(c) == Some(e.interval(3.0, 3.0)?)
  assert a.intersect(d) == None
  assert a.overlaps(b) && a.overlaps(c) && !a.overlaps(d)
  assert e.interval(1.0, 2.0)?.subset_of(a) && !b.subset_of(a)

  // sqrt
  assert e.interval(0.0, 0.0)?.sqrt()? == e.interval(0.0, 0.0)?
  assert e.interval(4.0, 9.0)?.sqrt()? == e.interval(2.0, 3.0)?
  let r2 = e.interval(2.0, 2.0)?.sqrt()?
  assert r2.lower() < r2.upper() && r2.lower() * r2.lower() < 2.0 && r2.upper() * r2.upper() > 2.0
  assert e.interval(-1.0, 2.0)?.sqrt() == Err("sqrt of negative interval")

  // exp & ln
  assert e.interval(0.0, 0.0)?.exp()? == e.interval(1.0, 1.0)?
  assert e.interval(1.0, 1.0)?.ln()? == e.interval(0.0, 0.0)?
  let ex = e.interval(-1.5, 2.5)?.exp()?
  let roundtrip = ex.ln()?
  assert e.interval(-1.5, 2.5)?.subset_of(roundtrip)
  assert e.interval(710.0, 710.0)?.exp() == Err("interval has no finite enclosure")
  assert e.interval(0.0, 1.0)?.ln() == Err("ln of non-positive interval")
  assert e.interval(-2.0, 1.0)?.ln() == Err("ln of non-positive interval")

  // sin & cos (extrema, saturation, huge argument Payne-Hanek)
  assert e.interval(0.0, 0.0)?.sin()? == e.interval(0.0, 0.0)?
  assert e.interval(0.0, 0.0)?.cos()? == e.interval(1.0, 1.0)?
  let s_peak = e.interval(0.0, 2.0)?.sin()?
  assert s_peak.lower() == 0.0 && s_peak.upper() == 1.0
  let c_trough = e.interval(3.0, 3.2)?.cos()?
  assert c_trough.lower() == -1.0 && c_trough.upper() <= 1.0
  assert e.interval(0.0, 7.0)?.sin()? == e.interval(-1.0, 1.0)?
  assert e.interval(0.0, 7.0)?.cos()? == e.interval(-1.0, 1.0)?
  let huge = e.interval(1.0e100, 1.0e100)?
  let hs = huge.sin()?
  let hc = huge.cos()?
  assert hs.sqr()?.add(hc.sqr()?)?.contains(1.0)

  // atan
  assert e.interval(0.0, 0.0)?.atan()? == e.interval(0.0, 0.0)?
  let a1 = e.interval(1.0, 1.0)?.atan()?
  assert a1.lower() < a1.upper() && a1.contains(0.7853981633974483)

  // sinh & cosh
  assert e.interval(0.0, 0.0)?.sinh()? == e.interval(0.0, 0.0)?
  assert e.interval(0.0, 0.0)?.cosh()? == e.interval(1.0, 1.0)?
  let ch = e.interval(-2.0, 1.0)?.cosh()?
  assert ch.lower() == 1.0 && ch.upper() > 3.76
  assert e.interval(710.0, 710.0)?.sinh().is_ok()
  assert e.interval(711.0, 711.0)?.sinh() == Err("interval has no finite enclosure")
  assert e.interval(-711.0, 0.0)?.cosh() == Err("interval has no finite enclosure")

  // powi
  assert a.powi(0)? == e.interval(1.0, 1.0)?
  assert a.powi(1)? == a
  assert a.powi(2)? == e.interval(0.0, 9.0)?
  assert a.powi(3)? == e.interval(-8.0, 27.0)?
  assert a.powi(4)? == e.interval(0.0, 81.0)?
  assert a.powi(-1) == Err("negative power of interval containing zero")
  assert e.interval(2.0, 4.0)?.powi(-2)? == e.interval(0.0625, 0.25)?
  assert e.interval(-4.0, -2.0)?.powi(-3)? == e.interval(-0.125, -0.015625)?
  assert e.interval(1.0, 1.0)?.powi(Int.MIN)? == e.interval(1.0, 1.0)?
  assert e.interval(-1.0, -1.0)?.powi(Int.MIN)? == e.interval(1.0, 1.0)?
"#,
    );
}
