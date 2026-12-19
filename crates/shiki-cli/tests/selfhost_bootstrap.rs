//! ADR 0302. CI runs the full driver separately so its artifacts survive failure.
#![cfg(not(target_family = "wasm"))]
use std::process::Command;

fn python() -> Command {
    let mut cmd = Command::new(if cfg!(windows) { "python" } else { "python3" });
    cmd.current_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
        .arg("-B");
    cmd
}

#[test]
fn stage3_bootstrap() {
    assert!(
        python()
            .arg("scripts/selfhost_bootstrap.py")
            .args(["--keep-stage1", "target/selfhost-bootstrap/stage1"])
            .args((!cfg!(debug_assertions)).then_some("--release"))
            .status()
            .unwrap()
            .success()
    );
}

#[test]
fn first_difference() {
    assert!(
        python()
            .args([
                "-m",
                "unittest",
                "discover",
                "-s",
                "scripts",
                "-p",
                "test_selfhost_bootstrap.py"
            ])
            .status()
            .unwrap()
            .success()
    );
}
