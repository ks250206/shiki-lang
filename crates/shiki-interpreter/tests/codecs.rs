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

#[test]
fn json_attributes_rename_default_and_order_fields() {
    run(r#"struct Row {
  @json(rename = "row-id") id: Int,
  @json(default = -1.5) x: F64,
  @json(default = []) tags: Array[Int],
  @json(default = "none") label: String,
  @csv("Flag") @json(rename = "f", default = true) flag: Bool,
  b: Option[Int],
}
struct Flat { @csv("F") @json(rename = "j") v: Int }
fn read(s: String) -> Result[Row, String] { Json.decode(s) }
fn main() {
  let row = Row { id: 1, x: 2.0, tags: [3], label: "l", flag: false, b: Some(4) }
  assert Json.encode(row) == Ok("{\"b\":4,\"f\":false,\"label\":\"l\",\"row-id\":1,\"tags\":[3],\"x\":2.0}")
  assert Json.encode_declared(row) == Ok("{\"row-id\":1,\"x\":2.0,\"tags\":[3],\"label\":\"l\",\"f\":false,\"b\":4}")
  assert read(Json.encode_declared(row).unwrap_or("")) == Ok(row)
  assert read("{\"row-id\":9}") == Ok(Row { id: 9, x: -1.5, tags: [], label: "none", flag: true, b: None })
  assert read("{\"row-id\":9,\"tags\":[]}") == read("{\"row-id\":9}")
  for s in ["{\"id\":9}", "{\"row-id\":9,\"flag\":true}", "{\"row-id\":9,\"x\":null}", "{}"] {
    assert read(s).is_err()
  }
  let flat = [Flat { v: 1 }]
  assert Csv.encode(flat) == Ok("F\r\n1\r\n")
  assert Json.encode(flat) == Ok("[{\"j\":1}]")
  let nan = Row { id: 1, x: 0.0 / 0.0, tags: [], label: "", flag: true, b: None }
  assert Json.encode_declared(nan).is_err()
  assert Toml.encode(row).unwrap_or("").contains("flag = false")
}"#)
    .unwrap();
}

#[test]
fn json_encode_keeps_edition_2026_lexical_order() {
    run(r#"struct P { z: Int, a: Int, m: Option[String] }
struct Q { p: P, b: Bool }
fn main() {
  let q = Q { p: P { z: 1, a: 2, m: None }, b: true }
  assert Json.encode(q) == Ok("{\"b\":true,\"p\":{\"a\":2,\"m\":null,\"z\":1}}")
  assert Json.encode_declared(q) == Ok("{\"p\":{\"z\":1,\"a\":2,\"m\":null},\"b\":true}")
  assert Json.encode_declared([(q, 1)]) == Ok("[[{\"p\":{\"z\":1,\"a\":2,\"m\":null},\"b\":true},1]]")
  let files: Result[Array[FileMetadata], String] = Json.decode("[{\"size\":1,\"modified_ms\":2,\"kind\":\"f\"}]")
  assert Json.encode_declared(files.unwrap_or([])) == Ok("[{\"kind\":\"f\",\"modified_ms\":2,\"size\":1}]")
}"#)
    .unwrap();
}

#[test]
fn lenient_json_skips_only_well_formed_bounded_values() {
    let nested = |depth: usize| {
        format!(
            "{{\"a\":1,\"skip\":{}0{}}}",
            "[".repeat(depth),
            "]".repeat(depth)
        )
    };
    let nested_empty = |depth: usize| {
        format!(
            "{{\"a\":1,\"skip\":{}{}}}",
            "[".repeat(depth),
            "]".repeat(depth)
        )
    };
    let many = format!("{{\"a\":1,\"skip\":[{}0]}}", "0,".repeat(262_140));
    let too_many = format!("{{\"a\":1,\"skip\":[{}0]}}", "0,".repeat(262_141));
    let huge = format!("{{\"a\":1,\"skip\":\"{}\"}}", "x".repeat(4 * 1024 * 1024));
    let source = format!(
        r#"struct A {{ a: Int }}
struct B {{ inner: A }}
enum E {{ V(A) }}
fn lenient(s: String) -> Result[A, String] {{ Json.decode_lenient(s) }}
fn main() {{
  assert lenient({ok:?}) == Ok(A {{ a: 1 }})
  assert lenient({deep:?}) == Err("JSON byte 78: skip: ignored value nests too deeply")
  assert lenient({ok_empty:?}) == Ok(A {{ a: 1 }})
  assert lenient({deep_empty:?}) == Err("JSON byte 78: skip: ignored value nests too deeply")
  assert lenient({many:?}) == Ok(A {{ a: 1 }})
  assert lenient({too_many:?}) == Err("JSON byte 524297: skip: too many values")
  assert lenient({huge:?}) == Err("input exceeds 4 MiB")
  let strict: Result[A, String] = Json.decode("{{\"a\":1,\"b\":2}}")
  assert strict == Err("JSON byte 10: unknown field \"b\"")
  let nested: Result[B, String] = Json.decode_lenient("{{\"x\":{{}},\"inner\":{{\"y\":[],\"a\":3}}}}")
  assert nested == Ok(B {{ inner: A {{ a: 3 }} }})
  let variant: Result[E, String] = Json.decode_lenient("{{\"V\":[{{\"a\":1,\"z\":0}}]}}")
  assert variant == Ok(V(A {{ a: 1 }}))
  let tagged: Result[E, String] = Json.decode_lenient("{{\"V\":[{{\"a\":1}}],\"W\":0}}")
  assert tagged.is_err()
  for s in ["{{\"a\":1,\"s\":tru}}", "{{\"a\":1,\"s\":[1 2]}}", "{{\"a\":1,\"s\":{{1:2}}}}", "{{\"a\":1,\"s\":-}}", "{{\"a\":1,\"s\":\"\\ud800\"}}", "{{\"a\":1,\"s\":}}", "{{\"a\":1,\"s\":[]"] {{
    assert lenient(s).is_err()
  }}
}}"#,
        ok = nested(64),
        deep = nested(65),
        ok_empty = nested_empty(64),
        deep_empty = nested_empty(65),
    );
    run(&source).unwrap();
}

#[test]
fn json_attributes_are_checked_at_the_declaration() {
    for (source, code) in [
        (
            "struct A { @json(rename = \"b\") a: Int, b: Int }",
            "SHK-T011",
        ),
        ("struct A { @json(rename = \"\") a: Int }", "SHK-T011"),
        (
            "struct A { @json(rename = \"k\") a: Int, @json(rename = \"k\") b: Int }",
            "SHK-T011",
        ),
        ("struct A { @json(default = 1) a: F64 }", "SHK-T011"),
        ("struct A { @json(default = 1.0) a: Int }", "SHK-T011"),
        ("struct A { @json(default = 1i32) a: Int }", "SHK-T011"),
        ("struct A { @json(default = 1) a: Option[Int] }", "SHK-T011"),
        ("struct A[T] { @json(default = 1) a: T }", "SHK-T011"),
        ("struct A { @json(default = []) a: String }", "SHK-T011"),
        ("struct A { @json(default = None) a: Int }", "SHK-P001"),
        (
            "struct A { @json(default = [1]) a: Array[Int] }",
            "SHK-P001",
        ),
        ("struct A { @json(default = -\"x\") a: String }", "SHK-P001"),
        ("struct A { @json() a: Int }", "SHK-P001"),
        ("struct A { @json(other = \"x\") a: Int }", "SHK-P001"),
        (
            "struct A { @json(rename = \"x\", rename = \"y\") a: Int }",
            "SHK-P001",
        ),
        (
            "struct A { @json(rename = \"x\") @json(default = 1) a: Int }",
            "SHK-P001",
        ),
        ("struct A { @csv(\"x\") @csv(\"y\") a: Int }", "SHK-P001"),
        ("struct A { @other a: Int }", "SHK-P001"),
    ] {
        assert_eq!(run(source).unwrap_err().code, code, "{source}");
    }
    run(r#"struct Page[T] { @json(default = []) items: Array[T], @json(default = -9223372036854775808) n: Int }
struct A { @json(rename = "b") a: Int, @json(rename = "a") b: Int }
fn main() {
  let page: Result[Page[(Int, Char)], String] = Json.decode("{}")
  assert page == Ok(Page { items: [], n: Int.MIN })
  assert Json.encode(A { a: 1, b: 2 }) == Ok("{\"a\":2,\"b\":1}")
  assert Json.encode_declared(A { a: 1, b: 2 }) == Ok("{\"b\":1,\"a\":2}")
  assert Json.decode("{\"a\":2,\"b\":1}") == Ok(A { a: 1, b: 2 })
}"#)
    .unwrap();
}

// ADR 0079: option-driven CSV keeps the Array[Row] schema rule and needs
// std.csv.Options, which a program obtains by importing std.csv.
#[test]
fn csv_options_codecs_check_schema_options_and_arity() {
    let std_only = |source: &str| {
        let program = load(source, |_, _| Err(std::io::ErrorKind::NotFound.into()))?;
        check(&program).map(|_| ())
    };
    for source in [
        "import std.csv\nfn f() -> Result[Array[Int], String] { Csv.decode_options(\"x\", csv.options()) }",
        "import std.csv\nstruct A { nested: Array[Int] } fn f(xs: Array[A]) -> Result[String, String] { Csv.encode_options(xs, csv.options()) }",
        "import std.csv\nfn f() -> Result[Int, String] { Csv.decode_record([], [], csv.options()) }",
        "import std.csv\nstruct A { x: Int } fn f() -> Result[Array[A], String] { Csv.decode_record([], [], csv.options()) }",
        "import std.csv\nfn f[T]() -> Result[T, String] { Csv.decode_record([], [], csv.options()) }",
    ] {
        assert_eq!(std_only(source).unwrap_err().code, "SHK-T011", "{source}");
    }
    for source in [
        "struct A { x: Int } fn f() -> Result[Array[A], String] { Csv.decode_options(\"x\", ',') }",
        "import std.csv\nstruct A { x: Int } fn f() -> Result[Array[A], String] { Csv.decode_options(\"x\") }",
        "import std.csv\nstruct A { x: Int } fn f() -> Result[A, String] { Csv.decode_record([\"x\"], [\"1\"], csv.options()) }",
        "import std.csv\nfn f() -> Result[Array[Array[String]], String] { Csv.records(\"x\", csv.options()) }",
    ] {
        assert!(std_only(source).is_err(), "{source}");
    }
    std_only(
        "import std.csv\nstruct A { x: Int, y: Option[String] }\nfn f(t: String) -> Result[Array[A], String] { Csv.decode_options(t, csv.tsv()) }\nfn g(xs: Array[A]) -> Result[String, String] { Csv.encode_options(xs, csv.options().with_bom(true)) }\nfn h(c: Array[Option[String]]) -> Result[A, String] { Csv.decode_record([\"x\", \"y\"], c, csv.options()) }\nfn r(t: String) -> Result[Array[Array[Option[String]]], String] { Csv.records(t, csv.options()) }",
    )
    .unwrap();
}
