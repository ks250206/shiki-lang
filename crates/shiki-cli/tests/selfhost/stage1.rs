//! Use a fresh compiler built by this CI job, or build one for a standalone test.
use std::{fs, path::Path, process::Command};

pub fn build(output: &Path) {
    if let Some(source) = std::env::var_os("SHIKI_TEST_STAGE1") {
        fs::copy(source, output).unwrap();
        return;
    }
    assert!(
        Command::new(env!("CARGO"))
            .args(["run", "--locked", "-p", "shiki-cli", "--example", "stage1"])
            .args((!cfg!(debug_assertions)).then_some("--release"))
            .arg("--")
            .arg(output)
            .status()
            .unwrap()
            .success()
    );
}
