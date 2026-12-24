#![cfg(not(target_family = "wasm"))]
//! Random access to files: read_at, seek, position and write_at (ADR 0381).
use super::support_extended::load_extended;
use serde_json::{Value, json};
use shiki_interpreter::{Policy, check};
use std::{
    fs,
    io::{Seek, SeekFrom, Write},
    path::Path,
};

const MIB: u64 = 1 << 20;
const EFFECTS: &str = "Async, FileSystem, Console, Network";

const BOTH: &str = "
async fn next(r: FileReader) -> Result[Array[Int], String] effects { Async, FileSystem } {
  (await Io.read(r, 16))?.ok_or(\"end\")
}
async fn both(r: FileReader, at: Int) -> Result[(Array[Int], Array[Int]), String] effects { Async, FileSystem } {
  let xs = await Task.join(next(r), io.read_at(r, at, 3))
  Ok((xs[0]?, xs[1]?))
}
";

/// Run `body` in an async function returning `Result[Unit, String]` and return
/// what it printed, its own result last.
fn run(base: &Path, policy: Value, body: &str) -> String {
    let path = base.join("policy.json");
    fs::write(&path, policy.to_string()).unwrap();
    let policy = Policy::load(path.to_str().unwrap()).unwrap();
    let source = format!(
        "import std.io\nimport std.fs\n{BOTH}\
         async fn body() -> Result[Unit, String] effects {{ {EFFECTS} }} {{\n{body}\n  Ok(())\n}}\n\
         async fn main() effects {{ {EFFECTS} }} {{ println(await body()) }}\n"
    );
    let program = load_extended(&source, |_| None).unwrap_or_else(|d| panic!("{d:?}\n{source}"));
    let mut out = vec![];
    check(&program)
        .unwrap_or_else(|d| panic!("{d:?}\n{source}"))
        .run_with(&mut out, &policy)
        .unwrap_or_else(|d| panic!("{d:?}\n{source}"));
    String::from_utf8(out).unwrap()
}

fn all(limit: Option<u64>) -> Value {
    let mut policy = json!({"files": {"root": ".", "allow": ["read", "create", "modify"]}});
    if let Some(limit) = limit {
        policy["file_limit"] = limit.into();
    }
    policy
}

fn rejected(body: &str) -> String {
    let source = format!(
        "import std.io\nimport std.fs\n\
         async fn main() -> Result[Unit, String] effects {{ {EFFECTS} }} {{\n  {body}\n  Ok(())\n}}\n"
    );
    let program = load_extended(&source, |_| None).unwrap_or_else(|d| panic!("{d:?}\n{source}"));
    match check(&program) {
        Ok(_) => "accepted".into(),
        Err(d) => format!("{}: {}", d.code, d.message),
    }
}

/// A sparse file of `size` bytes that ends with `tail`.
fn sparse(path: &Path, size: u64, tail: &[u8]) {
    let mut file = fs::File::create(path).unwrap();
    file.set_len(size).unwrap();
    file.seek(SeekFrom::Start(size - tail.len() as u64))
        .unwrap();
    file.write_all(tail).unwrap();
}

#[test]
fn the_tail_of_a_large_file_needs_no_larger_limit() {
    let dir = tempfile::tempdir().unwrap();
    // Neither the 16 MiB ceiling of a single read nor a small file_limit
    // applies to where a read starts.
    for size in [16 * MIB + 5, 33 * MIB, (5 << 30) + 1] {
        sparse(&dir.path().join("big"), size, b"one\ntwo\n");
        let at = size - 8;
        for policy in [all(None), all(Some(64))] {
            let out = run(
                dir.path(),
                policy,
                &format!(
                    r#"
  let r = await Fs.open_reader("big")?
  println(await io.read_at(r, {at}, 4))
  println(await io.read_at(r, {at}, 64))
  println(await io.read_at(r, {size}, 64))
  println(await io.position(r))
  println(await io.seek(r, io.SeekFrom.End(-8)))
  println(await io.read_line(r))
  println(await io.position(r))
  println(await io.read_line(r))
  println(await io.read_line(r))
  println(await io.position(r))"#
                ),
            );
            assert_eq!(
                out,
                format!(
                    "Ok([111, 110, 101, 10])\n\
                     Ok([111, 110, 101, 10, 116, 119, 111, 10])\n\
                     Ok([])\nOk(0)\nOk({at})\nOk(Some(\"one\"))\nOk({})\n\
                     Ok(Some(\"two\"))\nOk(None)\nOk({size})\nOk(())\n",
                    size - 4
                )
            );
        }
    }
}

#[test]
fn seek_drops_what_was_read_ahead() {
    let dir = tempfile::tempdir().unwrap();
    // More than the read-ahead buffer, so both a seek within it and one
    // outside it occur.
    let text: String = (0..20_000).map(|i| format!("{i:07}\n")).collect();
    fs::write(dir.path().join("rows"), &text).unwrap();
    let out = run(
        dir.path(),
        all(None),
        r#"
  let r = await Fs.open_reader("rows")?
  println(await io.read_line(r))
  println(await io.position(r))
  println(await Fs.write_at("rows", 16, [65, 66, 67]))
  println(await io.seek(r, io.SeekFrom.Current(8)))
  println(await io.read_line(r))
  println(await io.seek(r, io.SeekFrom.Start(8)))
  println(await io.read_line(r))
  println(await io.seek(r, io.SeekFrom.Start(150000)))
  println(await io.read_line(r))
  println(await io.seek(r, io.SeekFrom.Current(-150008)))
  println(await io.read_line(r))
  println(await io.seek(r, io.SeekFrom.End(0)))
  println(await io.read_line(r))
  println(await io.seek(r, io.SeekFrom.Start(0)))
  println(await io.read_line(r))
  let alias = r
  println(await io.position(alias))"#,
    );
    assert_eq!(
        out,
        "Ok(Some(\"0000000\"))\nOk(8)\nOk(())\nOk(16)\nOk(Some(\"ABC0002\"))\n\
         Ok(8)\nOk(Some(\"0000001\"))\nOk(150000)\nOk(Some(\"0018750\"))\n\
         Ok(0)\nOk(Some(\"0000000\"))\nOk(160000)\nOk(None)\nOk(0)\n\
         Ok(Some(\"0000000\"))\nOk(8)\nOk(())\n"
    );
}

#[test]
fn the_end_stays_until_a_seek() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("log"), "a\n").unwrap();
    let out = run(
        dir.path(),
        all(None),
        r#"
  let r = await Fs.open_reader("log")?
  println(await io.read_line(r))
  println(await io.read_line(r))
  await Fs.append_text("log", "b\n")?
  println(await io.read_line(r))
  println(await io.read_at(r, 2, 8))
  println(await io.seek(r, io.SeekFrom.Current(0)))
  println(await io.read_line(r))"#,
    );
    assert_eq!(
        out,
        "Ok(Some(\"a\"))\nOk(None)\nOk(None)\nOk([98, 10])\nOk(2)\nOk(Some(\"b\"))\nOk(())\n"
    );
}

#[test]
fn positional_reads_leave_the_position_alone() {
    let dir = tempfile::tempdir().unwrap();
    let block: Vec<u8> = (0..=255u8).cycle().take(64 * 1024).collect();
    fs::write(dir.path().join("data"), &block).unwrap();
    let out = run(
        dir.path(),
        all(None),
        r#"
  let r = await Fs.open_reader("data")?
  let mut sum = 0
  for i in 0..<64 {
    // Sequential and positional reads of one reader at the same time.
    let (next, there) = await both(r, i * 1025)?
    assert next.len() == 16
    assert next[0] == i * 16 % 256
    assert there == [i, i + 1, i + 2]
    sum += next.len()
  }
  let parts = await Task.all((0..<200).collect(), 32, fn(i: Int) { io.read_at(r, i * 257, 2) })
  for (i, part) in parts.iter().enumerate() {
    assert part? == [i, i + 1]
  }
  println(sum)
  println(await io.position(r))"#,
    );
    assert_eq!(out, "1024\nOk(1024)\nOk(())\n");
}

#[test]
fn invalid_positions_and_sizes_are_errors() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("f"), "0123456789").unwrap();
    fs::write(dir.path().join("empty"), "").unwrap();
    let max = i64::MAX;
    let min = "0 - 9223372036854775807 - 1";
    let out = run(
        dir.path(),
        all(Some(12)),
        &format!(
            r#"
  let r = await Fs.open_reader("f")?
  println(await Io.read(r, 4))
  println(await io.read_at(r, -1, 1))
  println(await io.read_at(r, {min}, 1))
  println(await io.read_at(r, 11, 1))
  println(await io.read_at(r, {max}, 1))
  println(await io.read_at(r, 0, 0))
  println(await io.read_at(r, 0, -1))
  println(await io.read_at(r, 0, 13))
  println(await io.seek(r, io.SeekFrom.Start(-1)))
  println(await io.seek(r, io.SeekFrom.Current(-5)))
  println(await io.seek(r, io.SeekFrom.End(-11)))
  println(await io.seek(r, io.SeekFrom.End({min})))
  println(await io.seek(r, io.SeekFrom.Start(11)))
  println(await io.seek(r, io.SeekFrom.Current(7)))
  println(await io.seek(r, io.SeekFrom.Current({max})))
  println(await io.seek(r, io.SeekFrom.End(1)))
  println(await io.seek(r, io.SeekFrom.End({max})))
  println(await Fs.seek(r, "middle", 0))
  println(await io.position(r))
  println(await Io.read(r, 1))
  await Io.close(r)?
  println(await io.read_at(r, 0, 1))
  println(await io.read_at(r, -1, 0))
  println(await io.seek(r, io.SeekFrom.Start(0)))
  println(await io.position(r))
  let none = await Fs.open_reader("empty")?
  println(await io.read_at(none, 0, 1))
  println(await io.seek(none, io.SeekFrom.End(0)))
  println(await io.read_at(none, 1, 1))"#
        ),
    );
    let before = "Err(\"position is before the start of the file\")\n";
    let past = "Err(\"position is past the end of the file\")\n";
    let size = "Err(\"expected a read size of 1..12\")\n";
    let closed = "Err(\"stream closed\")\n";
    assert_eq!(
        out,
        [
            "Ok(Some([48, 49, 50, 51]))\n",
            &before.repeat(2),
            &past.repeat(2),
            &size.repeat(3),
            &before.repeat(4),
            &past.repeat(5),
            "Err(\"expected a seek origin of start, current or end\")\n",
            "Ok(4)\nOk(Some([52]))\n",
            &closed.repeat(4),
            "Ok([])\nOk(0)\n",
            past,
            "Ok(())\n",
        ]
        .concat()
    );
}

#[test]
fn write_at_changes_an_existing_file_in_place() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("f"), "0123456789").unwrap();
    fs::create_dir(dir.path().join("d")).unwrap();
    let max = i64::MAX;
    let out = run(
        dir.path(),
        all(Some(16)),
        &format!(
            r#"
  println(await fs.write_at("f", 2, [65, 66]))
  println(await Fs.read_text("f"))
  println(await fs.write_at("f", 9, [67, 68, 69]))
  println(await Fs.read_text("f"))
  println(await fs.write_at("f", 12, [70]))
  println(await fs.write_at("f", 3, []))
  println(await Fs.read_text("f"))
  println(await fs.write_at("f", 13, [1, 2, 3, 4]))
  println(await fs.write_at("f", 14, [1]))
  println(await fs.write_at("f", {max}, [1]))
  println(await fs.write_at("f", -1, [1]))
  println(await fs.write_at("f", 0, [256]))
  println(await fs.write_at("f", 0, (0..<17).collect()))
  println(await fs.write_at("missing", 0, [1]))
  println(await fs.write_at("d", 0, [1]))
  println(await fs.write_at(".", 0, [1]))
  println(await fs.write_at("../f", 0, [1]))
  println(await Fs.read_text("f"))"#
        ),
    );
    let past = "Err(\"position is past the end of the file\")\n";
    let text = "Ok(\"01AB45678CDEF\")\n";
    let expected = [
        "Ok(())\nOk(\"01AB456789\")\nOk(())\nOk(\"01AB45678CDE\")\nOk(())\nOk(())\n",
        text,
        "Err(\"file would exceed 16 bytes\")\n",
        &past.repeat(2),
        "Err(\"position is before the start of the file\")\n",
        "Err(\"byte outside 0..255\")\nErr(\"byte limit exceeded\")\n",
        "Err(\"file not found: missing\")\nErr(\"expected a regular file\")\n",
        "Err(\"cannot modify the granted root\")\n",
    ]
    .concat();
    assert!(out.starts_with(&expected), "{out}");
    let rest: Vec<_> = out[expected.len()..].lines().collect();
    assert!(rest[0].starts_with("Err("), "{out}");
    assert_eq!(rest[1..], [text.trim_end(), "Ok(())"]);
    assert!(!dir.path().join("missing").exists());

    // Bytes the file already has do not count against file_limit.
    sparse(&dir.path().join("big"), 17 * MIB, b"tail");
    let at = 17 * MIB - 4;
    let out = run(
        dir.path(),
        all(Some(16)),
        &format!(
            "  println(await fs.write_at(\"big\", {at}, [84, 65, 73, 76]))\n  \
             println(await fs.write_at(\"big\", {at}, [84, 65, 73, 76, 83]))"
        ),
    );
    assert_eq!(out, "Ok(())\nErr(\"file would exceed 16 bytes\")\nOk(())\n");
    let big = fs::read(dir.path().join("big")).unwrap();
    assert_eq!(
        (big.len() as u64, &big[at as usize..]),
        (17 * MIB, &b"TAIL"[..])
    );
}

#[test]
fn each_operation_needs_its_own_permission() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("f"), "abc").unwrap();
    let body = r#"
  println(await fs.write_at("f", 0, [65]))
  println(await fs.write_at("new", 0, [65]))
  match await Fs.open_reader("f") {
    Ok(r) => println(await io.read_at(r, 1, 1)),
    Err(e) => println(e),
  }"#;
    let denied = "Err(\"permission denied: Fs.write_at\")\n";
    for (allow, expected) in [
        // Creating a file does not include changing one.
        (
            vec!["create"],
            format!("{}permission denied: Fs.open_reader\n", denied.repeat(2)),
        ),
        (vec!["read"], format!("{}Ok([98])\n", denied.repeat(2))),
        (
            vec!["read", "create"],
            format!("{}Ok([98])\n", denied.repeat(2)),
        ),
        // Changing one does not include creating it, whatever else is granted.
        (
            vec!["modify"],
            "Ok(())\nErr(\"file not found: new\")\npermission denied: Fs.open_reader\n".into(),
        ),
        (
            vec!["read", "create", "modify"],
            "Ok(())\nErr(\"file not found: new\")\nOk([98])\n".into(),
        ),
    ] {
        fs::write(dir.path().join("f"), "abc").unwrap();
        let out = run(
            dir.path(),
            json!({"files": {"root": ".", "allow": allow}}),
            body,
        );
        assert_eq!(out, format!("{expected}Ok(())\n"), "{allow:?}");
        let changed = allow.contains(&"modify");
        assert_eq!(
            fs::read(dir.path().join("f")).unwrap(),
            if changed { b"Abc" } else { b"abc" },
            "{allow:?}"
        );
        assert!(!dir.path().join("new").exists());
    }
}

#[test]
fn only_a_file_reader_has_a_position() {
    for (open, ty) in [
        ("await Tcp.connect(\"127.0.0.1:1\")?", "TcpStream"),
        ("await Io.stdin()?", "Stdin"),
        ("await Io.stdout()?", "Stdout"),
        ("await Io.stderr()?", "Stderr"),
        ("await Io.buffer()?", "ByteBuffer"),
        ("await Fs.create_writer(\"a\")?", "FileWriter"),
        ("await Fs.lines(\"a\")?", "FileLines"),
    ] {
        for call in [
            "io.read_at(h, 0, 1)",
            "io.seek(h, io.SeekFrom.Start(0))",
            "io.position(h)",
            "Fs.read_at(h, 0, 1)",
            "Fs.seek(h, \"start\", 0)",
            "Fs.position(h)",
        ] {
            let error = rejected(&format!("let h = {open}\n  println(await {call})"));
            assert!(
                error.starts_with("SHK-T001: expected FileReader") && error.contains(ty),
                "{ty} {call}: {error}"
            );
        }
    }
    assert_eq!(
        rejected("let h = await Fs.open_reader(\"a\")?\n  println(await io.position(h))"),
        "accepted"
    );
}

/// `write_at` is the only operation here whose path the native runtime also
/// resolves without links, so both hosts refuse the same paths (ADR 0381).
#[test]
#[cfg(unix)]
fn write_at_passes_through_no_link() {
    use std::os::unix::fs::symlink;
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path();
    fs::create_dir_all(base.join("real/deep")).unwrap();
    fs::write(base.join("real/f"), "abc").unwrap();
    for (to, link) in [
        ("real", "alias"),
        ("real/f", "file"),
        ("nowhere", "dangling"),
        ("..", "real/up"),
    ] {
        symlink(to, base.join(link)).unwrap();
    }
    let denied = "Err(\"permission denied: ";
    for (path, expected) in [
        ("alias/f", denied),
        ("./alias/f", denied),
        ("alias/deep/missing", denied),
        ("alias/missing", denied),
        ("alias/", denied),
        ("alias/.", denied),
        ("dangling/f", denied),
        ("dangling/", denied),
        ("file/", denied),
        ("real/up/real/f", denied),
        ("alias", r#"Err("expected a regular file")"#),
        ("file", r#"Err("expected a regular file")"#),
        ("dangling", r#"Err("expected a regular file")"#),
        ("real/deep", r#"Err("expected a regular file")"#),
        ("real/deep/", r#"Err("expected a regular file")"#),
        ("real/f/", "Err(\"not a directory: "),
        ("real/f/g", "Err(\"not a directory: "),
        ("real/missing/f", "Err(\"file not found: "),
        ("missing", "Err(\"file not found: "),
        (".", r#"Err("cannot modify the granted root")"#),
    ] {
        let out = run(
            base,
            all(None),
            &format!("println(await fs.write_at({path:?}, 0, [90]))"),
        );
        let expected = if expected.ends_with(": ") {
            format!("{expected}{path}\")")
        } else {
            expected.into()
        };
        assert_eq!(out, format!("{expected}\nOk(())\n"), "{path}");
    }
    assert_eq!(fs::read(base.join("real/f")).unwrap(), b"abc");
    for path in ["real/f", "./real//f", "real/./f"] {
        let body = format!("await fs.write_at({path:?}, 1, [90])?");
        assert_eq!(run(base, all(None), &body), "Ok(())\n", "{path}");
        assert_eq!(fs::read(base.join("real/f")).unwrap(), b"aZc", "{path}");
        fs::write(base.join("real/f"), "abc").unwrap();
    }
}

/// The frozen checker sees the new operations as declarations, so the Rust
/// backend itself must find that a program needs the file runtime.
#[test]
fn a_program_with_only_a_new_operation_carries_the_file_runtime() {
    let lower = |source: &str| {
        let program = load_extended(source, |_| None).unwrap();
        let checked = check(&program).unwrap();
        (
            checked.lower_native().unwrap().0,
            checked.runtime_features().contains(&"files"),
        )
    };
    for (body, call) in [
        (
            r#"async fn main() -> Result[Unit, String] effects { Async, FileSystem } { await Fs.write_at("f", 0, [65]) }"#,
            r#"host::fs("Fs.write_at""#,
        ),
        (
            r#"
async fn all(r: FileReader) effects { Async, FileSystem } { let _ = await Task.all([r], 1, Fs.position) }
async fn main() -> Result[Unit, String] effects { Async, FileSystem } { await all(await Fs.open_reader("a")?); Ok(()) }"#,
            r#"host::fs("Fs.position""#,
        ),
        (
            r#"
struct Log { path: String }
impl Log {
  async fn mark(self: Log) -> Result[Unit, String] effects { Async, FileSystem } { await Fs.write_at(self.path, 0, [35]) }
}
async fn main() -> Result[Unit, String] effects { Async, FileSystem } { await Log { path: "f" }.mark() }"#,
            r#"host::fs("Fs.write_at""#,
        ),
    ] {
        let (code, files) = lower(body);
        assert!(code.contains("pub mod host {"), "{body}");
        assert!(code.contains(call), "{body}");
        assert!(!code.contains("unavailable file operation"), "{body}");
        assert!(files, "{body}");
    }
    let (code, files) = lower("async fn main() effects { Async, Console } { println(1) }");
    assert!(!code.contains("pub mod host {") && !files);
}
