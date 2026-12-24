//! Issue #657. The basic operations of the guide work with
//! `--target native --pipeline core`. Every program must print what the
//! reference interpreter prints, and an operation that stops the program must
//! report the same message at the same position. The bundled interpreter that
//! `auto` can fall back to never counts: each build asserts its route.
#![cfg(not(target_family = "wasm"))]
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
    "user_traits",
    "hash_values",
    "parse",
    "halves",
];

/// Programs whose first argument selects a case. Every case stops.
const TRAPS: &[(&str, &str)] = fixtures!["traps", "diverging", "interleaving", "copies"];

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
    assert_eq!(counts, [52, 78, 17, 12]);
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

/// A failed build leaves the file of an earlier one as it was.
fn refused(dir: &Path, name: &str, pipeline: &str, fault: &str) -> (Output, String) {
    let trace = dir.join("refused.trace");
    let _ = fs::remove_file(&trace);
    let old = dir.join("refused.exe");
    fs::write(&old, "old").unwrap();
    let o = run(Command::new(compiler())
        .current_dir(dir)
        .args(["build", name, "--target", "native", "-o", "refused.exe"])
        .args(["--pipeline", pipeline])
        .env("SHIKI_NO_CACHE", "1")
        .env("SHIKI_TEST_CORE_FAULT", fault)
        .env("SHIKI_PIPELINE_TRACE", &trace));
    assert_eq!(o.status.code(), Some(1), "{name} {pipeline}: {o:?}");
    assert_eq!(fs::read(old).unwrap(), b"old", "{name} {pipeline}");
    (o, fs::read_to_string(trace).unwrap_or_default())
}

/// The interpreter could be wrong too, so state the place itself.
#[test]
fn traps_in_copied_bodies_name_the_place_in_the_source() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let (name, source) = TRAPS[3];
    fs::write(dir.join("copies.shiki"), source).unwrap();
    let exe = build(dir, name);
    for case in 0..12 {
        let marker = format!("({} + 100 / ", case % 6);
        let marker = if source.contains(&marker) {
            marker
        } else {
            format!("[{} + 100 / ", case % 6)
        };
        assert_eq!(source.matches(&marker).count(), 1, "{marker}");
        let at = source.find(&marker).unwrap() + marker.find("100").unwrap();
        let start = source[..at].rfind('\n').map_or(0, |i| i + 1);
        let line = source[..at].matches('\n').count() + 1;
        let column = source[start..at].chars().count() + 1;
        let native = run(Command::new(&exe).current_dir(dir).arg(case.to_string()));
        let place = format!("copies.shiki:{line}:{column}: ");
        assert!(
            text(&native.stderr).starts_with(&place),
            "{case}: expected {place}, found {}",
            text(&native.stderr)
        );
    }
}

/// A native build copies blanket impls before the parser reports an error.
#[test]
fn a_blanket_impl_without_a_bound_is_a_syntax_error() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    for bound in ["", " ", " +", " A +", " + A"] {
        let head = format!("impl[T:{bound}] B for T");
        let source = format!(
            "trait A {{ fn a(self: Self) -> Int }}\ntrait B {{ fn b(self: Self) -> Int }}\n{head} {{ fn b(self: Self) -> Int {{ 1 }} }}\nimpl A for Int {{ fn a(self: Self) -> Int {{ self }} }}\nfn main() effects {{ Console }} {{ println(1.b()) }}\n"
        );
        fs::write(dir.join("bound.shiki"), source).unwrap();
        for pipeline in ["core", "auto"] {
            let (o, _) = refused(dir, "bound.shiki", pipeline, "");
            let found = text(&o.stderr);
            assert!(
                found.starts_with("bound.shiki:3:") && found.contains("error[SHK-P"),
                "{head} {pipeline}: {found}"
            );
        }
    }
}

#[test]
fn a_refusal_keeps_the_earlier_executable() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(
        dir.join("wide.shiki"),
        "fn main() effects { Console } {\n  let x: I128 = 5i128\n  println(x)\n}\n",
    )
    .unwrap();
    for pipeline in ["core", "auto"] {
        let (o, trace) = refused(dir, "wide.shiki", pipeline, "");
        let found = text(&o.stderr);
        assert!(
            found.starts_with("wide.shiki:2:17: error[SHK-B001]"),
            "{pipeline}: {found}"
        );
        assert!(
            trace.contains("\"actualRoute\":\"unsupported\""),
            "{pipeline}: {trace}"
        );
    }
}

/// `parse` needs the prelude, but the first refusal does not say so. Invalid
/// Core from the second attempt is a bug of the compiler, not a refusal.
#[test]
fn a_compiler_bug_in_the_prelude_retry_is_loud() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(
        dir.join("retry.shiki"),
        "fn main() effects { Console } {\n  println(\"42\".parse[Int]())\n}\n",
    )
    .unwrap();
    build(dir, "retry");
    for pipeline in ["core", "auto"] {
        let (o, trace) = refused(dir, "retry.shiki", pipeline, "prelude-main-result");
        let found = text(&o.stderr);
        assert!(found.contains("error[SHK-B006]"), "{pipeline}: {found}");
        assert!(!found.contains("SHK-B001"), "{pipeline}: {found}");
        assert!(!trace.contains("unsupported"), "{pipeline}: {trace}");
    }
}
