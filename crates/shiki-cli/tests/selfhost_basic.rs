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
];

const TRAPS: &str = include_str!("fixtures/native_basic/traps.shiki");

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
    fs::write(dir.join("traps.shiki"), TRAPS).unwrap();
    let exe = build(dir, "traps");
    let cases = TRAPS
        .lines()
        .filter(|line| line.trim_start().starts_with(|c: char| c.is_ascii_digit()))
        .count();
    assert_eq!(cases, 52);
    for case in 0..cases {
        let case = case.to_string();
        let expected = interpreter(dir, "traps", &[&case]);
        assert!(!expected.status.success(), "case {case} did not stop");
        let native = run(Command::new(&exe).current_dir(dir).arg(&case));
        same(&format!("case {case}"), &native, &expected);
    }
}
