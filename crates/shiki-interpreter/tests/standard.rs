use serde_json::json;
use shiki_interpreter::{Policy, check};
use shiki_syntax::{Fallible, load};
use std::io::ErrorKind;

fn run(source: &str, policy: serde_json::Value) -> Fallible<String> {
    let program = load(source, |_, _| Err(ErrorKind::NotFound.into()))?;
    let mut output = vec![];
    let policy: Policy = serde_json::from_value(policy).unwrap();
    check(&program)?.run_with(&mut output, &policy)?;
    Ok(String::from_utf8(output).unwrap())
}

#[test]
fn exact_example() {
    let s = run(include_str!("../../../examples/exact.shiki"), json!({})).unwrap();
    assert_eq!(
        s,
        "Ok(\"340282366920938463463374607431768211456 0.333333 6.65\")\n"
    );
}

#[test]
fn standard_example() {
    let program = include_str!("../../../examples/standard.shiki");
    let s = run(program, json!({})).unwrap();
    let missing = program.replace("試料42 / 試料57", "記録なし");
    assert_eq!(
        run(&missing, json!({})).unwrap(),
        "Err(\"試料名がありません\")\n"
    );
    assert_eq!(
        s,
        "Ok(\"01890f3e-a1f8-752f-8195-42b1706c3478 6b433a68964b470c4897f6f6c22139bf0c1ed3a8a7e9758b984972d616cb6b4a\")\n"
    );
}

#[test]
fn environment_example_denied_by_default() {
    let s = run(
        include_str!("../../../examples/environment.shiki"),
        json!({}),
    )
    .unwrap();
    assert_eq!(
        s,
        "Err(\"permission denied: Env.get\")\nErr(\"permission denied: Uuid.v4\")\n"
    );
}

fn verify(source: &str) {
    assert_eq!(run(source, json!({})).unwrap(), "");
}

#[test]
fn unicode_regex_distinguishes_absence_from_a_bad_expression() {
    verify(
        r#"
import std.regex as re
fn main() {
  assert re.is_match("^\\p{Greek}+$", "αβ") == Ok(true)
  assert re.find("a+", "日本語") == Ok(None)
  assert re.find("a+", "xxaa") == Ok(Some("aa"))
  assert re.find_all("", "🚀a") == Ok(["", "", ""])
  assert re.replace_all("[0-9]+", "x1 y22", "$1") == Ok("x$1 y$1")
  assert re.is_match("(", "x").is_err()
  assert re.is_match("(a)\\1", "aa").is_err()
  assert re.is_match("x{10000000}", "x").is_err()
}
"#,
    );
    // Patterns stay bounded at 1 KiB; subjects, outputs and match counts
    // have practical limits (16 MiB and 2^20 matches, ADR 0134).
    let repeated = "x".repeat(1025);
    verify(&format!(
        r#"
fn main() {{
  assert Regex.is_match("{repeated}", "").is_err()
  assert Regex.find_all(".", "{repeated}").map(fn(xs: Array[String]) {{ xs.len() }}) == Ok(1025)
  assert Regex.replace_all(".", "{}", "{repeated}").map(fn(s: String) {{ s.len() }}) == Ok(65600)
  assert Regex.find_all("1", "a1 ".repeat(2000)).map(fn(xs: Array[String]) {{ xs.len() }}) == Ok(2000)
  assert Regex.find_all(".", "x".repeat(1048576) + "x").is_err()
}}"#,
        "x".repeat(64)
    ));
}

#[test]
fn strict_byte_conversions_and_sha2_known_answers() {
    verify(
        r#"
import std.bytes
import std.hash
fn main() {
  assert bytes.utf8("式") == Ok([229, 188, 143])
  assert bytes.from_utf8([0, 65]) == Ok("\u{0}A")
  assert bytes.from_utf8([192, 128]).is_err()
  assert bytes.hex([0, 255]) == Ok("00ff")
  assert bytes.from_hex("00Ff") == Ok([0, 255])
  assert bytes.from_hex("abc").is_err()
  assert bytes.from_hex("x1").is_err()
  assert bytes.base64([255, 254]) == Ok("//4=")
  assert bytes.from_base64("//4=") == Ok([255, 254])
  for invalid in ["//4", "//5=", "//4=\n", "__4="] {
    assert bytes.from_base64(invalid).is_err()
  }
  assert hash.sha256([97, 98, 99]) == Ok("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad")
  assert hash.sha512([]) == Ok("cf83e1357eefb8bdf1542850d66d8007d620e4050b5715dc83f4a921d36ce9ce47d0d13c5d85f2b0ff8318d2877eec2f63b931bd47417a81a538327af927da3e")
  assert hash.sha256([-1]).is_err()
  assert bytes.hex([256]).is_err()
}
"#,
    );
}

#[test]
fn rfc9562_uuid_v7_vector_and_roundtrip() {
    verify(
        r#"
import std.uuid
fn run() -> Result[Bool, String] {
  let v = uuid.v7(1645557742000, [12, 195, 24, 196, 220, 12, 12, 7, 57, 143])?
  assert uuid.format(v) == "017f22e2-79b0-7cc3-98c4-dc0c0c07398f"
  assert uuid.parse("017F22E2-79B0-7CC3-98C4-DC0C0C07398F")? == v
  assert uuid.from_bytes(uuid.bytes(v)?)? == v
  assert uuid.parse("017f22e279b07cc398c4dc0c0c07398f").is_err()
  assert uuid.parse("017f22e2-79b0-7cc3-98c4-dc0c0c07398x").is_err()
  assert uuid.from_bytes([1]).is_err()
  for ms in [-1, 281474976710656] {
    assert uuid.v7(ms, [0,0,0,0,0,0,0,0,0,0]).is_err()
  }
  assert uuid.v7(0, []).is_err()
  Ok(true)
}
fn main() { assert run().unwrap_or(false) }
"#,
    );
}

#[test]
fn check_effects_before_host_privileges() {
    for action in ["Env.get(\"SHIKI_MODE\")", "Uuid.v4()"] {
        let src = format!("async fn main() effects {{ Async }} {{ let denied = await {action} }}");
        assert_eq!(
            run(&src, json!({"environment":["SHIKI_MODE"],"random":true}))
                .unwrap_err()
                .code,
            "SHK-E001"
        );
    }
    let s = run(
        r#"async fn main() effects { Async, Environment, Random, Console } {
  println(await Env.get("bad\u{0}name"))
  println(await Uuid.v4())
}"#,
        json!({"environment":["bad\u{0}name"],"random":true}),
    )
    .unwrap();
    let id = s
        .strip_prefix("Err(\"invalid environment variable name\")\nOk(\"")
        .unwrap()
        .strip_suffix("\")\n")
        .unwrap();
    let uuid = uuid::Uuid::parse_str(id).unwrap();
    assert_eq!(uuid.get_version_num(), 4);
    assert_eq!(uuid.get_variant(), uuid::Variant::RFC4122);
}

#[test]
fn bigint_and_ratio_normalize_and_preserve_arithmetic_domains() {
    verify(
        r#"
import std.exact as e
fn run() -> Result[Bool, String] {
  let x = e.bigint("-0007")?
  let y = e.bigint("+3")?
  assert x.div(y)?.format() == "-2"
  assert x.rem(y)?.format() == "-1"
  assert x.compare(y)? == -1
  assert x.div(e.bigint("0")?).is_err()
  assert x.rem(e.bigint("0")?).is_err()
  let a = e.rational("4/-6")?
  let b = e.rational("1/3")?
  assert a.format() == "-2/3"
  assert a.sub(b)?.format() == "-1"
  assert b.div(a)?.format() == "-1/2"
  assert a.mul(b)?.format() == "-2/9"
  assert b.add(a)?.format() == "-1/3"
  assert a.div(e.rational("0")?).is_err()
  assert e.rational("1/0").is_err()
  for invalid in ["0_0", "0x1", "1e5", "-+1", "", " 3", "3/4/5"] {
    assert e.bigint(invalid).is_err()
    assert e.rational(invalid).is_err()
    assert e.decimal(invalid).is_err()
  }
  Ok(true)
}
fn main() { assert run().unwrap_or(false) }
"#,
    );
    // 1,048,576 bytes are accepted and one more is not (ADR 0245). Leading
    // zeros keep the parse short.
    let max = format!("{}9", "0".repeat((1 << 20) - 1));
    verify(&format!(
        r#"fn main() {{
      assert BigInt.parse("{max}") == Ok("9")
      assert BigInt.parse("0{max}").is_err()
      assert BigInt.add("{max}", "1") == Ok("10")
      assert BigInt.pow("10", 1048575).is_ok()
      assert BigInt.pow("10", 1048576) == Err("exact number exceeds 1048576 bytes")
    }}"#
    ));
}

#[test]
fn decimal_scale_half_even_and_directed_negative_rounding() {
    verify(
        r#"
import std.exact as e
fn run() -> Result[Bool, String] {
  let x = e.decimal("0.1")?
  let y = e.decimal("0.20")?
  assert x.add(y)?.format() == "0.30"
  assert e.decimal("1.0")? != e.decimal("1.00")?
  assert e.decimal("1.0")?.compare(e.decimal("1.00")?)? == 0
  assert x.mul(y)?.format() == "0.020"
  assert y.sub(x)?.compare(x)? == 0
  assert e.decimal("-0.00")?.format() == "0.00"
  assert e.decimal("2.5")?.round(0, e.HalfEven)?.format() == "2"
  assert e.decimal("-3.5")?.round(0, e.HalfEven)?.format() == "-4"
  let a = e.rational("-1/8")?
  assert a.to_decimal(2, e.Floor)?.format() == "-0.13"
  assert a.to_decimal(2, e.Ceil)?.format() == "-0.12"
  assert a.to_decimal(2, e.TowardZero)?.format() == "-0.12"
  assert a.to_decimal(2, e.HalfEven)?.format() == "-0.12"
  assert e.decimal("1.").is_err()
  assert x.round(-1, e.Floor).is_err()
  assert x.round(1025, e.Floor).is_err()
  assert x.div(e.decimal("0")?, 2, e.Ceil).is_err()
  assert x.round(1024, e.Floor)?.mul(x).is_err()
  Ok(true)
}
fn main() { assert run().unwrap_or(false) }
"#,
    );
}

#[test]
fn intervals_enclose_binary_inputs_including_subnormal_products() {
    verify(
        r#"
import std.exact as e
fn run() -> Result[Bool, String] {
  let mixed = e.interval(-2.0, 4.0)?
  let neg = e.interval(-4.0, -2.0)?
  assert mixed.mul(neg)? == e.interval(-16.0, 8.0)?
  assert mixed.sub(neg)? == e.interval(0.0, 8.0)?
  assert mixed.div(neg)? == e.interval(-2.0, 1.0)?
  assert neg.div(mixed).is_err()
  assert neg.div(e.interval(-1.0, 0.0)?).is_err()
  assert e.interval(1.0, 0.0).is_err()
  assert e.interval(0.0, (-1.0).sqrt()).is_err()
  let sum = e.interval(0.1, 0.1)?.add(e.interval(0.2, 0.2)?)?
  assert sum.lower() == 0.3 && sum.upper() == 0.30000000000000004
  let tiny = e.interval(5.0e-324, 5.0e-324)?.mul(e.interval(0.5, 0.5)?)?
  assert tiny.lower() == 0.0 && tiny.upper() == 5.0e-324
  assert e.interval(1.0e308, 1.0e308)?.mul(mixed).is_err()
  Ok(true)
}
fn main() { assert run().unwrap_or(false) }
"#,
    );
}

#[test]
fn encoded_values_are_private_and_types_cannot_be_mixed() {
    for (source, code) in [
        ("fn f(x: e.BigInt) -> String { x.canonical }", "SHK-N004"),
        (
            "fn f(x: e.Decimal, y: e.BigInt) -> Result[e.Decimal, String] { x.add(y) }",
            "SHK-T001",
        ),
        (
            "fn f(x: e.Interval) -> Result[e.Interval, String] { x.mul(2.0) }",
            "SHK-T001",
        ),
    ] {
        assert_eq!(
            run(&format!("import std.exact as e\n{source}"), json!({}))
                .unwrap_err()
                .code,
            code
        );
    }
}

#[test]
fn local_values_and_user_variants_can_share_builtin_prefixes() {
    let source = r#"
enum Hash { Digest(Int) }
fn main() {
  let Bytes = [7, 9]
  assert Bytes.len() == 2
  assert Hash.Digest(3) == Digest(3)
}
"#;
    verify(source);
    let program = load(source, |_, _| Err(ErrorKind::NotFound.into())).unwrap();
    let checked = check(&program).unwrap();
    assert!(checked.runtime_features().is_empty());
    assert!(!checked.lower().unwrap().contains("standard::binary::call"));
}

#[test]
fn regex_groups_split_and_field_adapters_distinguish_missing_and_invalid() {
    verify(
        r#"
import std.regex
import std.serde
fn run() -> Result[Bool,String] {
  let p = "(?P<name>試料)([0-9]+)?"
  assert regex.capture(p,"試料42",0)? == Some("試料42")
  assert regex.capture_named(p,"試料42","name")? == Some("試料")
  assert regex.capture(p,"試料42",2)? == Some("42")
  assert regex.capture(p,"試料",2)? == None
  assert regex.capture(p,"none",1)? == None
  assert regex.capture(p,"none",-1).is_err()
  assert regex.capture(p,"none",3).is_err()
  assert regex.capture_named(p,"試料","unknown").is_err()
  assert regex.split("[,;]","a,,試料;")? == ["a","","試料",""]
  assert regex.split("(","bad").is_err()
  let fields = [("id", 7), ("x", 0)]
  let mapped = serde.rename(fields,"id","sensor")?
  assert mapped == [("sensor",7),("x",0)]
  assert serde.with_default(mapped,"x",2)? == mapped
  assert serde.with_default(mapped,"y",2)? == mapped.push(("y",2))
  assert serde.rename(fields,"id","x").is_err()
  assert serde.rename(fields,"missing","new").is_err()
  assert serde.with_default(fields.push(("id",8)),"id",0).is_err()
  Ok(true)
}
fn main() { assert run().unwrap_or(false) }
"#,
    );
}

#[test]
fn standard_host_wrappers_require_explicit_environment_and_random_grants() {
    let source = r#"
import std.env
import std.uuid
async fn main() effects { Async, Environment, Random, Console } {
  let items = await env.list()
  let id = await uuid.v4()
  println(items.is_ok())
  println(id.is_ok())
  if items.is_ok() {
    let pairs = items.unwrap_or([])
    assert pairs.len() == 1
    assert pairs[0].0 == "CARGO_PKG_NAME"
  }
  match id {
    Ok(x) => println(uuid.format(x)),
    Err(e) => println("denied"),
  }
}
"#;
    assert_eq!(run(source, json!({})).unwrap(), "false\nfalse\ndenied\n");
    let out = run(
        source,
        json!({"environment":["CARGO_PKG_NAME","CARGO_PKG_NAME","SHIKI_MISSING_56"],"random":true}),
    )
    .unwrap();
    let id = out.strip_prefix("true\ntrue\n").unwrap();
    assert_eq!(
        uuid::Uuid::parse_str(id.trim()).unwrap().get_version_num(),
        4
    );
    assert_eq!(
        run(source, json!({"environment":["bad=name"]})).unwrap(),
        "false\nfalse\ndenied\n"
    );
}
