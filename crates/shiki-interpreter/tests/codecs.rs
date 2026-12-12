use shiki_interpreter::check;
use shiki_syntax::{Fallible, load, parse};

fn run(source: &str) -> Fallible<String> {
    let program = parse(source)?;
    let mut output = vec![];
    check(&program)?.run(&mut output)?;
    Ok(String::from_utf8(output).unwrap())
}

#[test]
fn data_shapes_are_closed_and_cannot_bypass_privacy_or_refinements() {
    for source in [
        "fn encode[T](x: T) -> Result[String, String] { Json.encode(x) }",
        "fn f() -> Result[Option[Option[Int]], String] { Json.decode(\"null\") }",
        "fn f() -> Result[Array[Int], String] { Csv.decode(\"x\") }",
        "struct A { nested: Array[Int] } fn f() -> Result[Array[A], String] { Csv.decode(\"x\") }",
        "newtype Positive = Int where self > 0\nfn f() -> Result[Positive, String] { Json.decode(\"{}\") }",
        "struct Node { next: Option[Node] } fn f() -> Result[Node, String] { Json.decode(\"{}\") }",
    ] {
        assert_eq!(run(source).unwrap_err().code, "SHK-T011", "{source}");
    }
    for source in [
        "import lib\nfn f() -> Result[lib.Hidden, String] { Json.decode(\"{}\") }",
        "import lib\nfn f(x: lib.Hidden) -> Result[String, String] { Json.encode(x) }",
    ] {
        let program = load(source, |_, _| {
            Ok("pub struct Hidden { secret: String }".into())
        })
        .unwrap();
        assert_eq!(check(&program).err().unwrap().code, "SHK-N004");
    }
    assert_eq!(
        run("fn main() { let data = Json.decode(\"{}\") }")
            .unwrap_err()
            .code,
        "SHK-T003"
    );
}

#[test]
fn strict_json_strings_numbers_and_fields() {
    run(r#"struct Row { x: Int, y: Option[String] }
fn row(s: String) -> Result[Row, String] { Json.decode(s) }
fn number(s: String) -> Result[F64, String] { Json.decode(s) }
fn text(s: String) -> Result[String, String] { Json.decode(s) }
fn main() {
  for s in ["+1", "01", "00.1", "-", "1.", ".5", "1e", "1e++2", "1e400", "null", "NaN", "1 true", "∞"] {
    assert number(s).is_err()
  }
  assert number(" \r-2.0E+2\t") == Ok(-200.0)
  assert Json.encode((-1.0).sqrt()).is_err()
  assert row("{\"x\":9223372036854775807}") == Ok(Row { x: Int.MAX, y: None })
  for s in ["{\"x\":1,\"\\u0078\":2}", "{\"x\":1,}", "{\"x\":1,\"z\":null}", "{\"x\":1.0}", "{\"x\":9223372036854775808}", "{\"y\":null}"] {
    assert row(s).is_err()
  }
  for s in ["\"\\uDF11\"", "\"\\uD834a\"", "\"\\q\"", "\"\n\"", "\"abc", "\"\\u🚀\""] {
    assert text(s).is_err()
  }
  assert text("\"\\ud83c\\udf4e\"") == Ok("🍎")
  assert text("\"\\u0000\\/\\b\\f\\t\"") == Ok("\u{0}/\u{8}\u{c}\t")
}"#).unwrap();
}

#[test]
fn json_agrees_with_an_independent_reader_for_all_control_characters() {
    let text = (0..=31)
        .map(char::from)
        .chain("式🚀\"\\/".chars())
        .collect::<String>();
    let json = serde_json::to_string(&text).unwrap();
    let source = format!(
        r#"fn main() effects {{ Console }} {{
        let s: Result[String, String] = Json.decode({json:?})
        println(Json.encode(s.unwrap_or("")).unwrap_or(""))
    }}"#
    );
    let encoded = run(&source).unwrap();
    assert_eq!(serde_json::from_str::<String>(&encoded).unwrap(), text);
}

#[test]
fn csv_requires_an_exact_header_and_preserves_quoted_multiline_strings() {
    run(r#"struct Line { key: String, ok: Bool, n: Option[Int] }
fn read(s: String) -> Result[Array[Line], String] { Csv.decode(s) }
fn main() {
  let rows = [Line { key: "a\r\nb", ok: true, n: None }]
  assert read("\u{feff}ok,n,key\r\ntrue,,\"a\r\nb\"\r\n") == Ok(rows)
  assert read(Csv.encode(rows).unwrap_or("")) == Ok(rows)
  assert read("key,n,ok\n") == Ok([])
  for s in ["", "key,n,key", "key,n,z", "key,n", "key,n,ok\n1,,false,",
            "key,n,ok\n1,\"\",true", "key,n,ok\n1,2,\"true\"!", "key,n,ok\n1,2,\"true",
            "key,n,ok\n1,2,tr\"ue", "key,n,ok\n1,,0", "key,n,ok\r1,,true"] {
    assert read(s).is_err()
  }
}"#)
    .unwrap();
}
