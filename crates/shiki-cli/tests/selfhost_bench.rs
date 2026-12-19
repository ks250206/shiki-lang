//! ADR 0312. The Stage 2 benchmark subprocess must not need a Rust toolchain.
#![cfg(not(target_family = "wasm"))]
#[path = "selfhost/stage1.rs"]
mod stage1;
use std::{fs, process::Command};

#[test]
fn direct_wasi_benchmark() {
    if Command::new("wasmtime").arg("--version").output().is_err() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let seed = dir.path().join("compiler.exe");
    stage1::build(&seed);
    fs::write(
        dir.path().join("main.shiki"),
        r#"import std.bench
fn main() { assert false }
@bench fn add() { assert bench.black_box(1) + 1 == 2 }
@bench fn excluded() { assert false }
"#,
    )
    .unwrap();
    for target in ["wasm", "interpreter,wasm"] {
        let result = Command::new(env!("CARGO_BIN_EXE_shiki"))
            .current_dir(dir.path())
            .env("SHIKI_STAGE2_BIN", &seed)
            .env("RUSTC", "/nonexistent/rustc")
            .env("CARGO", "/nonexistent/cargo")
            .args([
                "bench",
                "main.shiki",
                "--target",
                target,
                "--filter",
                "add",
                "--iterations",
                "3",
                "--format=json",
            ])
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
        let json: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
        let rows = json["benchmarks"].as_array().unwrap();
        assert_eq!(rows.len(), target.split(',').count());
        let row = rows.last().unwrap();
        assert_eq!(row["samples"], 10);
        assert_eq!(row["iterations"], 3);
        assert_eq!(row["target"], "wasm");
        assert_eq!(row["name"], "add");
        assert!(row["medianNs"].as_f64().unwrap() > 0.0);
    }

    fs::write(dir.path().join("bad.json"), r#"{"ffi":true}"#).unwrap();
    let denied = Command::new(env!("CARGO_BIN_EXE_shiki"))
        .current_dir(dir.path())
        .env("SHIKI_STAGE2_BIN", &seed)
        .args([
            "bench",
            "main.shiki",
            "--target",
            "wasm",
            "--policy",
            "bad.json",
            "--format=json",
        ])
        .output()
        .unwrap();
    assert!(!denied.status.success());
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&denied.stderr).unwrap()["code"],
        "SHK-I005"
    );
}
