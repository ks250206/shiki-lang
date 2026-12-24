//! #685, ADR 0376. `std.process.start` on the interpreter. `selfhost_process.rs`
//! compares the same programs with Native Core.
#![cfg(any(target_os = "linux", target_os = "macos"))]
#[path = "process/mod.rs"]
mod process;
use process::*;
use std::{path::Path, process::Command};

fn interpreter(_: &Path, name: &str) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_shiki"));
    cmd.args(["run", &format!("{name}.shiki")]);
    cmd
}

fn with(check: impl Fn(&Path)) {
    let dir = tempfile::tempdir().unwrap();
    sources(dir.path());
    check(dir.path());
}

#[test]
fn started_children_keep_to_their_grant() {
    with(|dir| {
        assert_eq!(
            starts(dir, &interpreter),
            include_str!("fixtures/process/start.stdout")
        )
    });
}

#[test]
fn no_child_outlives_its_owner() {
    with(|dir| {
        assert_eq!(
            lifetimes(dir, &interpreter),
            include_str!("fixtures/process/lifetime.stdout")
        )
    });
}

#[test]
fn no_child_outlives_the_program() {
    with(|dir| ends(dir, &interpreter));
}

#[test]
fn policies_are_checked_before_the_program_starts() {
    with(|dir| invalid_policies(dir, &interpreter));
}
