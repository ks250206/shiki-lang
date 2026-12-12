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

#[test]
fn csv_aliases_follow_declaration_order_without_changing_json() {
    run(r#"
struct Sample {
  @csv("time/s") time: F64,
  @csv("<I>/mA") current: Option[F64],
  cycle: Int,
}
fn read(text: String) -> Result[Array[Sample], String] { Csv.decode_with(text, '\t', ',') }
fn main() {
  let rows = [
    Sample { time: 1.25, current: Some(-0.75), cycle: 4 },
    Sample { time: 2.0, current: None, cycle: 5 }
  ]
  assert read("\u{feff}cycle\t<I>/mA\ttime/s\r\n4\t-7,5e-1\t1,25\r\n5\t\t2\n") == Ok(rows)
  assert Csv.encode(rows) == Ok("time/s,<I>/mA,cycle\r\n1.25,-0.75,4\r\n2.0,,5\r\n")
  assert Csv.encode_sorted(rows) == Ok("<I>/mA,cycle,time/s\r\n-0.75,4,1.25\r\n,5,2.0\r\n")
  assert Csv.encode_with(rows, ';', ',') == Ok("time/s;<I>/mA;cycle\r\n1,25;-0,75;4\r\n2,0;;5\r\n")
  let quoted = Csv.encode_with(rows, ',', ',').unwrap_or("")
  assert quoted.contains("\"1,25\"")
  assert Csv.decode_with(quoted, ',', ',') == Ok(rows)
  assert Csv.decode(Csv.encode(rows).unwrap_or("")) == Ok(rows)
  assert Json.encode(rows[1]) == Ok("{\"current\":null,\"cycle\":5,\"time\":2.0}")
  assert read("time\tcurrent\tcycle\n1\t2\t3").is_err()
  assert read("time/s\t<I>/mA\tcycle\n1.25\t2\t3").is_err()
  assert read("time/s\t<I>/mA\tcycle\n1,2,5\t2\t3").is_err()
  assert Csv.encode_with(rows, ';', ':').is_err()
  assert Csv.encode_with(rows, '\n', '.').is_err()
}
"#)
    .unwrap();
}

#[test]
fn aliases_escape_delimiters_and_quotes_and_preserve_optional_empty_strings() {
    run(r#"
struct Row {
  @csv("value;\"μ\"") z: String,
  @csv("タグ") a: Option[String],
}
fn main() {
  let values = [Row { z:"x;\ny", a: Some("") }, Row { z:"x,y", a:None }]
  let encoded = Csv.encode_with(values, ';', ',').unwrap_or("")
  assert encoded == "\"value;\"\"μ\"\"\";タグ\r\n\"x;\ny\";\"\"\r\nx,y;\r\n"
  assert Csv.decode_with(encoded, ';', ',') == Ok(values)
  assert Csv.columns(encoded, ';') == Ok([("value;\"μ\"",[Some("x;\ny"),Some("x,y")]),("タグ",[Some(""),None])])
}
"#).unwrap();
}

#[test]
fn invalid_aliases_and_inaccessible_fields_are_rejected() {
    for s in [
        r#"struct Row { @csv("") x:Int }"#,
        r#"struct Row { @csv("x") y:Int, x:Int }"#,
        r#"struct Row { @csv("label") x:Int, @csv("label") y:Int }"#,
    ] {
        assert_eq!(run(s).unwrap_err().code, "SHK-T011");
    }
    for src in [
        r#"struct Row { @csv(42) x:Int }"#,
        r#"struct Row { @csv("x") @csv("y") x:Int }"#,
    ] {
        assert_eq!(parse(src).unwrap_err().code, "SHK-P001");
    }
    let source = "import device\nfn read(t:String) -> Result[Array[device.Row],String] { Csv.decode(t) }\nfn main() { assert read(\"time/s\\n3\").is_ok() }";
    for public in [true, false] {
        let def = if public {
            r#"pub struct Row { @csv("time/s") pub t:Int }"#
        } else {
            r#"pub struct Row { @csv("time/s") t:Int }"#
        };
        let program = load(source, |_, _| Ok(def.to_string())).unwrap();
        if public {
            check(&program).unwrap().run(&mut vec![]).unwrap();
        } else {
            assert_eq!(check(&program).err().unwrap().code, "SHK-N004");
        }
    }
}

#[test]
fn read_csv_infers_nullable_columns_from_all_rows_and_preserves_unconverted_text() {
    let run_std = |source: &str| {
        let p = load(source, |_, _| Err(std::io::ErrorKind::NotFound.into())).unwrap();
        let mut out = vec![];
        check(&p).unwrap().run(&mut out).unwrap();
        String::from_utf8(out).unwrap()
    };
    assert_eq!(
        run_std(include_str!("../../../examples/instrument-csv.shiki")),
        "[Some(1), Some(2)]\n[Some(-0.0012), None]\n"
    );
    run_std(
        r#"
import std.data as d
fn main() -> Result[Unit,String] {
  let df = d.read_csv("id,weight,ok,note,missing\n1,3,true,\"\",\n2,2.5,false,,\n3,,,\"x,\ny\",")?
  assert df.rows == 3
  assert d.ints(df, "id")?.values == [Some(1),Some(2),Some(3)]
  assert !df.schema[0].nullable && df.schema[1].nullable
  assert d.floats(df, "weight")?.values == [Some(3.0),Some(2.5),None]
  assert d.bools(df, "ok")?.values == [Some(true),Some(false),None]
  assert d.strings(df, "note")?.values == [Some(""), None, Some("x,\ny")]
  assert d.strings(df, "missing")?.values == [None, None, None]
  let words = d.read_csv_with("x;y;z\n1,50;9007199254740993;1\nword;2,5;2", ';', ',')?
  assert d.strings(words, "x")?.values == [Some("1,50"), Some("word")]
  assert d.strings(words, "y")?.values == [Some("9007199254740993"), Some("2,5")]
  assert d.ints(words, "z")?.values == [Some(1),Some(2)]
  assert d.read_csv("label\n")?.rows == 0
  assert d.read_csv("a,b\n1").is_err()
  assert d.read_csv("a,a\n1,2").is_err()
  assert d.read_csv("a,b\n1,2,3").is_err()
  assert d.read_csv_with("a;b", ';', '!').is_err()
  Ok(())
}
"#,
    );
}

#[test]
fn csv_host_records_keep_their_canonical_column_names_and_order() {
    run(r#"fn main() {
  let files: Result[Array[FileMetadata], String] = Csv.decode("size,kind,modified_ms\n123,file,456\n")
  let processes: Result[Array[ProcessOutput], String] = Csv.decode("stdout,stderr,code\nok,error,0\n")
  assert Csv.encode(files.unwrap_or([])) == Ok("kind,modified_ms,size\r\nfile,456,123\r\n")
  assert Csv.encode(processes.unwrap_or([])) == Ok("code,stderr,stdout\r\n0,error,ok\r\n")
}"#).unwrap();
}
