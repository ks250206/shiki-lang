//! Tools over `@bitfield` and `@packet` records (ADR 0108). Their generated
//! code has synthetic spans with no source text: no tool may slice the
//! source with them, list them, or report them.
use serde_json::Value;
use std::{fs, path::Path, process::Command};

fn shiki(dir: &Path, args: &[&str]) -> (bool, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_shiki"))
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap();
    (
        out.status.success(),
        String::from_utf8(out.stdout).unwrap(),
        String::from_utf8(out.stderr).unwrap(),
    )
}

/// Multi-byte comments around and inside the layouts: an offset counted
/// into the declaration would split a character.
const UTF8: &str = "// ヘッダー：日本語のコメント
@bitfield(U8, lsb0)
pub struct Flags {
  pub a: Bool, // 旗
  @bits(3) pub b: U8,
}

// パケット
@packet
pub struct Frame {
  pub flags: Flags,
  pub length: U16Be,
}

/// 長さを返す
fn length(f: Frame) -> U16 {
  f.length
}

fn main() effects { Console } {
  let f = Frame { flags: Flags.try_from(true, 5).unwrap(), length: 300 }
  println(f.to_bytes())
  println(Frame.from_bytes(f.to_bytes()).unwrap() == f)
  println(length(f))
}
";

/// Decode the segments of a Source Map v3 `mappings` string into
/// `(source, line, column)` triples.
fn mappings(text: &str) -> Vec<(i64, i64, i64)> {
    let digit = |c: char| {
        "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/"
            .find(c)
            .unwrap() as i64
    };
    let mut state = [0i64; 3];
    let mut out = vec![];
    for line in text.split(';') {
        for segment in line.split(',').filter(|s| !s.is_empty()) {
            let mut values = vec![];
            let (mut value, mut shift) = (0, 0);
            for c in segment.chars() {
                let d = digit(c);
                value += (d & 31) << shift;
                shift += 5;
                if d & 32 == 0 {
                    values.push(if value & 1 == 1 {
                        -(value >> 1)
                    } else {
                        value >> 1
                    });
                    (value, shift) = (0, 0);
                }
            }
            for (state, delta) in state.iter_mut().zip(&values[1..]) {
                *state += delta;
            }
            out.push((state[0], state[1], state[2]));
        }
    }
    out
}

#[test]
fn javascript_source_maps_stay_inside_the_source() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("main.shiki"), UTF8).unwrap();
    let (ok, _, err) = shiki(
        dir.path(),
        &["build", "main.shiki", "--target", "js", "-o", "out.js"],
    );
    assert!(ok, "{err}");
    let map: Value =
        serde_json::from_str(&fs::read_to_string(dir.path().join("out.js.map")).unwrap()).unwrap();
    let lines: Vec<&str> = UTF8.lines().collect();
    let segments = mappings(map["mappings"].as_str().unwrap());
    assert!(!segments.is_empty());
    for (source, line, column) in segments {
        assert_eq!(source, 0);
        let line = usize::try_from(line).unwrap();
        assert!(line < lines.len(), "line {line}");
        let utf16 = lines[line].encode_utf16().count();
        assert!(usize::try_from(column).unwrap() <= utf16, "{line}:{column}");
    }
}

#[test]
fn lint_and_doc_list_only_written_functions() {
    let dir = tempfile::tempdir().unwrap();
    // Only pub items are documented.
    fs::write(
        dir.path().join("main.shiki"),
        UTF8.replace("fn length", "pub fn length"),
    )
    .unwrap();
    // A single-field bitfield: its `with_x` ignores `self`.
    fs::write(
        dir.path().join("only.shiki"),
        "fn main() {}\n@bitfield(U8, lsb0)\nstruct Only { @bits(4) x: U8 }\n",
    )
    .unwrap();
    for file in ["main.shiki", "only.shiki"] {
        let (ok, out, err) = shiki(dir.path(), &["lint", file, "--format", "json"]);
        assert!(ok, "{file}: {out}{err}");
        let report: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(
            report["diagnostics"],
            serde_json::json!([]),
            "{file}: {out}"
        );
        let (ok, out, err) = shiki(dir.path(), &["doc", file, "--format", "json"]);
        assert!(ok, "{file}: {err}");
        let report: Value = serde_json::from_str(&out).unwrap();
        let names: Vec<_> = report["functions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| f["name"].as_str().unwrap().to_owned())
            .collect();
        let expected: &[&str] = if file == "main.shiki" {
            &["length"]
        } else {
            &[]
        };
        assert_eq!(names, expected, "{file}: {out}");
        assert!(out.contains("長さを返す") || file == "only.shiki", "{out}");
    }
    // The text format renders the same entries.
    let (ok, out, err) = shiki(dir.path(), &["doc", "main.shiki"]);
    assert!(ok, "{err}");
    assert!(
        !out.contains("to_bits") && !out.contains("Flags@") && !out.contains("Frame@"),
        "{out}"
    );
}

#[test]
fn interpreter_runs_layouts_next_to_multibyte_text() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("main.shiki"), UTF8).unwrap();
    let (ok, out, err) = shiki(dir.path(), &["run", "main.shiki"]);
    assert!(ok, "{err}");
    assert_eq!(out, "[11, 1, 44]\ntrue\n300\n");
}

/// Compact layouts in modules shorter than their generated code; the
/// differential suites run the same program on every backend.
#[test]
fn compact_modules_run_in_the_interpreter() {
    let main = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../examples/layouts/main.shiki"
    );
    let chain = Path::new(main).with_file_name("chain.shiki");
    // The module is shorter than the code generated for it.
    assert!(fs::read_to_string(chain).unwrap().len() < 128);
    let (ok, out, err) = shiki(Path::new("."), &["run", main]);
    assert!(ok, "{err}");
    assert_eq!(
        out,
        "[1, 2]\n2\ntrue\nErr(\"A: expected 29 bytes, got 28\")\n[13, 2, 1]\ntrue\nErr(\"B: unused bits must be zero (mask 0xf0)\")\n[11, 1, 44]\ntrue\n"
    );
}

#[test]
fn wit_export_skips_synthetic_layout_helpers() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("lib.shiki"),
        r#"@bitfield(U8, lsb0)
pub struct Flags { @bits(4) pub lo: U8 }

@packet
pub struct Frame { pub a: U8, pub b: U16Be }

pub fn measure(x: Int) -> Int { x + 1 }
"#,
    )
    .unwrap();
    let (ok, out, err) = shiki(dir.path(), &["build", "lib.shiki", "--target", "wit"]);
    assert!(ok, "{out}{err}");
    let wit = fs::read_to_string(dir.path().join("lib.wit")).unwrap();
    assert!(wit.contains("measure"), "{wit}");
    assert!(!wit.contains('@'), "{wit}");
}

/// Generated parameters and locals never collide with a source name:
/// `import std.bytes` next to a packet, and aliases named like the locals
/// of derived comparisons (#247).
#[test]
fn generated_code_is_hygienic_next_to_import_aliases() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("main.shiki"),
        r#"import std.bytes
import std.math as other
import std.text as c

@bitfield(U8, msb0)
pub struct Flags {
  @bits(1) pub ack: Bool,
  @bits(3) pub kind: U8,
}

@packet
pub struct Header {
  pub magic: U16Be,
  pub flags: Flags,
}

@derive(Eq, Ord)
enum Level { Low(Int), High(Int, Int) }

@derive(Eq, Ord)
struct Version { major: Int, minor: Int }

fn main() effects { Console } {
  let flags = Flags.try_from(true, 5u8).unwrap()
  let header = Header { magic: 0x534Bu16, flags: flags }
  println(bytes.hex(header.to_bytes()))
  println(Header.from_bytes(header.to_bytes()).unwrap() == header)
  println(Header.from_bytes([1]))
  println(Flags.from_bits(flags.to_bits()).unwrap() == flags)
  println(flags.with_kind(9u8))
  println(Level.High(1, 2) < Level.High(1, 3))
  println(Version { major: 1, minor: 2 } < Version { major: 1, minor: 10 })
  println(other.pi() > 3.0)
  println(c.to_snake_case("AbC"))
}
"#,
    )
    .unwrap();
    let expected = "Ok(\"534bd0\")\ntrue\nErr(\"Header: expected 3 bytes, got 1\")\ntrue\n\
                    Err(\"Flags.kind: value does not fit in 3 bits\")\ntrue\ntrue\ntrue\nab_c\n";
    for target in ["interpreter", "js"] {
        let (ok, out, err) = shiki(dir.path(), &["run", "main.shiki", "--target", target]);
        assert!(ok, "{target}: {err}");
        assert_eq!(out, expected, "{target}");
    }
}
