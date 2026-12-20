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

    fs::write(
        dir.path().join("cases.shiki"),
        r#"@bench fn checked() { assert 41.checked_add(1) == Some(42) }
@bench async fn uses_clock() effects { Async, Clock } {
  assert (await Clock.now_millis()).unwrap() > 0
}
"#,
    )
    .unwrap();
    fs::write(dir.path().join("clock.json"), r#"{"clock":true}"#).unwrap();
    let cli = std::path::Path::new(env!("CARGO_BIN_EXE_shiki"));
    for program in [cli, seed.as_path()] {
        let mut command = Command::new(program);
        if program == cli {
            command.env("SHIKI_STAGE2_BIN", &seed);
        }
        let output = command
            .current_dir(dir.path())
            .env("SHIKI_BENCH_DRIVER", cli)
            .env("RUSTC", "/nonexistent/rustc")
            .env("CARGO", "/nonexistent/cargo")
            .args([
                "bench",
                "cases.shiki",
                "--target",
                "wasm",
                "--policy",
                "clock.json",
                "--iterations",
                "2",
                "--format=json",
            ])
            .output()
            .unwrap();
        assert!(output.status.success(), "{program:?} {output:?}");
        let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        let rows = report["benchmarks"].as_array().unwrap();
        assert_eq!(rows.len(), 2);
        for name in ["checked", "uses_clock"] {
            assert!(
                rows.iter()
                    .any(|r| r["name"] == name && r["samples"] == 10 && r["target"] == "wasm")
            );
        }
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
