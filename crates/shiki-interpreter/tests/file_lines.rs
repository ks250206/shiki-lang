#![cfg(not(target_family = "wasm"))]
use serde_json::{Value, json};
use shiki_interpreter::{Policy, check};
use shiki_syntax::load;
use std::{fs, path::Path};

fn run(base: &Path, policy: Value, instructions: &str) {
    let file = base.join("policy.json");
    fs::write(&file, policy.to_string()).unwrap();
    let policy = Policy::load(file.to_str().unwrap()).unwrap();
    let source = format!(
        r#"import std.bytes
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
fn read_measurement_encodings_as_bytes_and_as_lines() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path();
    fs::write(base.join("latin"), b"\xb5A\r\n\n\x80").unwrap();
    fs::write(base.join("sjis"), b"\x93\xfa\x96\x7b\n").unwrap();
    fs::write(base.join("bad"), b"ok\n\x82").unwrap();
    run(
        base,
        json!({"read_root":"."}),
        r#"
  assert (await Fs.read_text("latin")).is_err()
  let raw = (await Fs.read_bytes("latin"))?
  assert bytes.from_latin1(raw)? == "µA\r\n\n\u{80}"
  assert bytes.from_windows1252(raw)? == "µA\r\n\n€"
  assert bytes.from_shift_jis((await Fs.read_bytes("sjis"))?)? == "日本\n"
  assert bytes.from_latin1([256]).is_err()
  assert bytes.from_windows1252([-1]).is_err()
  assert bytes.from_shift_jis([130,32]).is_err()
  assert bytes.from_shift_jis([130]).is_err()
  let lines: FileLines = (await Fs.lines("latin", "Latin-1"))?
  let alias = lines
  assert (await Fs.next(lines))? == Some("µA")
  assert (await Fs.next(alias))? == Some("")
  assert (await Fs.next(lines))? == Some("\u{80}")
  assert (await Fs.next(alias))? == None
  assert (await Fs.next(lines))? == None
  (await Fs.close(alias))?
  (await Fs.close(lines))?
  assert (await Fs.next(lines)).is_err()
  let win = (await Fs.lines("latin", "Windows-1252"))?
  let first = (await Fs.next(win))?
  let blank = (await Fs.next(win))?
  assert (await Fs.next(win))? == Some("€")
  let jp = (await Fs.lines("sjis", "Shift_JIS"))?
  assert (await Fs.next(jp))? == Some("日本")
  assert (await Fs.next(jp))? == None
  let bad = (await Fs.lines("bad", "Shift_JIS"))?
  assert (await Fs.next(bad))? == Some("ok")
  assert (await Fs.next(bad)) == Err("invalid Shift_JIS")
  assert (await Fs.next(bad)) == Err("file stream closed")
  let utf8 = (await Fs.lines("latin"))?
  assert (await Fs.next(utf8)) == Err("invalid UTF-8")
  assert (await Fs.lines("latin","unknown")).is_err()
"#,
    );
}

#[test]
fn stream_more_than_four_mib_and_raise_the_whole_file_limit_separately() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path();
    let row = format!("{}\r\n", "x".repeat(8191));
    let contents = row.repeat(513);
    fs::write(base.join("log"), &contents).unwrap();
    run(
        base,
        json!({"read_root":"."}),
        r#"
  assert (await Fs.read_text("log")) == Err("text exceeds 4 MiB")
  let rows = (await Fs.lines("log"))?
  let mut total = 0
  while true {
    match (await Fs.next(rows))? {
      Some(line) => { total += line.len() },
      None => break,
    }
  }
  assert total == 513 * 8191
"#,
    );
    run(
        base,
        json!({"read_root":".","create_root":".","modify_root":".","file_limit":contents.len()}),
        r#"
  let log = (await Fs.read_text("log"))?
  assert log.len() == 513 * 8193
  (await Fs.write_text("copy", log))?
  assert (await Fs.append_text("copy", "X")).is_err()
  assert (await Fs.read_bytes("copy"))?.len() == 513 * 8193
"#,
    );
    assert_eq!(fs::read_to_string(base.join("copy")).unwrap(), contents);
    // Byte arrays keep their own 16 MiB cap (ADR 0221; 512 KiB before)
    // whatever file_limit allows for text.
    fs::write(base.join("big"), vec![b'x'; (16 << 20) + 1]).unwrap();
    run(
        base,
        json!({"read_root":".","file_limit":32 << 20}),
        r#"
  assert (await Fs.read_text("big"))?.byte_len() == 16777217
  assert (await Fs.read_bytes("big")) == Err("byte limit exceeded")
"#,
    );
}

#[test]
fn byte_limits_apply_before_creation_and_bound_unterminated_lines() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path();
    fs::write(base.join("data"), "式\r\n123\n1234\n").unwrap();
    fs::write(base.join("long"), vec![b'x'; 1 << 20]).unwrap();
    fs::write(base.join("empty"), "").unwrap();
    run(
        base,
        json!({"read_root":".","create_root":".","modify_root":".","file_limit":3}),
        r#"
  assert (await Fs.read_text("data")).is_err()
  assert (await Fs.read_bytes("data")).is_err()
  let rows = (await Fs.lines("data"))?
  assert (await Fs.next(rows))? == Some("式")
  assert (await Fs.next(rows))? == Some("123")
  assert (await Fs.next(rows)) == Err("text exceeds 3 bytes")
  assert (await Fs.next(rows)).is_err()
  let big = (await Fs.lines("long"))?
  assert (await Fs.next(big)).is_err()
  let blank = (await Fs.lines("empty"))?
  assert (await Fs.next(blank))? == None
  assert (await Fs.write_text("more","式1")).is_err()
  assert (await Fs.write_bytes("binary",[1,2,3,4])).is_err()
  (await Fs.write_text("exact","式"))?
  assert (await Fs.append_text("exact","1")).is_err()
  assert (await Fs.read_text("exact"))? == "式"
"#,
    );
    for name in ["more", "binary"] {
        assert!(!base.join(name).exists());
    }
    for bad in [json!(-1), json!(0), json!(67108865), json!(1.5)] {
        assert!(serde_json::from_value::<Policy>(json!({"file_limit":bad})).is_err());
    }
}

#[test]
fn only_regular_files_inside_read_root_and_checked_file_effects() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path();
    fs::create_dir(base.join("input")).unwrap();
    fs::write(base.join("other"), "private").unwrap();
    run(
        base,
        json!({"modify_root":".","create_root":".","file_limit":100}),
        r#"assert (await Fs.lines("other")).is_err()"#,
    );
    run(
        base,
        json!({"read_root":"input"}),
        r#"
  assert (await Fs.lines("../other")).is_err()
  assert (await Fs.lines(".")).is_err()
"#,
    );
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink("../other", base.join("input/link")).unwrap();
        run(
            base,
            json!({"read_root":"input"}),
            r#"assert (await Fs.lines("link")).is_err()"#,
        );
    }
    for (effects, call) in [
        ("Async", "Fs.lines(\"log\")"),
        ("Async", "Fs.next(stream)"),
        ("Async", "Fs.close(stream)"),
        ("Async, FileSystem", "Fs.lines(\"log\", 42)"),
        ("Async, FileSystem", "Fs.next(\"log\")"),
        ("Async, FileSystem", "Fs.close(true)"),
    ] {
        let src = format!(
            "async fn bad(stream: FileLines) effects {{ {effects} }} {{ let result = await {call} }}"
        );
        assert!(check(&shiki_syntax::parse(&src).unwrap()).is_err(), "{src}");
    }
}
