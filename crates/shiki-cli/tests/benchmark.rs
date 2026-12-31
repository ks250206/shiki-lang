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
    let mut base = bench(dir, &["--target", "interpreter"]);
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
            "--target",
            "interpreter",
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

#[test]
fn core_js_sinks_user_argument() {
    let d = tempfile::tempdir().unwrap();
    fs::write(
        d.path().join("main.shiki"),
        "import std.bench\nfn main() { assert bench.black_box(1.5) == 1.5 }",
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_shiki"))
        .current_dir(d.path())
        .args(["build", "main.shiki", "--target", "js", "-o", "bench.mjs"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let js = fs::read_to_string(d.path().join("bench.mjs")).unwrap();
    assert!(
        js.contains("benchSink.set(benchSink, args[0]);")
            || js.contains("benchSink.set(benchSink, $r0);")
    );
}

#[test]
fn imported_benchmark_runs_on_all_targets() {
    let d = tempfile::tempdir().unwrap();
    fs::write(
        d.path().join("main.shiki"),
        "import helper\nfn main() { assert false }",
    )
    .unwrap();
    // JIT rejects F64 at Core verification. Exercise the same imported entry
    // on all six engines, then force legacy lowering where F64 is supported.
    for (targets, value) in [
        ("interpreter,jit,native,wasm,wasm-gc,js", "41"),
        ("interpreter,native,wasm,wasm-gc,js", "1.5"),
    ] {
        fs::write(d.path().join("helper.shiki"), format!("module helper\nimport std.bench\n@bench fn add() {{ assert bench.black_box({value}) == {value} }}")).unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_shiki"))
            .current_dir(d.path())
            .args([
                "bench",
                "main.shiki",
                "--target",
                targets,
                "--iterations",
                "1",
                "--format=json",
            ])
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let report: Value = serde_json::from_slice(&output.stdout).unwrap();
        let rows = report["benchmarks"].as_array().unwrap();
        assert_eq!(rows.len(), targets.split(',').count());
        for (row, target) in rows.iter().zip(targets.split(',')) {
            assert_eq!(row["target"], target);
            assert_eq!(row["name"], "helper.add");
        }
    }
}

#[test]
fn tiny_baseline_and_explicit_text_formats() {
    let d = fixture();
    fs::write(d.path().join("tiny.json"), r#"{"schemaVersion":1,"benchmarks":[{"target":"interpreter","name":"add","medianNs":1e-320}]}"#).unwrap();
    let report = bench(
        d.path(),
        &[
            "--target",
            "interpreter",
            "--baseline",
            "tiny.json",
            "--iterations",
            "1",
        ],
    );
    let row = &report["benchmarks"][0];
    assert_eq!(row.get("deltaPercent"), Some(&Value::Null));
    assert_eq!(row["regression"], true);
    for format in [&["--format", "text"][..], &["--format=text"]] {
        let out = Command::new(env!("CARGO_BIN_EXE_shiki"))
            .current_dir(d.path())
            .args([
                "bench",
                "main.shiki",
                "--filter",
                "add",
                "--iterations",
                "1",
            ])
            .args(format)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        assert!(out.stdout.starts_with(b"target name "));
    }
}

#[test]
fn frozen_seed_explains_budgets_and_keeps_plain_native_rows() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("main.shiki");
    let run = |target: &str| {
        Command::new(env!("CARGO_BIN_EXE_shiki"))
            .env("SHIKI_FRONTEND", "stage0")
            .current_dir(dir.path())
            .args([
                "bench",
                "main.shiki",
                "--target",
                target,
                "--check-budget",
                "--iterations",
                "1",
                "--json",
            ])
            .output()
            .unwrap()
    };
    fs::write(&input, "@bench fn plain() {}").unwrap();
    let out = run("native");
    assert!(out.status.success(), "{out:?}");
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(doc["benchmarks"][0]["name"], "plain");
    assert!(doc["benchmarks"][0].get("budget").is_none());
    let out = run("jit");
    assert!(!out.status.success());
    assert!(
        String::from_utf8(out.stderr)
            .unwrap()
            .contains("requires --target native")
    );
    fs::write(&input, "@bench @budget(allocs = 0) fn plain() {}").unwrap();
    let out = run("native");
    assert!(!out.status.success());
    let diagnostic: Value = serde_json::from_slice(&out.stderr).unwrap();
    let message = diagnostic["message"].as_str().unwrap();
    assert!(message.contains("@budget") && message.contains("Stage 2"));
}

#[test]
fn js_async_host_entry_points_load_policy_helpers() {
    let dir = tempfile::tempdir().unwrap();
    for entry in ["async fn main", "@bench async fn add"] {
        let source = format!(
            "{entry}() effects {{ Async, Clock, Console }} {{ println((await Clock.now_millis()).unwrap()) }}"
        );
        fs::write(dir.path().join("main.shiki"), source).unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_shiki"))
            .current_dir(dir.path())
            .args([
                "bench",
                "main.shiki",
                "--target",
                "js",
                "--iterations",
                "1",
                "--format",
                "json",
            ])
            .output()
            .unwrap();
        assert!(out.status.success(), "{entry}: {out:?}");
        let report: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(report["benchmarks"][0]["samples"], 10);
    }
}

#[test]
fn javascript_benchmark_requires_core() {
    let d = fixture();
    let trace = d.path().join("trace.jsonl");
    for pipeline in ["auto", "core", "legacy"] {
        let _ = fs::remove_file(&trace);
        let out = Command::new(env!("CARGO_BIN_EXE_shiki"))
            .current_dir(d.path())
            .env("SHIKI_PIPELINE_TRACE", &trace)
            .args([
                "bench",
                "main.shiki",
                "--filter",
                "add",
                "--iterations",
                "1",
                "--target",
                "js",
                "--format=json",
                "--pipeline",
                pipeline,
            ])
            .output()
            .unwrap();
        let row: Value = serde_json::from_slice(&fs::read(&trace).unwrap_or_default())
            .unwrap_or_else(|_| panic!("{pipeline} {out:?}"));
        assert_eq!(row["target"], "js");
        assert_eq!(row["requestedPipeline"], pipeline);
        assert!(
            !row["events"]
                .as_array()
                .unwrap()
                .iter()
                .any(|event| event["event"] == "handoff")
        );
        if pipeline == "legacy" {
            assert!(!out.status.success());
            let d: Value = serde_json::from_slice(&out.stderr).unwrap();
            assert_eq!(d["code"], "SHK-B001");
            assert_eq!(row["actualRoute"], "unsupported");
        } else {
            assert!(out.status.success(), "{out:?}");
            assert_eq!(row["actualRoute"], "core");
            let report: Value = serde_json::from_slice(&out.stdout).unwrap();
            assert_eq!(report["benchmarks"][0]["name"], "add");
        }
    }
}

#[test]
fn javascript_benchmarks_use_stage2_for_recursion_and_numeric_operations() {
    if !cfg!(shiki_embedded_stage2)
        && std::env::var_os("SHIKI_STAGE2_BIN").is_none()
        && std::env::var_os("SHIKI_TEST_STAGE2").is_none()
    {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("main.shiki"),
        r#"fn main() { assert false }
fn down(n: Int) -> Int decreases n { if n == 0 { 0 } else { down(n - 1) } }
@bench fn add() {
  assert down(4) == 0
  assert -8 >> 1 == -4
  assert Tensor[F64, 1, 2].from_csv("1,2").is_ok()
  assert 0.1f16 + 0.2f16 == 0.2998046875f16
  assert 0.2bf16 == 0.2.to_bf16()
  assert (255u8).wrapping_add(1u8) == 0u8
  assert (255u8).saturating_add(1u8) == 255u8
  assert (3i32).pow(3) == 27i32
  assert (6u8).clamp(1u8, 4u8) == 4u8
  assert (1u8).max(2u8) == 2u8
  assert (-6i32).signum() == -1i32
  assert (15u8).count_ones() == 4
  assert (255u8).checked_add(1u8).is_none()
  assert (18446744073709551615u64).count_ones() == 64
  assert 18446744073709551615i128 > 0i128
}
"#,
    )
    .unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_shiki"));
    if !cfg!(shiki_embedded_stage2)
        && let Some(binary) = std::env::var_os("SHIKI_TEST_STAGE2")
    {
        cmd.env("SHIKI_STAGE2_BIN", fs::canonicalize(binary).unwrap());
    }
    let trace = dir.path().join("trace.jsonl");
    let out = cmd
        .current_dir(dir.path())
        .env("SHIKI_PIPELINE_TRACE", &trace)
        .args([
            "bench",
            "main.shiki",
            "--target",
            "js",
            "--pipeline",
            "core",
            "--iterations",
            "1",
            "--format=json",
        ])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["benchmarks"][0]["samples"], 10);
    let row: Value = serde_json::from_slice(&fs::read(trace).unwrap()).unwrap();
    assert_eq!(row["frontend"], "stage2", "{row}");
    assert_eq!(row["actualRoute"], "core", "{row}");
}
