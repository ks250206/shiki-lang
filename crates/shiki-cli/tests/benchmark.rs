//! ADR 0305. Avoid comparing absolute timings across machines.
#![cfg(not(target_family = "wasm"))]
use serde_json::{Value, json};
use std::{fs, path::Path, process::Command};

fn fixture() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("main.shiki"),
        r#"import std.bench
fn main() { assert false }
@bench fn add() {
  let x = bench.black_box(41)
  assert bench.black_box(x + 1) == 42
}
@bench fn excluded() { assert false }
"#,
    )
    .unwrap();
    dir
}

fn bench(dir: &Path, args: &[&str]) -> Value {
    let output = Command::new(env!("CARGO_BIN_EXE_shiki"))
        .current_dir(dir)
        .args(["bench", "main.shiki", "--filter", "add", "--format", "json"])
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "{args:?} {output:?}");
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["schemaVersion"], 1);
    for row in report["benchmarks"].as_array().unwrap() {
        assert_eq!(row["name"], "add");
        assert_eq!(row["samples"], 10);
        let ns = |key: &str| row[key].as_f64().unwrap();
        assert!(
            ns("minNs") > 0.0
                && ns("minNs") <= ns("medianNs")
                && ns("medianNs") <= ns("p95Ns")
                && ns("p95Ns") <= ns("maxNs")
        );
        assert!((ns("opsPerSec") * ns("meanNs") - 1e9).abs() < 0.01);
    }
    report
}

#[test]
fn calibrates_and_compares_matching_medians() {
    let d = fixture();
    let dir = d.path();
    let mut base = bench(dir, &[]);
    assert_eq!(base["target"], "interpreter");
    let row = &mut base["benchmarks"][0];
    assert_eq!(row["warmup"], 3);
    assert!(row["iterations"].as_u64().unwrap() > 1);
    row["medianNs"] = json!(0.00001);
    fs::write(dir.join("base.json"), base.to_string()).unwrap();
    let report = bench(
        dir,
        &[
            "--target",
            "interpreter,jit",
            "--warmup",
            "0",
            "--iterations",
            "4",
            "--baseline",
            "base.json",
        ],
    );
    let rows = report["benchmarks"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["warmup"], 0);
    assert_eq!(rows[0]["iterations"], 4);
    assert_eq!(rows[0]["regression"], true);
    assert!(rows[0]["deltaPercent"].as_f64().unwrap() > 0.0);
    assert_eq!(rows[1]["target"], "jit");
    assert!(rows[1].get("deltaPercent").is_none());
    let output = Command::new(env!("CARGO_BIN_EXE_shiki"))
        .current_dir(dir)
        .args([
            "bench",
            "main.shiki",
            "--filter",
            "add",
            "--baseline",
            "base.json",
        ])
        .output()
        .unwrap();
    assert!(output.status.success());
    assert!(
        String::from_utf8(output.stdout)
            .unwrap()
            .contains("% regression")
    );
}

#[test]
fn rejects_bad_inputs_and_propagates_traps() {
    let d = fixture();
    for args in [
        ["--target", "invalid"],
        ["--target", "js,js"],
        ["--warmup", "-1"],
        ["--baseline", "main.shiki"],
        ["--filter", "excluded"],
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_shiki"))
            .current_dir(d.path())
            .args(["bench", "main.shiki"])
            .args(args)
            .output()
            .unwrap();
        assert!(!output.status.success(), "{args:?}");
    }
}

#[test]
#[ignore = "requires rustc, wasm32-wasip1 and Node.js 24"]
fn compiled_targets_run_selected_code() {
    let d = fixture();
    let targets = "native,wasm,wasm-gc,js";
    let report = bench(d.path(), &["--target", targets]);
    assert_eq!(report["target"], targets);
    let rows = report["benchmarks"].as_array().unwrap();
    assert_eq!(rows.len(), 4);
    for (r, t) in rows.iter().zip(targets.split(',')) {
        assert_eq!(r["target"], t);
        assert!(r["iterations"].as_u64().unwrap() > 1);
    }
}
