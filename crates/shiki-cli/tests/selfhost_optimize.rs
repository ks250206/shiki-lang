//! ADR 0374. Step-by-step L-BFGS-B, its effectful wrapper and the optimizers
//! from before it give the recorded output in the reference interpreter and
//! as a `--pipeline core` executable, which has no fallback.
#![cfg(not(target_family = "wasm"))]
#[path = "selfhost/stage1.rs"]
mod stage1;
use std::{
    fs,
    process::{Command, Output},
};

macro_rules! fixtures {
    ($($name:literal),* $(,)?) => {
        &[$((
            $name,
            include_str!(concat!("fixtures/optimize/", $name, ".shiki")),
            include_str!(concat!("fixtures/optimize/", $name, ".stdout")),
        )),*]
    };
}

// `existing.stdout` was recorded before ADR 0374 changed the module.
const FIXTURES: &[(&str, &str, &str)] = fixtures!["existing", "stepper", "effects"];

fn text(name: &str, out: Output) -> String {
    assert!(out.status.success(), "{name}: {out:?}");
    String::from_utf8(out.stdout).unwrap().replace("\r\n", "\n")
}

#[test]
fn interpreter_and_core_agree() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let stage = dir.join("stage1.exe");
    stage1::build(&stage);
    for &(name, source, expected) in FIXTURES {
        let file = format!("{name}.shiki");
        fs::write(dir.join(&file), source).unwrap();
        let expected = expected.replace("\r\n", "\n");
        let run = Command::new(env!("CARGO_BIN_EXE_shiki"))
            .current_dir(dir)
            .args(["run", &file])
            .output()
            .unwrap();
        assert_eq!(text(name, run), expected, "{name} interpreter");
        let exe = format!("{name}.exe");
        let build = Command::new(&stage)
            .current_dir(dir)
            .args(["build", &file, "--target", "native"])
            .args(["--pipeline", "core", "-o", &exe])
            .output()
            .unwrap();
        text(name, build);
        let run = Command::new(dir.join(&exe)).output().unwrap();
        assert_eq!(text(name, run), expected, "{name} native");
    }
}

/// The objective prints one line per call, so the recorded output shows that
/// the wrapper calls it once for each evaluation it reports.
#[test]
fn the_objective_runs_once_per_evaluation() {
    let (_, _, out) = FIXTURES[2];
    let lines: Vec<_> = out.lines().collect();
    let end = lines
        .iter()
        .position(|l| !l.starts_with("(\"call\""))
        .unwrap();
    assert!(
        lines[end].starts_with(&format!("(true, 29, {end}, ")),
        "{}",
        lines[end]
    );
    let points: std::collections::BTreeSet<_> = lines[..end].iter().collect();
    assert_eq!(points.len(), end, "a point was evaluated twice");
}
