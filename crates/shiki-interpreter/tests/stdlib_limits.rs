//! The standard library's input limits of ADR 0221: 16 MiB of JSON or CSV
//! text with at most 1,048,576 values or cells, 16 MiB per std.bytes call and
//! arrays of 2^24 elements from `Array.filled` and `Array.from_fn`.
use shiki_interpreter::check;
use shiki_syntax::{Fallible, load};
use std::io::ErrorKind;

fn run(source: &str) -> Fallible<String> {
    let program = load(source, |_, _| Err(ErrorKind::NotFound.into()))?;
    let mut output = vec![];
    check(&program)?.run(&mut output)?;
    Ok(String::from_utf8(output).unwrap())
}

#[test]
fn parse_json_reads_documents_as_large_as_the_typed_codec() {
    let out = run(r#"
import std.serde

// A list of `n` objects, about 50 bytes each.
fn document(n: Int) -> String {
  let mut parts: Array[String] = []
  for i in 0..<n {
    parts = parts.push("{\"id\":" + i.to_string() + ",\"name\":\"item\",\"tags\":[1.5,true,null]}")
  }
  "[" + parts.join(",") + "]"
}

fn main() effects { Console } {
  // 1.5 MB: past the old 256 KiB limit of the Shiki reader.
  let text = document(30000)
  println(text.byte_len() > 1000000)
  let v = serde.parse_json(text).unwrap()
  println(serde.get_path(v, "/29999/id"))
  println(serde.get_path(v, "/7/tags"))
  // The values of a document count against the codec's limit.
  let many = "[" + "0,".repeat(524287) + "0]"
  println(serde.parse_json(many).is_ok())
  println(serde.parse_json("[" + "[" + "0,".repeat(524287) + "0]," + "[" + "0,".repeat(524287) + "0]]"))
  let mut huge = "\""
  for _ in 0..<16 { huge = huge + "x".repeat(1048576) }
  println(serde.parse_json(huge + "\""))
  // A value is the same as one built from the constructors.
  println(serde.parse_json("{\"a\":[1,2.5,\"s\",null,false],\"b\":{}}") == Ok(serde.Object([("a", serde.List([serde.Int(1), serde.Float(2.5), serde.Text("s"), serde.Null, serde.Bool(false)])), ("b", serde.Object([]))])))
}
"#)
    .unwrap();
    assert_eq!(
        out,
        "true\nOk(Some(Int(29999)))\nOk(Some(List([Float(1.5), Bool(true), Null])))\ntrue\nErr(\"too many values\")\nErr(\"JSON input exceeds 16 MiB\")\ntrue\n"
    );
}

#[test]
fn json_parse_value_needs_the_serde_module() {
    let program = load("fn main() { let _ = Json.parse_value(\"1\") }", |_, _| {
        Err(ErrorKind::NotFound.into())
    })
    .unwrap();
    let error = check(&program).err().unwrap();
    assert_eq!(error.code, "SHK-N001");
    assert!(
        error.message.contains("import std.serde"),
        "{}",
        error.message
    );
}

#[test]
fn csv_records_reads_more_than_four_mebibytes() {
    let out = run(r#"
import std.csv

fn main() effects { Console } {
  // 120,000 rows of 48 bytes: 5.76 MB and 600,000 cells.
  let row = "12345678,abcdefghij,0.123456789,2026-12-16,true\n"
  let mut text = "a,b,c,d,e\n"
  let mut block = ""
  for _ in 0..<1000 { block = block + row }
  for _ in 0..<120 { text = text + block }
  println(text.byte_len())
  let rows = Csv.records(text, csv.options()).unwrap()
  println(rows.len())
  println(rows[120000])
}
"#)
    .unwrap();
    assert_eq!(
        out,
        "5760010\n120001\n[Some(\"12345678\"), Some(\"abcdefghij\"), Some(\"0.123456789\"), Some(\"2026-12-16\"), Some(\"true\")]\n"
    );
}

/// ADR 0246: the input size bounds the cells of `Csv.columns`, the reader of
/// `std.data`, in place of the former 1,048,576-cell table cap.
#[test]
fn csv_columns_follow_the_input_size() {
    let out = run(r#"
fn main() effects { Console } {
  let ones = "1\n".repeat(524288)
  println(Csv.columns("k\n" + ones + ones + ones, ',').unwrap()[0].1.len())
  // One byte per cell, and the last cell of the input has none.
  let empty = Csv.columns("a,b\n" + ",\n".repeat(524288) + ",", ',').unwrap()
  println((empty[1].1.len(), empty[1].1[524288]))
}
"#)
    .unwrap();
    assert_eq!(out, "1572864\n(524289, None)\n");
}

#[test]
fn bytes_take_sixteen_mebibytes_per_call() {
    let out = run(r#"
import std.bytes

fn main() effects { Console } {
  let mut text = ""
  for _ in 0..<16 { text = text + "é".repeat(524288) }
  let b = bytes.utf8(text).unwrap()
  println(b.len())
  println(bytes.from_utf8(b).unwrap() == text)
  println(bytes.utf8(text + "x"))
}
"#)
    .unwrap();
    assert_eq!(out, "16777216\ntrue\nErr(\"byte limit exceeded\")\n");
}

#[test]
fn array_constructors_reach_two_to_the_twenty_fourth_elements() {
    let out = run(r#"
fn main() effects { Console } {
  let xs = Array.filled(16777216, false)
  println(xs.len())
  let mut ys = Array.filled(2000000, 0)
  ys[1999999] = 7
  println((ys[0], ys[1999999]))
  println(Array.from_fn(1048577, fn(i: Int) { i })[1048576])
}
"#)
    .unwrap();
    assert_eq!(out, "16777216\n(0, 7)\n1048576\n");
    for call in [
        "Array.filled(16777217, 0)",
        "Array.from_fn(16777217, fn(i: Int) { i })",
        "Array.filled(-1, 0)",
    ] {
        let error = run(&format!("fn main() {{ let _ = {call} }}")).unwrap_err();
        assert_eq!(error.code, "SHK-R007", "{call}");
        assert_eq!(
            error.message, "invalid array length: expected 0..=16777216",
            "{call}"
        );
    }
}

#[test]
fn xml_options_check_byte_and_nesting_limits() {
    let out = run(r#"
import std.xml

fn nested(depth: Int) -> String {
  "<r>".repeat(depth) + "<leaf/>" + "</r>".repeat(depth)
}

fn main() {
  let defaults = xml.default_parse_options()
  assert defaults == xml.ParseOptions.default()
  assert defaults.max_bytes == 262144 && defaults.max_depth == 64
  let exact = xml.ParseOptions { max_bytes: 6, .. }
  assert xml.parse_with("<根/>", exact).is_ok()
  assert xml.parse_with("<根/> ", exact) == Err("XML input exceeds 6 bytes")
  let full = "<r/>" + " ".repeat(262140)
  assert xml.parse(full).is_ok()
  assert xml.parse(full + " ") == Err("XML input exceeds 256 KiB")
  assert xml.parse_with(full + " ", defaults) == Err("XML input exceeds 256 KiB")

  // Depth counts edges from the root, including a self-closing leaf.
  let shallow = xml.ParseOptions { max_depth: 1, .. }
  assert xml.parse_with(nested(1), shallow).is_ok()
  assert xml.parse_with(nested(2), shallow) == Err("XML nesting depth exceeded")
  assert xml.parse(nested(64)).is_ok()
  assert xml.parse(nested(65)) == Err("XML nesting depth exceeded")
  let upper = xml.ParseOptions { max_bytes: 67108864, max_depth: 256 }
  assert xml.parse_with(nested(256), upper).is_ok()
  assert xml.parse_with(nested(257), upper) == Err("XML nesting depth exceeded")
  assert xml.parse_lossless(full + " ") == Err("XML input exceeds 256 KiB")
  assert xml.parse_lossless_with(nested(256), upper).unwrap().to_string().unwrap() == nested(256)
  assert xml.parse_lossless_with(nested(257), upper) == Err("XML nesting depth exceeded")
}
"#)
    .unwrap();
    assert_eq!(out, "");
}

#[test]
fn xml_parse_options_reject_out_of_range_limits() {
    for (field, upper) in [("max_bytes", 67108864), ("max_depth", 256)] {
        for value in [-1, 0, upper + 1] {
            let err = run(&format!(
                r#"import std.xml
fn make(n: Int) -> xml.ParseOptions {{
  xml.ParseOptions {{ {field}: n, .. }}
}}
fn main() {{ let _ = make({value}) }}"#
            ))
            .unwrap_err();
            assert_eq!(err.code, "SHK-R004", "{field} = {value}: {err:?}");
            assert!(
                err.message.contains("ParseOptions invariant failed"),
                "{err:?}"
            );
        }
    }
}
