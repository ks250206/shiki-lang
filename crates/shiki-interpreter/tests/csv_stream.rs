#![cfg(not(target_family = "wasm"))]
//! The `Fs.csv` record stream and `std.csv` reader (ADR 0079).
use serde_json::{Value, json};
use shiki_interpreter::{Policy, check};
use shiki_syntax::load;
use std::{fs, path::Path};

const PRELUDE: &str = r#"import std.csv
struct Row { name: String, value: Option[Int] }
fn error_of[T](result: Result[T, String]) -> String {
  match result { Ok(_) => "ok", Err(e) => e }
}
"#;

fn run(base: &Path, policy: Value, instructions: &str) {
    let file = base.join("policy.json");
    fs::write(&file, policy.to_string()).unwrap();
    let policy = Policy::load(file.to_str().unwrap()).unwrap();
    let source = format!(
        r#"{PRELUDE}
async fn read() -> Result[Unit, String] effects {{ Async, FileSystem }} {{
  {instructions}
  Ok(())
}}
async fn main() effects {{ Async, FileSystem, Console }} {{
  println(await read())
}}"#
    );
    let program = load(&source, |_, _| Err(std::io::ErrorKind::NotFound.into())).unwrap();
    let mut out = vec![];
    check(&program)
        .unwrap()
        .run_with(&mut out, &policy)
        .unwrap();
    assert_eq!(String::from_utf8(out).unwrap(), "Ok(())\n");
}

#[test]
fn records_span_lines_inside_quotes_and_match_the_pure_parser() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path();
    let text = "\u{feff}name,value\r\n\"a,\"\"b\"\"\",1\n\"two\r\nlines\nhere\",\r\n\"\",\"\"\n\nlast,\u{feff}";
    fs::write(base.join("data.csv"), text).unwrap();
    fs::write(base.join("plain.csv"), "x,y").unwrap();
    fs::write(base.join("empty.csv"), "").unwrap();
    run(
        base,
        json!({"read_root":"."}),
        r#"
  let text = (await Fs.read_text("data.csv"))?
  let pure = Csv.records(text, csv.options())?
  let stream = (await Fs.csv("data.csv", ',', '"'))?
  let alias = stream
  let mut streamed: Array[Array[Option[String]]] = []
  loop {
    match (await Fs.next_record(stream))? {
      Some(cells) => { streamed = streamed.push(cells) },
      None => break,
    }
  }
  assert streamed == pure
  assert streamed.len() == 6
  assert streamed[0] == [Some("name"), Some("value")]
  assert streamed[1] == [Some("a,\"b\""), Some("1")]
  assert streamed[2] == [Some("two\r\nlines\nhere"), None]
  assert streamed[3] == [Some(""), Some("")]
  assert streamed[4] == [None]
  assert streamed[5] == [Some("last"), Some("\u{feff}")]
  assert (await Fs.next_record(alias))? == None
  (await Fs.close_records(alias))?
  assert (await Fs.next_record(stream)) == Err("file stream closed")
  let plain = (await Fs.csv("plain.csv", ',', '"'))?
  assert (await Fs.next_record(plain))? == Some([Some("x"), Some("y")])
  assert (await Fs.next_record(plain))? == None
  assert (await Fs.next_record(plain))? == None
  let empty = (await Fs.csv("empty.csv", ';', '\''))?
  assert (await Fs.next_record(empty))? == None
"#,
    );
}

#[test]
fn typed_rows_through_the_std_reader() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path();
    fs::write(
        base.join("rows.csv"),
        "value,extra,name\r\n1,x,\"a\nb\"\r\n,y,c\r\n",
    )
    .unwrap();
    fs::write(base.join("bare.tsv"), "a\t1\nb\t\n").unwrap();
    fs::write(base.join("dup.csv"), "name,name\n").unwrap();
    fs::write(base.join("empty.csv"), "").unwrap();
    fs::write(base.join("bad.csv"), "name,value\nok,1\nbad,x\n").unwrap();
    run(
        base,
        json!({"read_root":"."}),
        r#"
  let opts = csv.options().with_ignore_unknown(true)
  let reader = (await csv.open("rows.csv", opts))?
  assert reader.header == ["value", "extra", "name"]
  let mut rows: Array[Row] = []
  loop {
    match (await csv.next(reader))? {
      Some(cells) => {
        let row: Row = Csv.decode_record(reader.header, cells, reader.options)?
        rows = rows.push(row)
      },
      None => break,
    }
  }
  (await csv.close(reader))?
  assert rows == [Row { name: "a\nb", value: Some(1) }, Row { name: "c", value: None }]
  let strict = (await csv.open("rows.csv", csv.options()))?
  let first = (await csv.next(strict))?.unwrap_or([])
  let rejected: Result[Row, String] = Csv.decode_record(strict.header, first, strict.options)
  assert rejected == Err("unknown CSV header \"extra\"")
  let bare = (await csv.open("bare.tsv", csv.tsv().with_header(false)))?
  assert bare.header == []
  let a: Row = Csv.decode_record(bare.header, (await csv.next(bare))?.unwrap_or([]), bare.options)?
  let b: Row = Csv.decode_record(bare.header, (await csv.next(bare))?.unwrap_or([]), bare.options)?
  assert a == Row { name: "a", value: Some(1) }
  assert b == Row { name: "b", value: None }
  assert (await csv.open("dup.csv", csv.options())).is_err()
  assert (await csv.open("empty.csv", csv.options())).is_err()
  assert (await csv.open("empty.csv", csv.options().with_header(false))).is_ok()
  assert (await csv.read_all("bad.csv", csv.options(), 10))?.len() == 2
  assert (await csv.read_all("bad.csv", csv.options(), 1)) == Err("record limit exceeded")
  assert (await csv.read_all("bad.csv", csv.options(), -1)).is_err()
  let bad = (await csv.open("bad.csv", csv.options()))?
  let ok: Row = Csv.decode_record(bad.header, (await csv.next(bad))?.unwrap_or([]), bad.options)?
  let wrong: Result[Row, String] = Csv.decode_record(bad.header, (await csv.next(bad))?.unwrap_or([]), bad.options)
  assert wrong == Err("CSV column value: expected signed 64-bit integer")
"#,
    );
}

#[test]
fn malformed_records_close_the_stream_with_a_numbered_error() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path();
    fs::write(base.join("open.csv"), "a,b\n\"never closed,c\nd,e\n").unwrap();
    fs::write(base.join("stray.csv"), "a,b\nc\"d,e\n").unwrap();
    fs::write(base.join("after.csv"), "\"a\"b\n").unwrap();
    fs::write(base.join("cr.csv"), "a,b\rc,d\n").unwrap();
    fs::write(base.join("utf8.csv"), b"ok\n\xff\n").unwrap();
    run(
        base,
        json!({"read_root":"."}),
        r#"
  let open = (await Fs.csv("open.csv", ',', '"'))?
  assert (await Fs.next_record(open))? == Some([Some("a"), Some("b")])
  assert (await Fs.next_record(open)) == Err("CSV record 2: unexpected end of input")
  assert (await Fs.next_record(open)) == Err("file stream closed")
  let stray = (await Fs.csv("stray.csv", ',', '"'))?
  let _ = await Fs.next_record(stray)
  assert (await Fs.next_record(stray)) == Err("CSV record 2: unexpected quote or data after closing quote")
  let after = (await Fs.csv("after.csv", ',', '"'))?
  assert (await Fs.next_record(after)) == Err("CSV record 1: unexpected quote or data after closing quote")
  let cr = (await Fs.csv("cr.csv", ',', '"'))?
  assert (await Fs.next_record(cr)) == Err("CSV record 1: expected LF after CR")
  let utf8 = (await Fs.csv("utf8.csv", ',', '"'))?
  assert (await Fs.next_record(utf8))? == Some([Some("ok")])
  assert (await Fs.next_record(utf8)) == Err("CSV record 2: invalid UTF-8")
  assert error_of(await Fs.csv("open.csv", '\n', '"')) == "invalid CSV delimiter"
  assert error_of(await Fs.csv("open.csv", ',', 'q')) == "CSV quote must be ASCII punctuation"
  assert error_of(await Fs.csv("open.csv", ',', ',')) == "CSV quote must differ from the delimiter"
"#,
    );
}

#[test]
fn record_byte_and_cell_budgets_bound_memory_but_not_file_length() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path();
    let row = format!("{},1\r\n", "x".repeat(8189));
    let contents = format!("name,value\r\n{}", row.repeat(513));
    fs::write(base.join("big.csv"), &contents).unwrap();
    fs::write(base.join("small.csv"), "ab,c\r\n\"x\ny\",z\nabcdefgh,i\n").unwrap();
    fs::write(base.join("bom.csv"), "\u{feff}abcdefgh\r\n").unwrap();
    fs::write(base.join("open.csv"), format!("\"{}", "x".repeat(64))).unwrap();
    fs::write(base.join("wide.csv"), ",".repeat(65_536)).unwrap();
    fs::write(base.join("widest.csv"), ",".repeat(65_535)).unwrap();
    run(
        base,
        json!({"read_root":"."}),
        r#"
  assert (await Fs.read_text("big.csv")) == Err("text exceeds 4 MiB")
  let reader = (await csv.open("big.csv", csv.options()))?
  let mut total = 0
  loop {
    match (await csv.next(reader))? {
      Some(cells) => {
        let row: Row = Csv.decode_record(reader.header, cells, reader.options)?
        total += row.name.len()
      },
      None => break,
    }
  }
  assert total == 513 * 8189
  let wide = (await Fs.csv("wide.csv", ',', '"'))?
  assert (await Fs.next_record(wide)) == Err("CSV record 1: too many columns")
  let widest = (await Fs.csv("widest.csv", ',', '"'))?
  assert (await Fs.next_record(widest))?.unwrap_or([]).len() == 65536
"#,
    );
    run(
        base,
        json!({"read_root":".","file_limit":8}),
        r#"
  let small = (await Fs.csv("small.csv", ',', '"'))?
  assert (await Fs.next_record(small))? == Some([Some("ab"), Some("c")])
  assert (await Fs.next_record(small))? == Some([Some("x\ny"), Some("z")])
  assert (await Fs.next_record(small)) == Err("CSV record 3 exceeds 8 bytes")
  assert (await Fs.next_record(small)) == Err("file stream closed")
  let open = (await Fs.csv("open.csv", ',', '"'))?
  assert (await Fs.next_record(open)) == Err("CSV record 1 exceeds 8 bytes")
  let bom = (await Fs.csv("bom.csv", ',', '"'))?
  assert (await Fs.next_record(bom))? == Some([Some("abcdefgh")])
"#,
    );
}

#[test]
fn the_stream_needs_the_read_grant_and_checked_effects() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path();
    fs::create_dir(base.join("input")).unwrap();
    fs::write(base.join("other.csv"), "a\n").unwrap();
    run(
        base,
        json!({"create_root":".","modify_root":".","file_limit":100}),
        r#"
  assert error_of(await Fs.csv("other.csv", ',', '"')) == "permission denied: Fs.csv"
  assert (await csv.open("other.csv", csv.options())).is_err()
"#,
    );
    run(
        base,
        json!({"read_root":"input"}),
        r#"
  assert (await Fs.csv("../other.csv", ',', '"')).is_err()
  assert (await Fs.csv(".", ',', '"')).is_err()
  assert (await Fs.csv("missing.csv", ',', '"')).is_err()
"#,
    );
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink("../other.csv", base.join("input/link")).unwrap();
        run(
            base,
            json!({"read_root":"input"}),
            r#"assert (await Fs.csv("link", ',', '"')).is_err()"#,
        );
    }
    for (effects, call) in [
        ("Async", "Fs.csv(\"a\", ',', '\"')"),
        ("Async", "Fs.next_record(stream)"),
        ("Async", "Fs.close_records(stream)"),
        ("Async, FileSystem", "Fs.csv(\"a\", \",\", '\"')"),
        ("Async, FileSystem", "Fs.csv(\"a\")"),
        ("Async, FileSystem", "Fs.next_record(\"a\")"),
        ("Async, FileSystem", "Fs.close(stream)"),
    ] {
        let src = format!(
            "async fn bad(stream: CsvRecords) effects {{ {effects} }} {{ let result = await {call} }}"
        );
        assert!(check(&shiki_syntax::parse(&src).unwrap()).is_err(), "{src}");
    }
    let ok = "async fn good(stream: CsvRecords) -> Result[Option[Array[Option[String]]], String] effects { Async, FileSystem } { await Fs.next_record(stream) }";
    assert!(check(&shiki_syntax::parse(ok).unwrap()).is_ok());
}

#[test]
fn stray_unquoted_quotes_and_invalid_decimal_options_fail_immediately() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path();
    // Stray quote inside an unquoted cell followed by many valid rows must
    // fail on record 1 with the parser error, not swallow into a byte-limit error.
    let mut stray = String::from("a\"b,c\n");
    for _ in 0..200 {
        stray.push_str("1,2\n");
    }
    fs::write(base.join("stray.csv"), stray).unwrap();
    fs::write(base.join("bom_quoted.csv"), "\u{feff}\"a\nb\",c\n1,2\n").unwrap();
    fs::write(base.join("ok.csv"), "a,b\n1,2\n").unwrap();
    run(
        base,
        json!({"read_root":".","file_limit":64}),
        r#"
  let s = (await Fs.csv("stray.csv", ',', '"'))?
  assert (await Fs.next_record(s)) == Err("CSV record 1: unexpected quote or data after closing quote")
  let b = (await Fs.csv("bom_quoted.csv", ',', '"'))?
  assert (await Fs.next_record(b))? == Some([Some("a\nb"), Some("c")])
  assert (await Fs.next_record(b))? == Some([Some("1"), Some("2")])
  assert (await Fs.next_record(b))? == None
  assert (await csv.open("ok.csv", csv.options().with_decimal('x'))).err() == Some("invalid CSV delimiter or decimal separator")
  assert (await csv.open("ok.csv", csv.options().with_delimiter(';').with_decimal(';'))).err() == Some("invalid CSV delimiter or decimal separator")
  assert (await csv.open("ok.csv", csv.options().with_quote('.'))).err() == Some("CSV quote must differ from the decimal separator")
"#,
    );
}
