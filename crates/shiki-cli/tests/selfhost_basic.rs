//! Issue #657. The basic operations of the guide work with
//! `--target native --pipeline core`. Every program must print what the
//! reference interpreter prints, and an operation that stops the program must
//! report the same message at the same position. The bundled interpreter that
//! `auto` can fall back to never counts: each build asserts its route.
#![cfg(not(target_family = "wasm"))]
#[path = "support/normalization.rs"]
mod normalization;
#[path = "selfhost/stage1.rs"]
mod stage1;
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    sync::OnceLock,
};

macro_rules! fixtures {
    ($($name:literal),* $(,)?) => {
        &[$(($name, include_str!(concat!("fixtures/native_basic/", $name, ".shiki")))),*]
    };
}

const PROGRAMS: &[(&str, &str)] = fixtures![
    "ten",
    "ordering",
    "integers",
    "floats",
    "fixed",
    "iterators",
    "arrays",
    "collections",
    "options",
    "strings",
    "format",
    "time",
    "hash",
    "image",
    "exact",
    "language",
    "quantity",
    "views",
    "conversions",
    "callbacks",
    "u64",
    "display",
    "access",
    "matching",
    "compress",
    "dispatch",
    "priorities",
    "normalization",
    "numeric_normalization",
];

/// Programs whose first argument selects a case. Every case stops.
const TRAPS: &[(&str, &str)] = fixtures!["traps", "diverging", "interleaving"];

/// Named arguments are syntax that only the self-hosted frontend knows.
const NAMED: &str = r#"import std.image as image

fn main() effects { Console } {
  println(image.decode(bytes: [0]).map(fn(im) { im.width }))
  println(image.rgb(width: 4097, height: 1, pixels: Array.filled(12291, 0)).map(fn(im) { im.width }))
  println(image.rgb(width: 300, height: 300, pixels: Array.filled(270000, 0)).map(fn(im) { im.width }))
  println(image.rgb(width: 2, height: 1, pixels: [1, 2, 3, 4, 5, 6]).map(fn(im) { image.gray(im: im).unwrap().pixels }))
}
"#;

fn compiler() -> &'static Path {
    static STAGE: OnceLock<(tempfile::TempDir, PathBuf)> = OnceLock::new();
    &STAGE
        .get_or_init(|| {
            let dir = tempfile::tempdir().unwrap();
            let exe = dir.path().join("stage1.exe");
            stage1::build(&exe);
            (dir, exe)
        })
        .1
}

fn run(cmd: &mut Command) -> Output {
    cmd.stdin(Stdio::null()).output().unwrap()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn build(dir: &Path, name: &str) -> PathBuf {
    let trace = dir.join(format!("{name}.trace"));
    let exe = dir.join(format!("{name}.exe"));
    let o = run(Command::new(compiler())
        .current_dir(dir)
        .args(["build", &format!("{name}.shiki"), "--target", "native"])
        .args(["--pipeline", "core", "-o"])
        .arg(&exe)
        .env("SHIKI_PIPELINE_TRACE", &trace));
    assert!(o.status.success(), "{name}: {}", text(&o.stderr));
    let route = fs::read_to_string(trace).unwrap();
    for key in ["\"frontend\":\"stage2\"", "\"actualRoute\":\"core\""] {
        assert!(route.contains(key), "{name}: {route}");
    }
    exe
}

fn interpreter(dir: &Path, name: &str, args: &[&str]) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_shiki"));
    cmd.current_dir(dir)
        .args(["run", &format!("{name}.shiki")])
        .args((!args.is_empty()).then_some("--"))
        .args(args);
    run(&mut cmd)
}

fn same(label: &str, native: &Output, expected: &Output) {
    assert_eq!(text(&native.stdout), text(&expected.stdout), "{label}");
    assert_eq!(text(&native.stderr), text(&expected.stderr), "{label}");
    assert_eq!(native.status.code(), expected.status.code(), "{label}");
}

#[test]
fn programs_match_the_interpreter() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    for (name, source) in PROGRAMS {
        fs::write(dir.join(format!("{name}.shiki")), source).unwrap();
        let expected = interpreter(dir, name, &[]);
        assert!(expected.status.success(), "{name}: {expected:?}");
        let exe = build(dir, name);
        same(name, &run(Command::new(exe).current_dir(dir)), &expected);
    }
}

/// All 20,171 rows of the official conformance test, Hangul included, in a
/// program that prints the number of wrong results (ADR 0385). The interpreter
/// and native code share the tables, so there is no version to allow for.
#[test]
fn normalization_passes_the_official_rows() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(
        dir.join("rows.shiki"),
        normalization::program(&normalization::rows()),
    )
    .unwrap();
    let expected = interpreter(dir, "rows", &[]);
    assert_eq!(text(&expected.stderr), "");
    assert_eq!(text(&expected.stdout), "0\n");
    let exe = build(dir, "rows");
    same("rows", &run(Command::new(exe).current_dir(dir)), &expected);
}

/// Stage 2 writes the JavaScript of a package itself, and the provider call
/// reaches the engine's `normalize` (ADR 0385).
#[test]
fn normalization_in_direct_javascript_matches_the_interpreter() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let fixture = include_str!("fixtures/native_basic/normalization.shiki");
    fs::write(dir.join("forms.shiki"), fixture).unwrap();
    let expected = interpreter(dir, "forms", &[]);
    let o = run(Command::new(compiler()).current_dir(dir).args([
        "build",
        "forms.shiki",
        "--target",
        "js",
        "-o",
        "forms.mjs",
    ]));
    assert!(o.status.success(), "{}", text(&o.stderr));
    let node = run(Command::new("node").current_dir(dir).arg("forms.mjs"));
    same("forms", &node, &expected);
}

/// The JIT has no providers. Stage 2 itself refuses the program with the code
/// that the host driver uses, before the first line is printed.
#[test]
fn the_jit_refuses_a_program_that_normalizes() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let fixture = include_str!("fixtures/native_basic/numeric_normalization.shiki");
    fs::write(dir.join("mixed.shiki"), fixture).unwrap();
    let trace = dir.join("trace");
    let refused = |format: &[&str]| {
        let _ = fs::remove_file(&trace);
        let o = run(Command::new(compiler())
            .current_dir(dir)
            .args(["run", "mixed.shiki", "--target", "jit"])
            .args(format)
            .env("SHIKI_PIPELINE_TRACE", &trace));
        assert_eq!((o.status.code(), &*text(&o.stdout)), (Some(1), ""));
        let route = fs::read_to_string(&trace).unwrap();
        for key in [
            "\"actualRoute\":\"unsupported\"",
            "\"reason\":\"core_unsupported\"",
            "\"feature\":\"provider call\"",
        ] {
            assert!(route.contains(key), "{route}");
        }
        text(&o.stderr)
    };
    let plain = refused(&[]);
    assert!(plain.contains(": error[SHK-B001]: "), "{plain}");
    assert!(plain.contains("provider call"), "{plain}");
    let json = refused(&["--format=json"]);
    assert!(json.contains("\"code\":\"SHK-B001\""), "{json}");
}

/// The tables belong to a domain of their own in the archive.
#[test]
fn only_a_program_that_normalizes_links_the_tables() {
    use object::{Object, ObjectSymbol, SymbolKind};
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let linked = |name: &str, body: &str| {
        let source = format!(
            "import std.text\nimport std.bytes\nfn main() effects {{ Console }} {{ println({body}) }}\n"
        );
        fs::write(dir.join(format!("{name}.shiki")), source).unwrap();
        let binary = fs::read(build(dir, name)).unwrap();
        // GNU ld --gc-sections removes every unreferenced section but can leave
        // a zero-byte STT_FILE entry in .symtab/.strtab when another symbol in
        // the same archive CGU is pulled in. Check live defined symbols when a
        // symbol table is present, and fall back to scanning raw bytes on PE.
        if let Ok(parsed) = object::File::parse(&*binary)
            && parsed.symbols().next().is_some()
        {
            return parsed.symbols().any(|s| {
                s.section_index().is_some()
                    && s.kind() != SymbolKind::File
                    && s.name().is_ok_and(|n| {
                        n.contains("unicode_normalization")
                            || n.contains("shiki_provider_v1_packet_unicode")
                    })
            });
        }
        let symbol = b"unicode_normalization";
        binary.windows(symbol.len()).any(|w| w == symbol)
    };
    assert!(linked("used", r#"text.nfc("a").unwrap()"#));
    assert!(!linked(
        "other",
        r#"bytes.base64([1]).unwrap() + text.to_snake_case("aB")"#
    ));
}

#[test]
fn traps_report_the_same_message_and_position() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let mut counts = vec![];
    for (name, source) in TRAPS {
        fs::write(dir.join(format!("{name}.shiki")), source).unwrap();
        let exe = build(dir, name);
        let cases = source
            .lines()
            .filter_map(|line| line.split_once(" => "))
            .filter(|(case, _)| case.trim().parse::<usize>().is_ok())
            .count();
        counts.push(cases);
        for case in 0..cases {
            let case = case.to_string();
            let expected = interpreter(dir, name, &[&case]);
            assert!(!expected.status.success(), "{name} {case} did not stop");
            let native = run(Command::new(&exe).current_dir(dir).arg(&case));
            same(&format!("{name} {case}"), &native, &expected);
        }
    }
    assert_eq!(counts, [52, 78, 17]);
}

#[test]
fn image_functions_take_named_arguments() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(dir.join("named.shiki"), NAMED).unwrap();
    let exe = build(dir, "named");
    let output = run(Command::new(exe).current_dir(dir));
    assert_eq!(text(&output.stderr), "");
    let limit = "Err(\"expected positive dimensions up to 4096, at most 65536 pixels\")\n";
    assert_eq!(
        text(&output.stdout),
        format!("Err(\"invalid image format\")\n{limit}{limit}Ok([2, 2, 2, 5, 5, 5])\n")
    );
}
