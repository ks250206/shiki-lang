//! #685, ADR 0376. `std.process.start` in standalone binaries. The interpreter
//! is the reference for the output, and no child may outlive a program that
//! either of them runs.
#![cfg(any(target_os = "linux", target_os = "macos"))]
#[path = "process/mod.rs"]
mod process;
#[path = "selfhost/stage1.rs"]
mod stage1;
use process::*;
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::OnceLock,
};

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

fn with(programs: &[&str], check: impl Fn(&Path)) {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    sources(dir);
    for name in programs {
        let trace = dir.join("trace");
        let output = Command::new(compiler())
            .current_dir(dir)
            .args(["build", &format!("{name}.shiki")])
            .args(["--target", "native", "--pipeline", "core", "-o", name])
            .env("SHIKI_PIPELINE_TRACE", &trace)
            .output()
            .unwrap();
        assert!(output.status.success(), "{name}: {output:?}");
        let route = fs::read_to_string(trace).unwrap();
        assert!(route.contains("\"actualRoute\":\"core\""), "{route}");
    }
    check(dir);
}

fn interpreter(_: &Path, name: &str) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_shiki"));
    cmd.args(["run", &format!("{name}.shiki")]);
    cmd
}

fn native(workers: usize) -> impl Fn(&Path, &str) -> Command {
    move |dir, name| {
        let mut cmd = Command::new(dir.join(name));
        cmd.env("SHIKI_ASYNC_WORKERS", workers.to_string());
        cmd
    }
}

#[test]
fn started_children_match_the_interpreter() {
    with(&["start"], |dir| {
        let expected = starts(dir, &interpreter);
        assert_eq!(expected, include_str!("fixtures/process/start.stdout"));
        for workers in [1, 4] {
            assert_eq!(starts(dir, &native(workers)), expected, "{workers} workers");
        }
    });
}

#[test]
fn no_native_child_outlives_its_owner() {
    with(&["lifetime"], |dir| {
        let expected = lifetimes(dir, &interpreter);
        assert_eq!(expected, include_str!("fixtures/process/lifetime.stdout"));
        for workers in [1, 4] {
            assert_eq!(
                lifetimes(dir, &native(workers)),
                expected,
                "{workers} workers"
            );
        }
    });
}

#[test]
fn no_native_child_outlives_the_program() {
    with(&["ends"], |dir| ends(dir, &native(2)));
}

#[test]
fn native_programs_check_the_policy_first() {
    with(&["quiet"], |dir| invalid_policies(dir, &native(2)));
}
