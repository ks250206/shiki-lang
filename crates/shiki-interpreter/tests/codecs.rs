use shiki_interpreter::check;
use shiki_syntax::{Diagnostic, Fallible, load, load_package, parse};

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
        "struct P { n: Int, invariant n > 0 } fn f() -> Result[P, String] { Json.decode(\"{}\") }",
        "fn f() -> Result[Array[Option[Option[Int]]], String] { Json.decode(\"[]\") }",
        "fn f[T: Codec](s: String) -> Result[Array[T], String] { Csv.decode(s) }",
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

// ADR 0204: a `T: Codec` bound converts through the witness of T.
#[test]
fn generic_conversions_use_the_codec_bound() {
    let out = run(r#"struct User { name: String, age: Int }
struct Page[T] { items: Array[T], total: Int }
fn decode[T: Codec](s: String) -> Result[T, String] { Json.decode(s) }
fn roundtrip[T: Codec](x: T) -> Result[T, String] {
  let s = Json.encode(x)?
  decode(s)
}
fn page[T: Codec](s: String) -> Result[Page[T], String] { decode[Page[T]](s) }
fn yaml[T: Codec](x: T) -> Result[T, String] { Yaml.decode(Yaml.encode(x)?) }
fn all[T: Codec](xs: Array[String]) -> Array[Result[T, String]] {
  xs.iter().map(fn(s: String) { decode[T](s) }).collect()
}
fn apply(f: fn(String) -> Result[User, String]) -> Result[User, String] { f("{\"name\":\"z\",\"age\":1}") }
fn main() effects { Console } {
  let u: Result[User, String] = decode("{\"name\":\"a\",\"age\":3}")
  println(u)
  println(roundtrip([(1, "x")]))
  println(page[User]("{\"items\":[{\"name\":\"b\",\"age\":1}],\"total\":1}"))
  println(yaml(Page { items: [1.5], total: 1 }))
  let rs: Array[Result[Int, String]] = all(["1", "x"])
  println(rs)
  println(apply(decode))
}"#)
    .unwrap();
    assert_eq!(
        out,
        "Ok(User { age: 3, name: \"a\" })\nOk([(1, \"x\")])\nOk(Page { items: [User { age: 1, name: \"b\" }], total: 1 })\nOk(Page { items: [1.5], total: 1 })\n[Ok(1), Err(\"JSON byte 0: expected decimal digits\")]\nOk(User { age: 1, name: \"z\" })\n"
    );
    for (source, message) in [
        (
            "fn f[T](s: String) -> Result[T, String] { Json.decode(s) }",
            "the bound T: Codec",
        ),
        (
            "fn f[T: Codec](x: T) -> String { Json.encode(x).unwrap() }\nfn main() { let m: Map[Int, Int] = Map.new()\nlet s = f(m) }",
            "does not implement Codec",
        ),
        (
            "struct S[T: Codec] { x: T }\nimpl[T: Codec] S[T] { fn enc(self: Self) -> Result[String, String] { Json.encode(self.x) } }",
            "only a top-level generic function",
        ),
        (
            "struct X { a: Int }\nimpl Codec for X {}",
            "Codec cannot be implemented",
        ),
        (
            "fn f[T: Codec](n: Int, s: String) -> Int { if n > 0 { f[Array[T]](n - 1, s) } else { let r: Result[T, String] = Json.decode(s)\n0 } }\nfn main() effects { Console } { println(f[Int](3, \"1\")) }",
            "too many types",
        ),
    ] {
        let error = run(source).unwrap_err();
        assert!(
            error.message.contains(message),
            "{source}: {}",
            error.message
        );
    }
}

// ADR 0205: recursive types and Option[Option[T]] fields.
#[test]
fn recursive_types_and_double_options() {
    let out = run(r#"enum Tree { Leaf(Int), Node(Array[Tree]) }
struct Node { value: Int, next: Option[Node] }
struct Patch { name: Option[Option[String]], age: Option[Int] }
fn main() effects { Console } {
  let t = Tree.Node([Tree.Leaf(1), Tree.Node([])])
  let text = Json.encode(t).unwrap()
  println(text)
  let back: Result[Tree, String] = Json.decode(text)
  println(back == Ok(t))
  let list: Result[Node, String] = Toml.decode("value = 1\n[next]\nvalue = 2\n")
  println(list)
  let mut deep = Tree.Leaf(0)
  for i in 0..<127 { deep = Tree.Node([deep]) }
  println(Json.encode(deep).is_ok())
  deep = Tree.Node([deep])
  println(Json.encode(deep))
  let mut nested = ""
  for i in 0..<200 { nested = nested + "{\"Node\":[[" }
  let bad: Result[Tree, String] = Json.decode(nested)
  println(bad)
  for s in ["{}", "{\"name\":null}", "{\"name\":\"x\"}"] {
    let p: Patch = Json.decode(s).unwrap()
    println((p, Json.encode(p).unwrap(), Yaml.encode(p).unwrap()))
  }
  println(Toml.encode(Patch { name: Some(None), age: None }))
  let y: Result[Patch, String] = Yaml.decode("name: ~\n")
  println(y)
}"#)
    .unwrap();
    assert_eq!(
        out,
        r#"{"Node":[[{"Leaf":[1]},{"Node":[[]]}]]}
true
Ok(Node { next: Some(Node { next: None, value: 2 }), value: 1 })
true
Err("recursive values nest deeper than 128 levels")
Err("JSON byte 1280: recursive values nest deeper than 128 levels")
(Patch { age: None, name: None }, "{\"age\":null}", "age: null\n")
(Patch { age: None, name: Some(None) }, "{\"age\":null,\"name\":null}", "age: null\nname: null\n")
(Patch { age: None, name: Some(Some("x")) }, "{\"age\":null,\"name\":\"x\"}", "age: null\nname: x\n")
Err("TOML does not support null values; use @serde(skip_if_none)")
Ok(Patch { age: None, name: Some(None) })
"#
    );
}

// ADR 0205: a checked record encodes; pretty JSON.
#[test]
fn invariant_records_encode_and_json_pretty_prints() {
    let out = run(r#"struct Positive { n: Int, invariant n > 0 }
struct Wrap { xs: Array[Int], m: Map[String, String], s: String }
fn main() effects { Console } {
  let p = Positive.try_from(5).unwrap()
  println(Json.encode(p))
  println(Toml.encode(p))
  println(Json.encode_pretty(Wrap { xs: [], m: Map.new(), s: "a,b:[c]\"{" }).unwrap())
  println(Json.encode_pretty([[1, 2], []]).unwrap())
  println(Json.encode_pretty(1).unwrap())
}"#)
    .unwrap();
    assert_eq!(
        out,
        "Ok(\"{\\\"n\\\":5}\")\nOk(\"n = 5\\n\")\n{\n  \"m\": {},\n  \"s\": \"a,b:[c]\\\"{\",\n  \"xs\": []\n}\n[\n  [\n    1,\n    2\n  ],\n  []\n]\n1\n"
    );
}

#[test]
fn pretty_json_stops_at_the_byte_budget_while_indenting() {
    // 126 nested wrappers around 30,000 integers: 170 KB compact, about
    // 23 MB once indented. The 16 MiB budget (ADR 0221) refuses it during
    // indentation.
    let out = run(r#"enum Nest { Leaf(Array[Int]), Wrap(Array[Nest]) }
fn main() effects { Console } {
  let mut v = Nest.Leaf((0..<30000).collect())
  for _ in 0..<126 { v = Nest.Wrap([v]) }
  println(Json.encode(v).unwrap().len())
  println(Json.encode_pretty(v))
}"#)
    .unwrap();
    assert_eq!(out, "170540\nErr(\"output exceeds 16 MiB\")\n");
}

#[test]
fn generic_conversions_called_only_from_contracts_have_shapes() {
    let out = run(r#"fn enc[T: Codec](x: T) -> Bool { Json.encode(x).is_ok() }
fn double(x: Int) -> Int
  requires enc(x)
  ensures enc(result)
{ x * 2 }
fn main() effects { Console } {
  println(double(21))
}"#)
    .unwrap();
    assert_eq!(out, "42\n");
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
    // 1,048,576 values in all (ADR 0221; 262,144 before).
    let many = format!("{{\"a\":1,\"skip\":[{}0]}}", "0,".repeat(1_048_572));
    let too_many = format!("{{\"a\":1,\"skip\":[{}0]}}", "0,".repeat(1_048_573));
    let source = format!(
        r#"struct A {{ a: Int }}
struct B {{ inner: A }}
enum E {{ V(A) }}
fn lenient(s: String) -> Result[A, String] {{ Json.decode_lenient(s) }}
// One byte past the 16 MiB input limit (ADR 0221; 4 MiB before).
fn huge() -> String {{
  let block = "x".repeat(1048576)
  let mut s = "{{\"a\":1,\"skip\":\""
  for _ in 0..<16 {{ s = s + block }}
  s + "\"}}"
}}
fn main() {{
  assert lenient({ok:?}) == Ok(A {{ a: 1 }})
  assert lenient({deep:?}) == Err("JSON byte 78: skip: ignored value nests too deeply")
  assert lenient({ok_empty:?}) == Ok(A {{ a: 1 }})
  assert lenient({deep_empty:?}) == Err("JSON byte 78: skip: ignored value nests too deeply")
  assert lenient({many:?}) == Ok(A {{ a: 1 }})
  assert lenient({too_many:?}) == Err("JSON byte 2097161: skip: too many values")
  assert lenient(huge()) == Err("input exceeds 16 MiB")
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

// --- ADR 0112: Unified format-agnostic `@serde(...)` attributes ---

#[test]
fn serde_field_options_rename_default_skip_skip_if_none_and_precedence() {
    run(r#"
@derive(Eq, Default)
struct Inner {
  count: Int,
  label: String,
}

fn default_port() -> Int { 8080 }
fn default_host() -> String { "localhost" }
fn default_opt() -> Option[Int] { Some(77) }

@serde(rename_all = "camelCase")
struct Service {
  service_name: String,
  @serde(rename = "svc-port", default = "default_port") port: Int,
  @serde(default = default_host) host: String,
  @serde(default = "literal-fallback") tag: String,
  @serde(default) inner: Inner,
  @serde(default = 42) opt_lit: Option[Int],
  @serde(default = Some(99)) opt_some: Option[Int],
  @serde(default = default_opt) opt_fn: Option[Int],
  @serde(default = None, skip_if_none) opt_none: Option[Int],
  @serde(skip) internal_zero: Int,
  @serde(skip, default = 123) internal_fixed: Int,
  @serde(skip_if_none) note: Option[String],
}

// Precedence: @json overrides @serde for JSON only; @csv overrides @serde for CSV only.
@serde(rename_all = "camelCase")
struct OverrideRow {
  @serde(rename = "user_id") @json(rename = "uid") @csv("UserID") id: Int,
  @serde(default = 10) @json(default = 20) score: Int,
}

// Generic struct with `@serde(default)` resolved upon specialization.
struct Boxed[T] {
  @serde(default) item: T,
}

fn main() {
  let decoded: Result[Service, String] = Json.decode("{\"serviceName\":\"api\"}")
  let expected = Service {
    service_name: "api",
    port: 8080,
    host: "localhost",
    tag: "literal-fallback",
    inner: Inner { count: 0, label: "" },
    opt_lit: Some(42),
    opt_some: Some(99),
    opt_fn: Some(77),
    opt_none: None,
    internal_zero: 0,
    internal_fixed: 123,
    note: None,
  }
  assert decoded == Ok(expected)
  let encoded = Json.encode(expected).unwrap()
  assert !encoded.contains("internalZero")
  assert !encoded.contains("internal_zero")
  assert !encoded.contains("internalFixed")
  assert !encoded.contains("\"note\"")
  assert encoded.contains("\"serviceName\":\"api\"")
  assert encoded.contains("\"svc-port\":8080")
  // Passing a skipped field key on the wire is rejected as unknown.
  let bad_skip: Result[Service, String] = Json.decode("{\"serviceName\":\"api\",\"internal_zero\":5}")
  assert bad_skip.is_err()
  // With note = Some("hi"), `note` IS emitted.
  let with_note = Service { note: Some("hi"), ..expected }
  assert Json.encode(with_note).unwrap().contains("\"note\":\"hi\"")
  assert Json.decode(Json.encode(with_note).unwrap()) == Ok(with_note)
  // Same struct in YAML and TOML!
  let y = Yaml.encode(expected).unwrap()
  assert !y.contains("note:")
  assert !y.contains("internal")
  assert Yaml.decode(y) == Ok(expected)
  let t = Toml.encode(expected).unwrap()
  assert !t.contains("note")
  assert !t.contains("internal")
  assert Toml.decode(t) == Ok(expected)

  // Precedence checks across JSON, TOML, YAML, CSV.
  let ov_j: Result[OverrideRow, String] = Json.decode("{\"uid\":5}")
  assert ov_j == Ok(OverrideRow { id: 5, score: 20 })
  assert Json.encode(ov_j.unwrap()) == Ok("{\"score\":20,\"uid\":5}")
  let ov_t: Result[OverrideRow, String] = Toml.decode("user_id = 5\n")
  assert ov_t == Ok(OverrideRow { id: 5, score: 10 })
  assert Toml.encode(ov_t.unwrap()).unwrap().contains("user_id = 5")
  let ov_y: Result[OverrideRow, String] = Yaml.decode("user_id: 5\n")
  assert ov_y == Ok(OverrideRow { id: 5, score: 10 })
  let ov_c: Result[Array[OverrideRow], String] = Csv.decode("UserID\n5\n")
  assert ov_c == Ok([OverrideRow { id: 5, score: 10 }])
  assert Csv.encode(ov_c.unwrap()) == Ok("UserID,score\r\n5,10\r\n")

  // Generic `@serde(default)` specialization.
  let b1: Result[Boxed[Int], String] = Json.decode("{}")
  assert b1 == Ok(Boxed { item: 0 })
  let b2: Result[Boxed[Inner], String] = Json.decode("{}")
  assert b2 == Ok(Boxed { item: Inner { count: 0, label: "" } })
}
"#)
    .unwrap();
}

#[test]
fn serde_flatten_and_custom_with_and_unknown_fields() {
    run(r#"
struct Meta {
  @serde(rename = "created-at") created_at: Int,
  author: String,
}

struct Envelope {
  id: Int,
  @serde(flatten) meta: Meta,
  @serde(flatten) extra: Map[String, Int],
}

// Custom converter with prefix (`double_encode` / `double_decode`) and explicit `serialize`/`deserialize`.
fn double_encode(n: Int) -> Int { n * 2 }
fn double_decode(n: Int) -> Result[Int, String] {
  if n % 2 != 0 { return Err("expected even number") }
  Ok(n / 2)
}

newtype Positive = Int where self > 0
fn pos_ser(p: Positive) -> Int { p.value() }
fn pos_de(n: Int) -> Result[Positive, String] { Positive.try_from(n) }

struct CustomRec {
  @serde(with = "double") half: Int,
  @serde(serialize = pos_ser, deserialize = pos_de) pos: Positive,
}

@serde(allow_unknown_fields)
struct Open { x: Int }

@serde(deny_unknown_fields)
struct Strict { x: Int }

fn main() {
  let env = Envelope {
    id: 1,
    meta: Meta { created_at: 100, author: "ada" },
    extra: Map.new().insert("k1", 10).insert("k2", 20),
  }
  let j = Json.encode(env).unwrap()
  assert j == "{\"author\":\"ada\",\"created-at\":100,\"id\":1,\"k1\":10,\"k2\":20}"
  assert Json.decode(j) == Ok(env)
  let t = Toml.encode(env).unwrap()
  assert Toml.decode(t) == Ok(env)
  let y = Yaml.encode(env).unwrap()
  assert Yaml.decode(y) == Ok(env)

  // Runtime map key collision with static struct field fails cleanly.
  let collide = Envelope {
    id: 1,
    meta: Meta { created_at: 100, author: "ada" },
    extra: Map.new().insert("id", 99),
  }
  assert Json.encode(collide).is_err()
  assert Toml.encode(collide).is_err()
  assert Yaml.encode(collide).is_err()

  // Custom `with` and `serialize`/`deserialize` including newtype!
  let c = CustomRec { half: 21, pos: Positive.try_from(5).unwrap() }
  assert Json.encode(c) == Ok("{\"half\":42,\"pos\":5}")
  assert Json.decode("{\"half\":42,\"pos\":5}") == Ok(c)
  assert Toml.decode(Toml.encode(c).unwrap()) == Ok(c)
  assert Yaml.decode(Yaml.encode(c).unwrap()) == Ok(c)
  assert Csv.decode(Csv.encode([c]).unwrap()) == Ok([c])
  let bad_even: Result[CustomRec, String] = Json.decode("{\"half\":3,\"pos\":5}")
  assert bad_even.is_err()
  let bad_pos: Result[CustomRec, String] = Json.decode("{\"half\":4,\"pos\":-1}")
  assert bad_pos.is_err()

  // Unknown-field policies across all formats & Json.decode_lenient.
  let o1: Result[Open, String] = Json.decode("{\"x\":1,\"extra\":{\"nested\":[1,2]}}")
  assert o1 == Ok(Open { x: 1 })
  let o2: Result[Open, String] = Toml.decode("x = 1\nextra = 99\n")
  assert o2 == Ok(Open { x: 1 })
  let o3: Result[Open, String] = Yaml.decode("x: 1\nextra: true\n")
  assert o3 == Ok(Open { x: 1 })
  let o4: Result[Array[Open], String] = Csv.decode("x,extra\n1,abc\n")
  assert o4 == Ok([Open { x: 1 }])

  let s1: Result[Strict, String] = Json.decode_lenient("{\"x\":1,\"extra\":2}")
  assert s1.is_err()
}
"#)
    .unwrap();
}

#[test]
fn serde_all_rename_all_cases_and_enum_representations_across_formats() {
    run(r#"
@serde(rename_all = "snake_case")
struct SnakeS { user_id: Int }
@serde(rename_all = "camelCase")
struct CamelS { user_id: Int }
@serde(rename_all = "PascalCase")
struct PascalS { user_id: Int }
@serde(rename_all = "kebab-case")
struct KebabS { user_id: Int }
@serde(rename_all = "SCREAMING_SNAKE_CASE")
struct ScreamS { user_id: Int }

// 1. Unit-as-string enum (with rename_all + variant rename)
@serde(rename_all = "snake_case", unit = "string")
enum SensorKind {
  Voltage,
  SampleRate,
  @serde(rename = "temp_c")
  Temperature,
}

// 2. Mixed external + unit = "string"
@serde(unit = "string")
enum Mixed {
  Empty,
  Pair(Int, String),
}

// 3. Internally tagged enum
struct ClickData { x: Int, y: Int }
@serde(tag = "type", rename_all = "snake_case")
enum UiEvent {
  Ping,
  MouseClick(ClickData),
  @serde(rename = "raw")
  Meta(Map[String, Int]),
}

// 4. Adjacently tagged enum
@serde(tag = "kind", content = "data", rename_all = "kebab-case")
enum Packet {
  Heartbeat,
  Metric(Int),
  Coord(Int, Int),
}

// 5. Untagged enum (declaration order)
@serde(untagged, unit = "string")
enum Flex {
  Blank,
  Num(Int),
  Text(String),
  Two(Int, Int),
}

struct Wrap {
  sensor: SensorKind,
  mixed: Mixed,
  ev: UiEvent,
  pkt: Packet,
  flex: Flex,
}

fn main() {
  assert Json.encode(SnakeS { user_id: 1 }) == Ok("{\"user_id\":1}")
  assert Json.encode(CamelS { user_id: 1 }) == Ok("{\"userId\":1}")
  assert Json.encode(PascalS { user_id: 1 }) == Ok("{\"UserId\":1}")
  assert Json.encode(KebabS { user_id: 1 }) == Ok("{\"user-id\":1}")
  assert Json.encode(ScreamS { user_id: 1 }) == Ok("{\"USER_ID\":1}")

  // Unit-as-string
  assert Json.encode(Voltage) == Ok("\"voltage\"")
  assert Json.encode(SampleRate) == Ok("\"sample_rate\"")
  assert Json.encode(Temperature) == Ok("\"temp_c\"")
  assert Json.decode("\"temp_c\"") == Ok(Temperature)
  let bad_obj: Result[SensorKind, String] = Json.decode("{\"voltage\":[]}")
  assert bad_obj.is_err()

  // Mixed external + unit string
  assert Json.encode(Empty) == Ok("\"Empty\"")
  assert Json.encode(Pair(1, "a")) == Ok("{\"Pair\":[1,\"a\"]}")
  assert Json.decode("\"Empty\"") == Ok(Empty)
  assert Json.decode("{\"Pair\":[1,\"a\"]}") == Ok(Pair(1, "a"))

  // Internal tagging (including tag in middle/end of object!)
  assert Json.encode(Ping) == Ok("{\"type\":\"ping\"}")
  assert Json.encode(MouseClick(ClickData { x: 3, y: 4 })) == Ok("{\"type\":\"mouse_click\",\"x\":3,\"y\":4}")
  let mid: Result[UiEvent, String] = Json.decode("{\"y\":4,\"type\":\"mouse_click\",\"x\":3}")
  assert mid == Ok(MouseClick(ClickData { x: 3, y: 4 }))
  let raw_ev = Meta(Map.new().insert("a", 7))
  assert Json.decode(Json.encode(raw_ev).unwrap()) == Ok(raw_ev)

  // Adjacent tagging (including content before tag!)
  assert Json.encode(Heartbeat) == Ok("{\"kind\":\"heartbeat\"}")
  assert Json.encode(Metric(9)) == Ok("{\"data\":9,\"kind\":\"metric\"}")
  assert Json.encode(Coord(1, 2)) == Ok("{\"data\":[1,2],\"kind\":\"coord\"}")
  let rev_adj: Result[Packet, String] = Json.decode("{\"data\":9,\"kind\":\"metric\"}")
  assert rev_adj == Ok(Metric(9))
  let bad_unit_content: Result[Packet, String] = Json.decode("{\"kind\":\"heartbeat\",\"data\":1}")
  assert bad_unit_content.is_err()

  // Untagged
  assert Json.encode(Blank) == Ok("\"Blank\"")
  assert Json.encode(Num(5)) == Ok("5")
  assert Json.encode(Text("hi")) == Ok("\"hi\"")
  assert Json.encode(Two(1, 2)) == Ok("[1,2]")
  assert Json.decode("\"Blank\"") == Ok(Blank)
  assert Json.decode("5") == Ok(Num(5))
  assert Json.decode("\"hi\"") == Ok(Text("hi"))
  assert Json.decode("[1,2]") == Ok(Two(1, 2))
  let no_match: Result[Flex, String] = Json.decode("true")
  assert no_match.is_err()

  // Round-trip all enum kinds inside a struct across JSON, TOML, and YAML!
  let w = Wrap {
    sensor: Temperature,
    mixed: Pair(2, "ok"),
    ev: MouseClick(ClickData { x: 10, y: 20 }),
    pkt: Coord(3, 4),
    flex: Num(42),
  }
  assert Json.decode(Json.encode(w).unwrap()) == Ok(w)
  assert Toml.decode(Toml.encode(w).unwrap()) == Ok(w)
  assert Yaml.decode(Yaml.encode(w).unwrap()) == Ok(w)
}
"#)
    .unwrap();
}

#[test]
fn serde_quantity_serialization_and_dimension_validation() {
    run(r#"
struct Measurement {
  // Structured / string form (no fixed unit)
  dist: Quantity[F64, Meter],
  // Fixed-unit numeric forms
  @serde(unit = "km") range_km: Quantity[F64, Meter],
  @serde(unit = "ms") latency: Quantity[F64, Second],
  @serde(unit = "°C") temp: Quantity[F64, Kelvin],
  @serde(unit = "Δ°C") delta_t: Quantity[F64, DeltaKelvin],
  @serde(unit = "mV") opt_v: Option[Quantity[F64, Volt]],
}

fn main() {
  let m = Measurement {
    dist: Quantity[F64, Meter](12.5),
    range_km: Quantity[F64, Meter](2500.0),
    latency: Quantity[F64, Second](0.045),
    temp: Quantity[F64, Kelvin](298.15),
    delta_t: Quantity[F64, DeltaKelvin](5.0),
    opt_v: Some(Quantity[F64, Volt](0.25)),
  }
  let j = Json.encode(m).unwrap()
  assert j.contains("\"dist\":{\"unit\":\"m\",\"value\":12.5}")
  assert j.contains("\"range_km\":2.5")
  assert j.contains("\"latency\":45.0")
  assert j.contains("\"temp\":25.0")
  assert j.contains("\"delta_t\":5.0")
  assert j.contains("\"opt_v\":250.0")

  let m2: Measurement = Json.decode(j).unwrap()
  assert (m2.dist.value() - 12.5).abs() < 1e-9
  assert (m2.range_km.value() - 2500.0).abs() < 1e-9
  assert (m2.latency.value() - 0.045).abs() < 1e-9
  assert (m2.temp.value() - 298.15).abs() < 1e-9
  assert (m2.delta_t.value() - 5.0).abs() < 1e-9
  assert (m2.opt_v.unwrap().value() - 0.25).abs() < 1e-9

  // Decode unstructured Quantity from alternate compatible units (object AND string form)!
  let from_km: Result[Quantity[F64, Meter], String] = Json.decode("{\"value\":1.5,\"unit\":\"km\"}")
  assert (from_km.unwrap().value() - 1500.0).abs() < 1e-9
  let from_str: Result[Quantity[F64, Meter], String] = Json.decode("\"250 cm\"")
  assert (from_str.unwrap().value() - 2.5).abs() < 1e-9
  let from_c: Result[Quantity[F64, Kelvin], String] = Json.decode("{\"value\":0.0,\"unit\":\"°C\"}")
  assert (from_c.unwrap().value() - 273.15).abs() < 1e-9
  let from_f: Result[Quantity[F64, Kelvin], String] = Json.decode("\"32 °F\"")
  assert (from_f.unwrap().value() - 273.15).abs() < 1e-9

  // Dimension mismatch errors at runtime!
  let bad_dim: Result[Quantity[F64, Meter], String] = Json.decode("{\"value\":10.0,\"unit\":\"s\"}")
  assert bad_dim.is_err()
  let bad_temp_kind: Result[Quantity[F64, Kelvin], String] = Json.decode("{\"value\":10.0,\"unit\":\"Δ°C\"}")
  assert bad_temp_kind.is_err()
  let bad_unit: Result[Quantity[F64, Meter], String] = Json.decode("\"10 lightyears\"")
  assert bad_unit.is_err()

  // Same Measurement struct across TOML, YAML, AND CSV!
  let t = Toml.encode(m).unwrap()
  let mt: Measurement = Toml.decode(t).unwrap()
  assert (mt.temp.value() - 298.15).abs() < 1e-9
  assert (mt.range_km.value() - 2500.0).abs() < 1e-9

  let y = Yaml.encode(m).unwrap()
  let my: Measurement = Yaml.decode(y).unwrap()
  assert (my.temp.value() - 298.15).abs() < 1e-9

  let c = Csv.encode([m]).unwrap()
  assert c.contains("12.5 m")
  let mc: Array[Measurement] = Csv.decode(c).unwrap()
  assert mc.len() == 1
  assert (mc[0].dist.value() - 12.5).abs() < 1e-9
  assert (mc[0].temp.value() - 298.15).abs() < 1e-9
  assert (mc[0].latency.value() - 0.045).abs() < 1e-9
}
"#)
    .unwrap();
}

#[test]
fn serde_cross_format_equivalence_json_toml_yaml_csv() {
    run(r#"
@serde(rename_all = "snake_case", unit = "string")
enum ChannelKind {
  Voltage,
  @serde(rename = "temp_c")
  Temperature,
}

struct Meta {
  @serde(rename = "site-id") site_id: String,
  batch: Int,
}

fn default_retries() -> Int { 3 }
fn scale_encode(n: Int) -> Int { n * 10 }
fn scale_decode(n: Int) -> Result[Int, String] {
  if n % 10 != 0 { return Err("must be multiple of 10") }
  Ok(n / 10)
}

@serde(rename_all = "camelCase", allow_unknown_fields)
struct SampleRecord {
  @serde(flatten) meta: Meta,
  sensor_kind: ChannelKind,
  @serde(unit = "ms") elapsed: Quantity[F64, Second],
  @serde(unit = "°C") temp: Quantity[F64, Kelvin],
  @serde(default = default_retries) retries: Int,
  @serde(with = "scale") level: Int,
  @serde(skip_if_none) note: Option[String],
  @serde(skip) local_seq: Int,
}

fn main() {
  let row = SampleRecord {
    meta: Meta { site_id: "lab-7", batch: 4 },
    sensor_kind: Temperature,
    elapsed: Quantity[F64, Second](0.25),
    temp: Quantity[F64, Kelvin](298.15),
    retries: 3,
    level: 5,
    note: None,
    local_seq: 0,
  }
  let r_json: SampleRecord = Json.decode(Json.encode(row).unwrap()).unwrap()
  let r_toml: SampleRecord = Toml.decode(Toml.encode(row).unwrap()).unwrap()
  let r_yaml: SampleRecord = Yaml.decode(Yaml.encode(row).unwrap()).unwrap()
  let r_csv: Array[SampleRecord] = Csv.decode(Csv.encode([row]).unwrap()).unwrap()

  assert r_json == row
  assert r_toml == row
  assert r_yaml == row
  assert r_csv == [row]

  // Verify the exact same wire keys and values are emitted across all 4 formats!
  let j = Json.encode(row).unwrap()
  let t = Toml.encode(row).unwrap()
  let y = Yaml.encode(row).unwrap()
  let c = Csv.encode([row]).unwrap()
  for key in ["site-id", "batch", "sensorKind", "elapsed", "temp", "retries", "level"] {
    assert j.contains(key)
    assert t.contains(key)
    assert y.contains(key)
    assert c.contains(key)
  }
  assert !j.contains("localSeq")
  assert !t.contains("localSeq")
  assert !y.contains("localSeq")
  assert !c.contains("localSeq")
  assert !j.contains("note")
  assert !t.contains("note")
  assert !y.contains("note")
}
"#)
    .unwrap();
}

#[test]
fn serde_multi_module_with_and_default_functions() {
    let source = r#"
import my_codec
struct Rec {
  @serde(with = my_codec) v: Int,
  @serde(default = my_codec.fallback) extra: Int,
}
fn main() {
  let r = Rec { v: 7, extra: 42 }
  assert Json.encode(r) == Ok("{\"extra\":42,\"v\":\"7\"}")
  assert Json.decode("{\"v\":\"7\"}") == Ok(r)
  assert Toml.decode("v = \"7\"\n") == Ok(r)
  assert Yaml.decode("v: \"7\"\n") == Ok(r)
  assert Csv.decode("v\n7\n") == Ok([r])
}
"#;
    let mod_src = r#"
pub fn encode(n: Int) -> String { n.to_string() }
pub fn decode(s: String) -> Result[Int, String] { s.parse[Int]() }
pub fn fallback() -> Int { 42 }
"#;
    let program = load(source, |name, _| {
        if name == "my_codec" {
            Ok(mod_src.to_string())
        } else {
            Err(std::io::ErrorKind::NotFound.into())
        }
    })
    .unwrap();
    check(&program).unwrap().run(&mut vec![]).unwrap();
}

#[test]
fn serde_invalid_attributes_are_rejected_at_compile_time() {
    for (source, code) in [
        // Invalid rename_all case
        (
            "@serde(rename_all = \"spongeCase\") struct A { x: Int }",
            "SHK-T011",
        ),
        // Conflicting unknown_fields flags
        (
            "@serde(allow_unknown_fields, deny_unknown_fields) struct A { x: Int }",
            "SHK-T011",
        ),
        // Enum-only option on struct
        ("@serde(tag = \"t\") struct A { x: Int }", "SHK-T011"),
        ("@serde(untagged) struct A { x: Int }", "SHK-T011"),
        ("@serde(unit = \"string\") struct A { x: Int }", "SHK-T011"),
        // Empty / duplicate rename
        ("struct A { @serde(rename = \"\") x: Int }", "SHK-T011"),
        (
            "struct A { @serde(rename = \"y\") x: Int, y: Int }",
            "SHK-T011",
        ),
        (
            "@serde(rename_all = \"camelCase\") struct A { user_id: Int, userId: Int }",
            "SHK-T011",
        ),
        // `@serde(default)` without Default impl
        (
            "struct NoDef { x: Int }\nstruct A { @serde(default) d: NoDef }",
            "SHK-T011",
        ),
        // `@serde(skip)` without Default impl or default = ...
        (
            "struct NoDef { x: Int }\nstruct A { @serde(skip) d: NoDef }",
            "SHK-T011",
        ),
        // `@serde(skip)` combined with rename / flatten / skip_if_none
        (
            "struct A { @serde(skip, rename = \"x\") x: Int }",
            "SHK-T011",
        ),
        (
            "struct B { a: Int }\nstruct A { @serde(skip, flatten) b: B }",
            "SHK-T011",
        ),
        (
            "struct A { @serde(skip, skip_if_none) x: Option[Int] }",
            "SHK-T011",
        ),
        // `@serde(skip_if_none)` on non-Option
        ("struct A { @serde(skip_if_none) x: Int }", "SHK-T011"),
        // Default function errors (missing, wrong arity, wrong return type, impure)
        (
            "struct A { @serde(default = missing_fn) x: Int }",
            "SHK-T011",
        ),
        (
            "fn f(a: Int) -> Int { a }\nstruct A { @serde(default = f) x: Int }",
            "SHK-T011",
        ),
        (
            "fn f() -> String { \"a\" }\nstruct A { @serde(default = f) x: Int }",
            "SHK-T011",
        ),
        (
            "fn f() -> Int effects { Console } { println(1); 1 }\nstruct A { @serde(default = f) x: Int }",
            "SHK-T011",
        ),
        // Flatten errors (non-struct/map, key collision, cycle, multiple maps)
        ("struct A { @serde(flatten) x: Int }", "SHK-T011"),
        ("struct A { @serde(flatten) x: Map[Int, Int] }", "SHK-T011"),
        (
            "struct B { x: Int }\nstruct A { x: Int, @serde(flatten) b: B }",
            "SHK-T011",
        ),
        (
            "struct A { @serde(flatten) a: Map[String, Int], @serde(flatten) b: Map[String, Int] }",
            "SHK-T011",
        ),
        // Custom with / serialize / deserialize errors
        (
            "fn enc(x: Int) -> String { \"\" }\nstruct A { @serde(serialize = enc) x: Int }",
            "SHK-T011",
        ),
        (
            "fn enc(x: Int) -> String { \"\" }\nfn dec(s: Int) -> Int { s }\nstruct A { @serde(serialize = enc, deserialize = dec) x: Int }",
            "SHK-T011",
        ),
        (
            "fn enc(x: Int) -> String effects { Console } { println(x); \"\" }\nfn dec(s: String) -> Int { 0 }\nstruct A { @serde(serialize = enc, deserialize = dec) x: Int }",
            "SHK-T011",
        ),
        // Enum tagging errors
        ("@serde(content = \"c\") enum E { A }", "SHK-T011"),
        (
            "@serde(tag = \"t\", content = \"t\") enum E { A }",
            "SHK-T011",
        ),
        ("@serde(tag = \"\") enum E { A }", "SHK-T011"),
        ("@serde(untagged, tag = \"t\") enum E { A }", "SHK-T011"),
        (
            "@serde(tag = \"t\", unit = \"string\") enum E { A }",
            "SHK-T011",
        ),
        ("@serde(unit = \"bogus\") enum E { A }", "SHK-T011"),
        ("@serde(tag = \"t\") enum E { Bad(Int) }", "SHK-T011"),
        ("@serde(tag = \"t\") enum E { Bad(Int, Int) }", "SHK-T011"),
        (
            "struct S { t: Int }\n@serde(tag = \"t\") enum E { Clash(S) }",
            "SHK-T011",
        ),
        ("enum E { @serde(rename = \"\") A }", "SHK-T011"),
        ("enum E { @serde(rename = \"B\") A, B }", "SHK-T011"),
        // Quantity unit errors (SHK-T010 for unit/dimension mismatch, SHK-T011 for non-Quantity field)
        ("struct A { @serde(unit = \"km\") x: Int }", "SHK-T011"),
        (
            "struct A { @serde(unit = \"s\") d: Quantity[F64, Meter] }",
            "SHK-T010",
        ),
        (
            "struct A { @serde(unit = \"°C\") d: Quantity[F64, DeltaKelvin] }",
            "SHK-T010",
        ),
        (
            "struct A { @serde(unit = \"J/°C\") d: Quantity[F64, Joule / Kelvin] }",
            "SHK-T010",
        ),
        (
            "struct A { @serde(unit = \"bogusunit\") d: Quantity[F64, Meter] }",
            "SHK-T010",
        ),
        // CSV-incompatible serde shapes
        (
            "struct A { @serde(skip) x: Int }\nfn f(xs: Array[A]) -> Result[String, String] { Csv.encode(xs) }",
            "SHK-T011",
        ),
        (
            "struct A { @serde(flatten) m: Map[String, Int] }\nfn f(xs: Array[A]) -> Result[String, String] { Csv.encode(xs) }",
            "SHK-T011",
        ),
        (
            "@serde(tag = \"t\") enum E { A }\nstruct R { e: E }\nfn f(xs: Array[R]) -> Result[String, String] { Csv.encode(xs) }",
            "SHK-T011",
        ),
    ] {
        assert_eq!(run(source).unwrap_err().code, code, "{source}");
    }
}

fn run_linked(entry: &str, modules: &[(&str, &str)]) -> Fallible<String> {
    let program = load(entry, |path, _| {
        modules
            .iter()
            .find(|(name, _)| *name == path)
            .map(|(_, source)| (*source).to_string())
            .ok_or_else(|| std::io::ErrorKind::NotFound.into())
    })?;
    let mut output = vec![];
    check(&program)?.run(&mut output)?;
    Ok(String::from_utf8(output).unwrap())
}

#[test]
fn serde_flatten_and_internal_tag_with_builtin_host_record() {
    // Valid flatten + internal tag referencing built-in Platform must not panic and round-trips cleanly.
    let out = run(r#"
struct HostReport {
  id: Int,
  @serde(flatten)
  plat: Platform,
}

@serde(tag = "type")
enum HostEv {
  Host(Platform),
  Ping,
}

fn main() effects { Console } {
  let raw = "{\"id\":7,\"os\":\"macos\",\"arch\":\"arm64\",\"family\":\"unix\",\"cpu_count\":8}"
  let r: HostReport = Json.decode(raw).unwrap()
  println(r.id)
  println(r.plat.os)
  println(r.plat.cpu_count)
  let ev_raw = "{\"type\":\"Host\",\"os\":\"linux\",\"arch\":\"x86_64\",\"family\":\"unix\",\"cpu_count\":4}"
  let ev: HostEv = Json.decode(ev_raw).unwrap()
  let re = Json.encode(ev).unwrap()
  println(re)
}
"#)
    .unwrap();
    assert_eq!(
        out,
        "7\nmacos\n8\n{\"arch\":\"x86_64\",\"cpu_count\":4,\"family\":\"unix\",\"os\":\"linux\",\"type\":\"Host\"}\n"
    );

    // Colliding field or tag with Platform fields is cleanly rejected with SHK-T011 (no panic).
    assert_eq!(
        run("struct Bad { os: String, @serde(flatten) plat: Platform }")
            .unwrap_err()
            .code,
        "SHK-T011"
    );
    assert_eq!(
        run("@serde(tag = \"os\") enum BadEv { Host(Platform) }")
            .unwrap_err()
            .code,
        "SHK-T011"
    );
}

#[test]
fn serde_quoted_default_enforces_module_privacy_and_string_literals() {
    let secret = r#"
fn private_token() -> Int { 999 }
fn key() -> String { "LEAKED" }
pub fn pub_token() -> Int { 42 }
"#;
    let mid = r#"
import secret
pub fn ping() -> Int { secret.pub_token() }
"#;

    // `::` path in quoted default must NEVER bypass privacy on non-String fields.
    let err = run_linked(
        r#"
import secret
struct S { @serde(default = "secret::private_token") x: Int }
fn main() { let _: Result[S, String] = Json.decode("{}") }
"#,
        &[("secret", secret)],
    )
    .unwrap_err();
    assert_eq!(err.code, "SHK-T011");

    // Transitive (non-imported) module path must NEVER resolve.
    let err = run_linked(
        r#"
import mid
struct S { @serde(default = "secret.private_token") x: Int }
fn main() { let _: Result[S, String] = Json.decode("{}") }
"#,
        &[("mid", mid), ("secret", secret)],
    )
    .unwrap_err();
    assert_eq!(err.code, "SHK-T011");

    // Internal `@::` entry prefix must NEVER resolve.
    let err = run_linked(
        r#"
import secret
fn private_main_fn() -> Int { 77 }
struct S { @serde(default = "@::private_main_fn") x: Int }
fn main() { let _: Result[S, String] = Json.decode("{}") }
"#,
        &[("secret", secret)],
    )
    .unwrap_err();
    assert_eq!(err.code, "SHK-T011");

    // Direct private item in imported module on non-String field reports SHK-N004.
    let err = run_linked(
        r#"
import secret
struct S { @serde(default = "secret.private_token") x: Int }
fn main() { let _: Result[S, String] = Json.decode("{}") }
"#,
        &[("secret", secret)],
    )
    .unwrap_err();
    assert_eq!(err.code, "SHK-N004");

    // On a String field, `"secret.key"` and `"secret::key"` decode as literal strings
    // without a false-positive SHK-N004 and without calling the private function.
    let out = run_linked(
        r#"
import secret
struct Config {
  @serde(default = "secret.key")
  a: String,
  @serde(default = "secret::key")
  b: String,
  @serde(default = "secret.pub_token")
  c: Int,
}
fn main() effects { Console } {
  let cfg: Config = Json.decode("{}").unwrap()
  println(cfg.a)
  println(cfg.b)
  println(cfg.c)
}
"#,
        &[("secret", secret)],
    )
    .unwrap();
    assert_eq!(out, "secret.key\nsecret::key\n42\n");
}

#[test]
fn serde_json_encode_enforces_cumulative_byte_limit() {
    // Flattened Map[String, String] exceeding 16 MiB (ADR 0221; 4 MiB
    // before) fails fast with size-limit error.
    let out = run(r#"
struct Bag {
  @serde(flatten)
  extra: Map[String, String],
}

@serde(tag = "kind")
enum TaggedBag {
  Items(Map[String, String]),
}

fn big_chunk() -> String {
  let mut s = "0123456789abcdef"
  let mut i = 0
  while i < 14 {
    s = s + s
    i = i + 1
  }
  s
}

fn main() effects { Console } {
  let chunk = big_chunk()
  let mut m: Map[String, String] = Map.new()
  let mut i = 0
  while i < 70 {
    m = m.insert("k" + i.to_string(), chunk)
    i = i + 1
  }
  match Json.encode(Bag { extra: m }) {
    Ok(_) => println("unexpected_ok"),
    Err(e) => println(e),
  }
  match Json.encode(TaggedBag.Items(m)) {
    Ok(_) => println("unexpected_ok"),
    Err(e) => println(e),
  }
}
"#)
    .unwrap();
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines.len(), 2);
    assert!(lines[0].contains("16 MiB"), "got: {}", lines[0]);
    assert!(lines[1].contains("16 MiB"), "got: {}", lines[1]);
}

#[test]
fn serde_custom_codec_option_skip_if_none_roundtrip_all_formats() {
    let out = run(r#"
fn enc_note(v: Option[Int]) -> String {
  match v {
    None => "",
    Some(n) => "n:" + n.to_string(),
  }
}

fn dec_note(s: String) -> Result[Option[Int], String] {
  if s == "" {
    Ok(None)
  } else if s == "n:7" {
    Ok(Some(7))
  } else {
    Err("bad note: " + s)
  }
}

struct Item {
  id: Int,
  @serde(skip_if_none, serialize = enc_note, deserialize = dec_note)
  note: Option[Int],
}

fn show(x: Item) -> String {
  let n = match x.note {
    None => "none",
    Some(v) => v.to_string(),
  }
  x.id.to_string() + ":" + n
}

fn main() effects { Console } {
  let a = Item { id: 1, note: None }
  let b = Item { id: 2, note: Some(7) }

  // JSON
  let ja = Json.encode(a).unwrap()
  let jb = Json.encode(b).unwrap()
  println(ja)
  println(jb)
  let ja_rt: Item = Json.decode(ja).unwrap()
  let jb_rt: Item = Json.decode(jb).unwrap()
  println(show(ja_rt) + "|" + show(jb_rt))

  // TOML
  let ta = Toml.encode(a).unwrap()
  let tb = Toml.encode(b).unwrap()
  let ta_rt: Item = Toml.decode(ta).unwrap()
  let tb_rt: Item = Toml.decode(tb).unwrap()
  println(show(ta_rt) + "|" + show(tb_rt))

  // YAML
  let ya = Yaml.encode(a).unwrap()
  let yb = Yaml.encode(b).unwrap()
  let ya_rt: Item = Yaml.decode(ya).unwrap()
  let yb_rt: Item = Yaml.decode(yb).unwrap()
  println(show(ya_rt) + "|" + show(yb_rt))

  // CSV (both full table and omitted optional column)
  let csv_text = Csv.encode([a, b]).unwrap()
  let rows: Array[Item] = Csv.decode(csv_text).unwrap()
  println(show(rows[0]) + "|" + show(rows[1]))
  let omitted: Array[Item] = Csv.decode("id\n10\n").unwrap()
  println(show(omitted[0]))
}
"#)
    .unwrap();
    assert_eq!(
        out,
        "{\"id\":1}\n{\"id\":2,\"note\":\"n:7\"}\n1:none|2:7\n1:none|2:7\n1:none|2:7\n1:none|2:7\n10:none\n"
    );
}

#[test]
fn serde_rejects_nested_generic_flattened_maps_and_csv_collisions() {
    // Two flattened maps hidden inside generic wrapper structs must be rejected with SHK-T011.
    let err = run(r#"
struct Wrap[T] { @serde(flatten) inner: T }
struct HasMap { @serde(flatten) m: Map[String, Int] }
struct Outer {
  @serde(flatten) a: Wrap[HasMap],
  @serde(flatten) b: Wrap[HasMap],
}
fn main() {
  let _: Result[Outer, String] = Json.decode("{}")
}
"#)
    .unwrap_err();
    assert_eq!(err.code, "SHK-T011");

    // Generic flatten CSV column collision must be rejected with SHK-T011.
    let err = run(r#"
struct Inner { @csv("k") y: Int }
struct Wrap[T] {
  @csv("k") x: Int,
  @serde(flatten) inner: T,
}
fn f(xs: Array[Wrap[Inner]]) -> Result[String, String] {
  Csv.encode(xs)
}
"#)
    .unwrap_err();
    assert_eq!(err.code, "SHK-T011");
}

#[test]
fn serde_default_and_skip_on_quantity_containers() {
    let out = run(r#"
struct Telemetry {
  @serde(default)
  samples: Array[Quantity[F64, Meter]],
  @serde(default)
  peak: Option[Quantity[F64, Kelvin]],
  @serde(default)
  by_name: Map[String, Quantity[F64, Second]],
  @serde(skip)
  skipped_q: Array[Quantity[F64, Volt]],
}

struct Boxed[T] {
  @serde(default)
  items: T,
}

fn main() effects { Console } {
  let t: Telemetry = Json.decode("{}").unwrap()
  println(t.samples.len())
  println(match t.peak { None => "none", Some(_) => "some" })
  println(t.by_name.len())
  println(t.skipped_q.len())

  let b: Boxed[Array[Quantity[F64, Meter]]] = Json.decode("{}").unwrap()
  println(b.items.len())
}
"#)
    .unwrap();
    assert_eq!(out, "0\nnone\n0\n0\n0\n");
}

#[test]
fn serde_rejects_empty_with_in_linked_program() {
    let err = run_linked(
        r#"
import helper
fn _encode(x: Int) -> Int { x }
fn _decode(x: Int) -> Int { x }
struct Bad { @serde(with = "") x: Int }
fn main() { let _: Result[Bad, String] = Json.decode("{}") }
"#,
        &[("helper", "pub fn ok() -> Int { 1 }")],
    )
    .unwrap_err();
    assert_eq!(err.code, "SHK-T011");
}

#[test]
fn db_query_rejects_serde_skip_and_flatten_rows() {
    let skip_src = r#"
struct Row {
  @serde(skip)
  id: Int,
  name: String,
}
async fn f() -> Result[Array[Row], String] effects { Async, Database } {
  await Db.query("a", "b", ())
}
fn main() {}
"#;
    let err = run(skip_src).unwrap_err();
    assert_eq!(err.code, "SHK-T011", "{err:?}");

    let flat_src = r#"
struct Inner { x: Int }
struct Row {
  @serde(flatten)
  inner: Inner,
}
async fn f() -> Result[Array[Row], String] effects { Async, Database } {
  await Db.query("a", "b", ())
}
fn main() {}
"#;
    let err = run(flat_src).unwrap_err();
    assert_eq!(err.code, "SHK-T011", "{err:?}");
}

#[test]
fn data_errors_name_what_was_found_and_the_fix() {
    // YAML reads a plain scalar in a String field as its text (issue #220,
    // ADR 0144; before, `no` failed as a boolean). Fixed-width integers name
    // the replacement type (issue #192).
    let out = run(r#"
struct Person { name: String }
fn main() effects { Console } {
  let a: Result[Person, String] = Yaml.decode("name: no\n")
  println(a)
  let b: Result[Person, String] = Yaml.decode("name: 1.50\n")
  println(b)
  let c: Result[Person, String] = Yaml.decode("name: \"no\"\n")
  println(c)
  let d: Result[Person, String] = Yaml.decode("name: [1]\n")
  println(d.is_err())
}
"#)
    .unwrap();
    assert_eq!(
        out,
        "Ok(Person { name: \"no\" })\n\
         Ok(Person { name: \"1.50\" })\n\
         Ok(Person { name: \"no\" })\n\
         true\n"
    );
    let err = run("struct Row { n: U64 }\nfn f() -> Result[Row, String] { Json.decode(\"{}\") }\nfn main() {}")
        .unwrap_err();
    assert_eq!(err.code, "SHK-T011");
    assert!(
        err.message.contains(
            "unsupported data type U64; declare the field as Int and convert with to_int()"
        ),
        "{}",
        err.message
    );
}

#[test]
fn async_generic_functions_support_codec_default_parse_and_operator_bounds() {
    let program = r#"
struct Item { id: Int, name: String }

async fn decode_async[T: Codec](raw: String) -> Result[T, String] effects { Async } {
  Json.decode(raw)
}

async fn roundtrip_async[T: Codec](x: T) -> Result[T, String] effects { Async } {
  let encoded = Json.encode(x)?
  await decode_async[T](encoded)
}

async fn default_async[T: Default]() -> T effects { Async } {
  T.default()
}

async fn parse_async[T: Parse[Error = String]](s: String) -> Result[T, String] effects { Async } {
  s.parse[T]()
}

async fn add_async[T: Add[Output = T]](a: T, b: T) -> T effects { Async } {
  a + b
}

async fn double_async[T: Add[Output = T]](x: T) -> T effects { Async } {
  x + x
}

fn encode_in_sync_closure[T: Codec](xs: Array[T]) -> Array[Result[String, String]] {
  xs.iter().map(fn(x: T) { Json.encode(x) }).collect()
}

async fn encode_in_async_closure[T: Codec + Send + Sync](xs: Array[T]) -> Array[Result[String, String]] effects { Async } {
  await Task.all(xs, 2, async fn(x) effects { Async } { Json.encode(x) })
}

async fn main() -> Result[Unit, String] effects { Async, Console } {
  let one: Item = await decode_async("{\"id\":1,\"name\":\"a\"}")?
  let two = await roundtrip_async(Item { id: 2, name: "b" })?
  let joined = await Task.join(
    decode_async[Item]("{\"id\":3,\"name\":\"c\"}"),
    decode_async[Item]("{\"id\":4,\"name\":\"d\"}")
  )
  let mapped = await Task.all(
    ["{\"id\":5,\"name\":\"e\"}", "{\"id\":6,\"name\":\"f\"}"],
    2,
    fn(s) { decode_async[Item](s) }
  )
  let zero: Int = await default_async()
  let parsed: Int = await parse_async("42")?
  let sum = await add_async(10, 32)
  let doubled = await Task.all([1, 2], 2, double_async)
  let sync_enc = encode_in_sync_closure([1, 2])
  let async_enc = await encode_in_async_closure([Item { id: 7, name: "g" }])
  println((one.id, two.name, joined[0]?.id, joined[1]?.name, mapped[0]?.id, mapped[1]?.name, zero, parsed, sum, doubled, sync_enc, async_enc))
  Ok(())
}
"#;
    assert_eq!(
        run(program).unwrap(),
        "(1, \"b\", 3, \"d\", 5, \"f\", 0, 42, 42, [2, 4], [Ok(\"1\"), Ok(\"2\")], [Ok(\"{\\\"id\\\":7,\\\"name\\\":\\\"g\\\"}\")])\n"
    );

    // Passing a witnessed async function directly as a bare callback (without
    // wrapping in a closure) is rejected cleanly with SHK-T007, and the hint
    // reflects the function's actual parameters and effects.
    let err = run(r#"
struct Item { id: Int }
async fn decode_async[T: Codec](raw: String) -> Result[T, String] effects { Async, Console } {
  println(raw)
  Json.decode(raw)
}
async fn main() effects { Async, Console } {
  let _xs: Array[Result[Item, String]] = await Task.all(["{\"id\":1}"], 1, decode_async)
}
"#)
    .unwrap_err();
    assert_eq!(err.code, "SHK-T007");
    assert!(
        err.message
            .contains("async fn(raw) effects { Async, Console } { await decode_async(raw) }"),
        "{}",
        err.message
    );
}

/// Generic conversions of #1099, with a private record of their own.
const CODEC_LIB: &str = r#"
pub struct Page[T] { items: Array[T], total: Int }
pub fn first[T](p: Page[T]) -> Option[T] { p.items.get(0) }
pub fn parse[T: Codec](s: String) -> Result[T, String] { Json.decode(s) }
pub fn encode[T: Codec](x: T) -> Result[String, String] { Json.encode(x) }
pub fn toml[T: Codec](x: T) -> Result[T, String] { Toml.decode(Toml.encode(x)?) }
pub fn yaml[T: Codec](x: T) -> Result[T, String] { Yaml.decode(Yaml.encode(x)?) }
pub fn page[T: Codec](s: String) -> Result[Page[T], String] { parse[Page[T]](s) }
pub fn count[T: Codec](x: T) -> Int { 1 }
pub async fn later[T: Codec](s: String) -> Result[T, String] effects { Async } { Json.decode(s) }
pub struct Holder[T: Codec] { pub value: T }
"#;
const CODEC_HOP: &str = r#"
import lib
struct Wrap[T] { inner: T }
pub fn page[T: Codec](s: String) -> Result[lib.Page[T], String] { lib.page[T](s) }
pub fn wrapped[T: Codec](s: String) -> Result[T, String] {
  let w = lib.parse[Wrap[T]](s)?
  Ok(w.inner)
}
"#;
const CODEC_OTHER: &str = r#"
pub struct Hidden { secret: Int }
pub fn hidden() -> Hidden { Hidden { secret: 1 } }
pub struct Outer { pub inner: Hidden }
pub enum Choice { One(Hidden), Two }
"#;

/// Run `user` as an imported module: the entry is file 0, which a bound
/// check without a place used to stand for.
fn run_codec_user(user: &str) -> Fallible<String> {
    let program = load(
        "import user\nasync fn main() effects { Console, Async } { await user.start() }",
        |path, _| {
            Ok(match path {
                "user" => user,
                "lib" => CODEC_LIB,
                "hop" => CODEC_HOP,
                "other" => CODEC_OTHER,
                _ => return Err(std::io::ErrorKind::NotFound.into()),
            }
            .into())
        },
    )?;
    let mut output = vec![];
    check(&program)?.run(&mut output)?;
    Ok(String::from_utf8(output).unwrap())
}

// #1099: the module that names the type sees its fields, wherever the
// function that converts it lives.
#[test]
fn codec_bounds_accept_private_fields_of_the_calling_module() {
    for row in [
        "struct Row { id: Int }",
        "pub struct Row { id: Int }",
        "struct Row { pub id: Int }",
        "pub struct Row { pub id: Int }",
    ] {
        let user = format!(
            r#"import lib
import hop
{row}
struct Nested {{ row: Row, more: Option[Row] }}
enum Pick {{ One(Row), Two }}
fn apply(f: fn(String) -> Result[Row, String]) -> Int {{ f("{{\"id\":5}}").unwrap().id }}
pub async fn start() effects {{ Console, Async }} {{
  println(lib.parse[Row]("{{\"id\":1}}").unwrap().id)
  println(lib.encode(Row {{ id: 2 }}))
  println(lib.toml(Row {{ id: 3 }}).unwrap().id)
  println(lib.yaml(Row {{ id: 4 }}).unwrap().id)
  println(apply(lib.parse))
  let value: fn(String) -> Result[Row, String] = lib.parse
  println(value("{{\"id\":6}}").unwrap().id)
  println(["{{\"id\":7}}"].iter().map(fn(s: String) {{ lib.parse[Row](s).unwrap().id }}).collect())
  let later: Result[Row, String] = await lib.later("{{\"id\":8}}")
  println(later.unwrap().id)
  let page = lib.page[Row]("{{\"items\":[{{\"id\":9}}],\"total\":1}}").unwrap()
  println(lib.first(page).unwrap().id)
  let far = hop.page[Row]("{{\"items\":[{{\"id\":10}}],\"total\":1}}").unwrap()
  println(lib.first(far).unwrap().id)
  println(hop.wrapped[Row]("{{\"inner\":{{\"id\":11}}}}").unwrap().id)
  println(lib.encode(Nested {{ row: Row {{ id: 12 }}, more: None }}))
  println(lib.encode([(Row {{ id: 13 }}, Pick.One(Row {{ id: 14 }}))]))
  let held = lib.Holder {{ value: Row {{ id: 15 }} }}
  println(held.value.id)
}}"#
        );
        assert_eq!(
            run_codec_user(&user).unwrap(),
            "1\nOk(\"{\\\"id\\\":2}\")\n3\n4\n5\n6\n[7]\n8\n9\n10\n11\nOk(\"{\\\"more\\\":null,\\\"row\\\":{\\\"id\\\":12}}\")\nOk(\"[[{\\\"id\\\":13},{\\\"One\\\":[{\\\"id\\\":14}]}]]\")\n15\n",
            "{row}"
        );
    }
}

// #1099: a generic conversion is no way around the privacy that a direct
// conversion keeps. The diagnostic is at the code that names the type.
#[test]
fn codec_bounds_reject_private_fields_of_other_modules() {
    let failure = |body: &str| -> (Diagnostic, String) {
        let user = format!(
            "import lib\nimport hop\nimport other\nstruct Mine {{ inner: other.Hidden }}\nfn forward[T: Codec](s: String) -> Bool {{ lib.parse[T](s).is_ok() }}\npub async fn start() effects {{ Console, Async }} {{ {body} }}"
        );
        let d = run_codec_user(&user).expect_err(body);
        let at = user[d.span.start..d.span.end].to_owned();
        (d, at)
    };
    for body in [
        "let r: Result[other.Hidden, String] = Json.decode(\"{}\")\nprintln(r.is_ok())",
        "println(Json.encode(other.hidden()).is_ok())",
        "println(Yaml.encode([other.hidden()]).is_ok())",
        "let r: Result[lib.Page[Int], String] = Json.decode(\"{}\")\nprintln(r.is_ok())",
    ] {
        assert_eq!(failure(body).0.code, "SHK-N004", "{body}");
    }
    for (body, at, field) in [
        (
            "println(lib.parse[other.Hidden](\"{}\").is_ok())",
            "lib.parse",
            "secret",
        ),
        (
            "println(lib.encode(other.hidden()).is_ok())",
            "lib.encode",
            "secret",
        ),
        (
            "println(lib.encode([Some(other.hidden())]).is_ok())",
            "lib.encode",
            "secret",
        ),
        (
            "println(lib.encode((1, other.hidden())).is_ok())",
            "lib.encode",
            "secret",
        ),
        (
            "println(lib.encode(Mine { inner: other.hidden() }).is_ok())",
            "lib.encode",
            "secret",
        ),
        (
            "println(lib.parse[other.Outer](\"{}\").is_ok())",
            "lib.parse",
            "secret",
        ),
        (
            "println(lib.parse[other.Choice](\"{}\").is_ok())",
            "lib.parse",
            "secret",
        ),
        (
            "println(hop.page[other.Hidden](\"{}\").is_ok())",
            "hop.page",
            "secret",
        ),
        (
            "println(forward[other.Hidden](\"{}\"))",
            "forward",
            "secret",
        ),
        ("println(lib.count(other.hidden()))", "lib.count", "secret"),
        (
            "println(lib.parse[lib.Page[Int]](\"{}\").is_ok())",
            "lib.parse",
            "items",
        ),
        (
            "println([\"{}\"].iter().map(fn(s: String) { lib.parse[other.Hidden](s).is_ok() }).collect())",
            "lib.parse",
            "secret",
        ),
        (
            "let f: fn(String) -> Result[other.Hidden, String] = lib.parse\nprintln(f(\"{}\").is_ok())",
            "lib.parse",
            "secret",
        ),
        (
            "let r: Result[other.Hidden, String] = await lib.later(\"{}\")\nprintln(r.is_ok())",
            "lib.later",
            "secret",
        ),
        (
            "let h = lib.Holder { value: other.hidden() }\nprintln(1)",
            "lib.Holder",
            "secret",
        ),
    ] {
        let (d, found) = failure(body);
        assert_eq!(
            (d.code, found.as_str()),
            ("SHK-T007", at),
            "{body}: {}",
            d.message
        );
        assert!(
            d.message.contains("does not implement Codec here")
                && d.message.contains(&format!("field '{field}' is private")),
            "{body}: {}",
            d.message
        );
    }
    // A generic function that is never called answers for the types it names.
    let uncalled = "import lib\nimport other\npub fn f[T: Codec](s: String) -> Result[(T, other.Hidden), String] { lib.parse(s) }\npub async fn start() effects { Async } {}";
    let d = run_codec_user(uncalled).unwrap_err();
    assert_eq!(d.code, "SHK-T007", "{}", d.message);
    assert!(d.message.contains("'secret'"), "{}", d.message);
}

// #1099: a `pub(pkg)` field is visible to the modules of its package only.
#[test]
fn codec_bounds_follow_package_visibility() {
    let run = |own: bool| {
        // The entry (package 0) imports `lib` of package 1 and names a record
        // whose field is `pub(pkg)` in its own package or in package 1.
        let source = "import dep\nimport rows\nfn main() { assert dep.parse[rows.Row](\"{\\\"id\\\":1}\").is_ok() }";
        let program = load_package(
            source,
            |_, path| (usize::from(path == "dep" || !own), path.into()),
            |_, path, _| {
                Ok(match path {
                    "dep" => CODEC_LIB,
                    _ => "pub struct Row { pub(pkg) id: Int }",
                }
                .into())
            },
        )
        .unwrap();
        check(&program)?.run(&mut vec![])
    };
    run(true).unwrap();
    let d = run(false).unwrap_err();
    assert_eq!(d.code, "SHK-T007");
    assert!(d.message.contains("field 'id' is private"), "{}", d.message);
}

// #1099: an implementation with a `Codec` bound of its own converts the
// arguments of its type, so a witness that selects it names them as well.
#[test]
fn codec_bounds_of_implementations_keep_field_privacy() {
    let lib = r#"
pub struct Wrap[T] { pub v: Option[T] }
impl[T: Codec] Default for Wrap[T] {
  fn default() -> Wrap[T] {
    let r: Result[T, String] = Json.decode("{\"secret\":7}")
    Wrap { v: r.ok() }
  }
}
impl[T: Codec] From[String] for Wrap[T] {
  fn from(s: String) -> Wrap[T] {
    let r: Result[T, String] = Json.decode(s)
    Wrap { v: r.ok() }
  }
}
pub struct Tag[T] { pub v: Option[T] }
impl[T] Default for Tag[T] { fn default() -> Tag[T] { Tag { v: None } } }
impl[T: Codec] Display for Tag[T] { fn to_string(self: Self) -> String { "tag" } }
pub fn make[T: Default]() -> T { T.default() }
pub fn hop[T: Default]() -> T { make[T]() }
pub fn conv[T: From[String]](s: String) -> T { T.from(s) }
"#;
    let run = |ty: &str, body: &str| {
        let user = format!(
            "import lib\nimport other\nstruct Mine {{ secret: Int }}\npub fn some() -> Bool {{\n  let w: {ty} = {body}\n  w.v.is_some()\n}}"
        );
        let program = load(
            "import user\nfn main() effects { Console } { println(user.some()) }",
            |path, _| {
                Ok(match path {
                    "user" => user.clone(),
                    "lib" => lib.into(),
                    _ => CODEC_OTHER.into(),
                })
            },
        )
        .unwrap();
        let mut output = vec![];
        check(&program)?.run(&mut output)?;
        Ok::<_, Diagnostic>(String::from_utf8(output).unwrap())
    };
    for body in [
        "lib.Wrap.default()",
        "lib.make()",
        "lib.hop()",
        "lib.conv(\"{\\\"secret\\\":7}\")",
        "\"{\\\"secret\\\":7}\".into()",
    ] {
        assert_eq!(run("lib.Wrap[Mine]", body).unwrap(), "true\n", "{body}");
        let d = run("lib.Wrap[other.Hidden]", body).unwrap_err();
        assert_eq!(d.code, "SHK-T007", "{body}: {}", d.message);
        assert!(d.message.contains("'secret' is private"), "{}", d.message);
    }
    // The bound of an implementation that the witness does not select.
    assert_eq!(
        run("lib.Tag[other.Hidden]", "lib.make()").unwrap(),
        "false\n"
    );
}

/// `W[T]` converts `T` by default, and `B[T]` builds its field by default.
const CODEC_CHAIN: &str = r#"
struct W[T] { v: T }
impl[T: Codec] Default for W[T] {
  fn default() -> W[T] {
    let r: Result[T, String] = Json.decode("{\"secret\":7}")
    W { v: r.unwrap() }
  }
}
struct B[T] { v: T }
impl[T: Default] From[Int] for B[T] {
  fn from(_: Int) -> B[T] { B { v: T.default() } }
}
trait Build { fn build() -> Self }
struct C[T] { v: T }
impl[T: Default] Build for C[T] {
  fn build() -> C[T] { C { v: T.default() } }
}
struct D[T] { v: T }
impl[T: Build] Default for D[T] {
  fn default() -> D[T] { D { v: T.build() } }
}
fn build[T: Build]() -> T { T.build() }
fn from_int[T: From[Int]]() -> T { T.from(0) }
fn make[T: Default]() -> T { T.default() }
struct Mine { secret: Int }
"#;

/// Run `body` with `CODEC_CHAIN`, both as the entry and as an imported
/// module, which must agree.
fn run_codec_chain(items: &str, body: &str) -> Fallible<String> {
    let run = |entry: bool| {
        let source = format!(
            "import other\n{CODEC_CHAIN}{items}\n{}fn {}() effects {{ Console }} {{\n{body}\n}}",
            if entry { "" } else { "pub " },
            if entry { "main" } else { "start" }
        );
        let program = load(
            if entry {
                &source
            } else {
                "import user\nfn main() effects { Console } { user.start() }"
            },
            |path, _| {
                Ok(match path {
                    "user" => source.clone(),
                    _ => format!("{CODEC_OTHER}pub fn read(h: Hidden) -> Int {{ h.secret }}\n"),
                })
            },
        )?;
        let mut output = vec![];
        check(&program)?.run(&mut output)?;
        Ok::<_, Diagnostic>(String::from_utf8(output).unwrap())
    };
    let (entry, module) = (run(true), run(false));
    match (&entry, &module) {
        (Ok(a), Ok(b)) => assert_eq!(a, b, "{body}"),
        (Err(a), Err(b)) => assert_eq!((a.code, &a.message), (b.code, &b.message), "{body}"),
        _ => panic!("{body}: {entry:?} but {module:?}"),
    }
    entry
}

fn assert_hidden_codec(result: Fallible<String>, context: &str) {
    let d = result.expect_err(context);
    assert_eq!(d.code, "SHK-T007", "{context}: {}", d.message);
    assert_eq!(
        d.message,
        "other.Hidden does not implement Codec here: field 'secret' is private (ADR 0204)",
        "{context}"
    );
}

// #1099: a bound reaches `Codec` through the bounds of each implementation
// it selects, not through its own name in every type argument.
#[test]
fn codec_bounds_follow_the_bounds_of_selected_implementations() {
    for (ty, value, path) in [
        ("B[W[X]]", "from_int()", "b.v.v"),
        ("C[W[X]]", "build()", "b.v.v"),
        ("D[C[W[X]]]", "make()", "b.v.v.v"),
        ("B[D[C[W[X]]]]", "from_int()", "b.v.v.v.v"),
        ("B[W[X]]", "B.from(0)", "b.v.v"),
        ("B[W[X]]", "0.into()", "b.v.v"),
        ("D[C[W[X]]]", "D.default()", "b.v.v.v"),
    ] {
        let body = |x: &str, read: String| {
            format!("let b: {} = {value}\nprintln({read})", ty.replace('X', x))
        };
        assert_eq!(
            run_codec_chain("", &body("Mine", format!("{path}.secret"))).unwrap(),
            "7\n",
            "{ty} {value}"
        );
        assert_hidden_codec(
            run_codec_chain("", &body("other.Hidden", format!("other.read({path})"))),
            &format!("{ty} {value}"),
        );
    }
    // A tuple builds the default of each element.
    for value in ["make()", "Err(1).unwrap_or_default()"] {
        let body = format!("let t: (Int, W[other.Hidden]) = {value}\nprintln(t.0)");
        assert_hidden_codec(run_codec_chain("", &body), &body);
    }
}

// The defaults of `Option`, `Array`, `Map` and `Set` build no element.
#[test]
fn codec_bounds_skip_elements_that_no_implementation_builds() {
    for (ty, empty) in [
        ("Option[W[other.Hidden]]", "x.is_none()"),
        ("Array[W[other.Hidden]]", "x.is_empty()"),
        ("Map[String, W[other.Hidden]]", "x.is_empty()"),
        ("(Int, Option[W[other.Hidden]])", "x.1.is_none()"),
        ("B[Option[W[other.Hidden]]]", "x.v.is_none()"),
    ] {
        let make = if ty.starts_with('B') {
            "from_int"
        } else {
            "make"
        };
        let body = format!("let x: {ty} = {make}()\nprintln({empty})");
        assert_eq!(run_codec_chain("", &body).unwrap(), "true\n", "{ty}");
    }
}

// An update keeps the type of its base, so it names no type.
#[test]
fn codec_bounds_of_records_hold_for_updates() {
    let holder = r#"struct Holder[T: Codec] {
  @serde(skip) v: Option[T],
  count: Int
}
fn bump(x: Holder[other.Hidden]) -> Holder[other.Hidden] {
  Holder { count: 1, ..x }
}"#;
    assert_eq!(
        run_codec_chain(
            holder,
            "let r: Result[Holder[other.Hidden], String] = Json.decode(\"{\\\"count\\\":0}\")\nprintln(bump(r.unwrap()).count)"
        )
        .unwrap(),
        "1\n"
    );
    // A literal names it.
    assert_hidden_codec(
        run_codec_chain(
            holder,
            "let h: Holder[other.Hidden] = Holder { v: None, count: 1 }\nprintln(h.count)",
        ),
        "literal",
    );
}

// Decoding builds the default of a skipped or missing field on its own.
#[test]
fn codec_bounds_reach_the_serde_defaults_of_fields() {
    for attribute in ["@serde(skip)", "@serde(skip, default)"] {
        let plain = |x: &str| format!("struct S {{ {attribute} w: W[{x}], n: Int }}");
        let generic = format!("struct S[T] {{ {attribute} w: W[T], n: Int }}");
        // The shapes of the program do not include types that only such a
        // default converts, so `make` asks for this one.
        let decode = |ty: &str, read: &str| {
            format!(
                "let own: W[Mine] = make()\nlet r: Result[{ty}, String] = Json.decode(\"{{\\\"n\\\":1}}\")\nprintln({read})"
            )
        };
        assert_eq!(
            run_codec_chain(&plain("Mine"), &decode("S", "r.unwrap().w.v.secret")).unwrap(),
            "7\n",
            "{attribute}"
        );
        assert_eq!(
            run_codec_chain(&generic, &decode("S[Mine]", "r.unwrap().w.v.secret")).unwrap(),
            "7\n",
            "{attribute}"
        );
        let read = "other.read(r.unwrap().w.v)";
        assert_hidden_codec(
            run_codec_chain(&plain("other.Hidden"), &decode("S", read)),
            attribute,
        );
        assert_hidden_codec(
            run_codec_chain(&generic, &decode("S[other.Hidden]", read)),
            attribute,
        );
    }
}
