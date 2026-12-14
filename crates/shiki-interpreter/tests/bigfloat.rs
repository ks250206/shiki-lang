use num_bigint::BigInt;
use shiki_interpreter::check;
use shiki_syntax::{Fallible, load};
use std::io::ErrorKind;

fn run(source: &str) -> Fallible<String> {
    let program = load(source, |_, _| Err(ErrorKind::NotFound.into()))?;
    let mut output = vec![];
    check(&program)?.run(&mut output)?;
    Ok(String::from_utf8(output).unwrap())
}

fn verify(body: &str) {
    let source = format!(
        r#"import std.exact as e
fn test() -> Result[Bool, String] {{
{body}
  Ok(true)
}}
fn main() effects {{ Console }} {{ println(test()) }}"#
    );
    assert_eq!(run(&source).unwrap(), "Ok(true)\n");
}

#[test]
fn precision_controls_cancellation() {
    let source = include_str!("../../../examples/bigfloat.shiki");
    assert_eq!(shiki_syntax::format_source(source).unwrap(), source);
    assert_eq!(run(source).unwrap(), "Ok(\"0\")\nOk(\"1\")\n");
    let program = load(source, |_, _| Err(ErrorKind::NotFound.into())).unwrap();
    let checked = check(&program).unwrap();
    assert_eq!(checked.runtime_features(), ["exact"]);
    assert!(checked.lower().unwrap().contains("standard::exact::call"));
}

#[test]
fn matches_mpfr_high_precision_vectors() {
    // GNU MPFR 4.2.2. mpfr_set_str(..., 10, MPFR_RNDN) at 256 bits,
    // then mpfr_{add,sub,mul,div} into 128 bits with MPFR_RNDN.
    // Convert the entire significand from mpfr_get_str(base=2, n=0)
    // to decimal exactly, so a one-bit error in the last place fails.
    verify(
        r#"
  let a = e.bigfloat("31415926535897932384626433832795.028841971693993751058209749445923", 256, e.HalfEven)?
  let b = e.bigfloat("-27182818284590452353602874713526.624977572470936999595749669676277", 256, e.HalfEven)?
  assert a.add(b, 128, e.HalfEven)?.format() == "4233108251307480031023559119268.40386439859867095947265625"
  assert a.sub(b, 128, e.HalfEven)?.format() == "58598744820488384738229308546321.653819561004638671875"
  assert a.mul(b, 128, e.HalfEven)?.format() == "-853973422267356706546355086954657449504177226627527145410265088"
  assert a.div(b, 128, e.HalfEven)?.format() == "-1.1557273497909217179100931833126962991225492009822330567669148371353630276199059688665114753458595941992825828492641448974609375"
  let x = e.rational("1/7")?.to_bigfloat(256, e.HalfEven)?
  assert x.format() == "0.142857142857142857142857142857142857142857142857142857142857142857142857142856834422551603769834807630290614271443888714272698704236249153447493978864172770462215303303447418277622837596644780369157250175037613144760940964150819354472332634031772613525390625"
  assert e.bigfloat(x.format(), 256, e.HalfEven)? == x
  let up = e.rational("1/7")?.to_bigfloat(128, e.Ceil)?
  assert up.format() == "0.1428571428571428571428571428571428571433819171209028069232003288112599311061690471235589676435306927260171505622565746307373046875"
  assert up.compare(x)? == 1
"#,
    );
}

#[test]
fn signed_ties_carries_and_directed_rounding() {
    verify(
        r#"
  assert e.bigfloat("1.125", 3, e.HalfEven)?.format() == "1"
  assert e.bigfloat("1.375", 3, e.HalfEven)?.format() == "1.5"
  assert e.bigfloat("1.875", 3, e.HalfEven)?.format() == "2"
  assert e.bigfloat("-1.375", 3, e.HalfEven)?.format() == "-1.5"
  assert e.bigfloat("1.12500000000000000000000001", 3, e.HalfEven)?.format() == "1.25"
  let x = e.bigfloat("-1.125", 4, e.Ceil)?
  assert x.round(3, e.Floor)?.format() == "-1.25"
  assert x.round(3, e.Ceil)?.format() == "-1"
  assert x.round(3, e.TowardZero)?.format() == "-1"
  assert x.round(3, e.HalfEven)?.format() == "-1"
  assert x.to_decimal(2, e.Floor)?.format() == "-1.13"
  assert x.to_decimal(2, e.HalfEven)?.format() == "-1.12"
  assert x.precision() == 4
  let y = x.round(64, e.HalfEven)?
  assert x != y && x.compare(y)? == 0
  assert x.sub(y, 2, e.Floor)?.format() == "0"
  assert e.bigfloat("-0.00", 2, e.Floor)?.format() == "0"
  assert e.bigfloat("+1.25E+1", 5, e.Floor)?.format() == "12.5"
  let one = e.bigfloat("1", 2, e.Floor)?
  let three = e.bigfloat("3", 2, e.Floor)?
  assert one.div(three, 3, e.Floor)?.format() == "0.3125"
  assert one.div(three, 3, e.Ceil)?.format() == "0.375"
  assert one.div(three, 3, e.HalfEven)?.format() == "0.3125"
"#,
    );
}

#[test]
fn range_checks_after_rounding_and_maximum_precision() {
    let unit = BigInt::from(1) << 4095usize;
    let bound = BigInt::from(1) << 8192usize;
    verify(&format!(
        r#"
  let one = e.bigfloat("1", 4096, e.HalfEven)?
  let next = e.rational("{numerator}/{unit}")?.to_bigfloat(4096, e.HalfEven)?
  assert one.compare(next)? == -1
  assert next.round(4095, e.HalfEven)?.compare(one)? == 0
  assert e.bigfloat(next.format(), 4096, e.HalfEven)? == next
  let minimum = e.rational("1/{bound}")?.to_bigfloat(4096, e.HalfEven)?
  assert minimum.format().len() == 8194
  assert minimum.round(4096, e.HalfEven)? == minimum
  let tiny = minimum.mul(next, 4096, e.HalfEven)?
  assert tiny.format().len() == 12289
  assert e.bigfloat(tiny.format(), 4096, e.HalfEven)? == tiny
  let two = e.bigfloat("2", 2, e.HalfEven)?
  assert minimum.div(two, 2, e.HalfEven).is_err()
  let below_min = e.rational("1/{just_over}")?
  assert below_min.to_bigfloat(2, e.Floor).is_err()
  assert below_min.to_bigfloat(2, e.Ceil)?.compare(minimum)? == 0
  assert e.bigfloat("{bound}", 2, e.Floor).is_err()
  assert e.bigfloat("{below}", 2, e.HalfEven).is_err()
  let maximum = e.bigfloat("{below}", 2, e.Floor)?
  assert maximum.mul(two, 2, e.TowardZero).is_err()
"#,
        numerator = &unit + 1,
        below = &bound - 1,
        just_over = &bound + 1
    ));
}

#[test]
fn invalid_input_and_direct_primitive_calls() {
    verify(
        r#"
  for s in ["", "1e", "e23", ".2", "1.", "1..1", "0x1", "1/2", "_1", " 1", "--1", "1e2e3", "1e-2147483648", "1e9999999999999999", "NaN", "-inf", "1e3000", "1e-3000"] {
    assert e.bigfloat(s, 128, e.HalfEven).is_err()
  }
  let zero = e.bigfloat("0", 2, e.Floor)?
  assert zero.div(zero, 64, e.HalfEven).is_err()
  for bits in [-1, 0, 1, 4097, 9223372036854775807] {
    assert zero.round(bits, e.Ceil).is_err()
    assert zero.add(zero, bits, e.Floor).is_err()
  }
  assert BigFloat.parse("0", 64, "bad").is_err()
  assert BigFloat.add("0", "1", 2, "bad").is_err()
  assert BigFloat.compare("1", "nan").is_err()
  assert BigFloat.to_decimal("1", 1025, "floor").is_err()
"#,
    );
    let max = "0".repeat(16384);
    verify(&format!(
        r#"
  assert e.bigfloat("{max}", 2, e.HalfEven).is_ok()
  assert e.bigfloat("{max}0", 2, e.HalfEven).is_err()
"#
    ));
}

#[test]
fn type_checker_protects_representation_and_rounding() {
    for (source, code) in [
        ("fn f(x: e.BigFloat) -> String { x.canonical }", "SHK-N004"),
        ("fn f(x: e.BigFloat) -> Int { x.bits }", "SHK-N004"),
        (
            "fn f(x: e.BigFloat, y: e.Decimal) -> Result[e.BigFloat, String] { x.add(y, 64, e.Floor) }",
            "SHK-T001",
        ),
        (
            r#"fn f() -> Result[e.BigFloat, String] { e.bigfloat("1.25", 64, "floor") }"#,
            "SHK-T001",
        ),
    ] {
        assert_eq!(
            run(&format!("import std.exact as e\n{source}"))
                .unwrap_err()
                .code,
            code
        );
    }
}
