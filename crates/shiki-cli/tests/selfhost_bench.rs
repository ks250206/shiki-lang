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

// ADR 0429. The Stage 0 seed stays frozen. Exercise both the distributed
// dispatch path and the standalone compiler against the same Native driver.
#[test]
fn native_budget() {
    use serde_json::{Value, json};
    let dir = tempfile::tempdir().unwrap();
    let seed = dir.path().join("compiler.exe");
    stage1::build(&seed);
    let cli = std::path::Path::new(env!("CARGO_BIN_EXE_shiki"));
    let write = |source: &str| fs::write(dir.path().join("main.shiki"), source).unwrap();
    let run = |program: &std::path::Path, args: &[&str], success: bool| {
        let mut command = Command::new(program);
        if program == cli {
            command.env("SHIKI_STAGE2_BIN", &seed);
        }
        let out = command
            .current_dir(dir.path())
            .args(["bench", "main.shiki"])
            .args(args)
            .output()
            .unwrap();
        assert_eq!(
            out.status.success(),
            success,
            "{program:?} {args:?} {out:?}"
        );
        out
    };
    let fixture = r#"import std.bench
@bench @budget(allocs = 0, copy_bytes = 0) @no_alloc
fn scalar() { assert 6 * 7 == 42 }
// ADR 0420. Literals have static owners. Concatenating at run time
// creates a fresh string and copies its single byte.
@bench @budget(allocs = 0, copy_bytes = 0)
fn literal() { let _ = bench.black_box("a") }
@budget(copy_bytes = 1, allocs = 1)
@bench fn exact() { let _ = bench.black_box(bench.black_box("") + "a") }
@bench @budget(allocs = 1, copy_bytes = 8)
fn fused() {
  let n = bench.black_box(42)
  let _ = bench.black_box("id" + n.to_string() + "|雪")
}
@bench @budget(allocs = 0, copy_bytes = 0)
fn excess() { let _ = bench.black_box(bench.black_box("") + "a") }
@bench fn ordinary() {}
"#;
    write(fixture);
    let checked = ["--target", "native", "--check-budget"];
    let sample = |program: &std::path::Path, name: &str, args: &[&str], success| {
        let mut flags = checked.to_vec();
        flags.extend(["--filter", name]);
        flags.extend_from_slice(args);
        let out = run(program, &flags, success);
        let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(doc["schemaVersion"], 1);
        assert_eq!(doc["benchmarks"].as_array().unwrap().len(), 1);
        let row = &doc["benchmarks"][0];
        assert_eq!(row["name"], name);
        assert_eq!(row["samples"], 10);
        row.clone()
    };
    let scalar = sample(cli, "scalar", &["--json"], true);
    let fused = sample(cli, "fused", &["--iterations", "1", "--json"], true);
    assert_eq!(fused["budget"]["allocs"]["observed"], 1);
    assert_eq!(fused["budget"]["copy_bytes"]["observed"], 8);
    let literal = sample(&seed, "literal", &["--iterations", "1", "--json"], true);
    let exact = sample(
        &seed,
        "exact",
        &["--iterations", "1", "--format=json"],
        true,
    );
    for (key, unit) in [("allocs", "allocations"), ("copy_bytes", "bytes")] {
        assert_eq!(scalar["budget"][key]["observed"], 0);
        assert_eq!(literal["budget"][key]["observed"], 0);
        assert_eq!(
            exact["budget"][key],
            json!({"observed":1,"limit":1,"unit":unit,"probe":1,"passed":true})
        );
    }
    for args in [
        &["--warmup", "0", "--iterations", "1", "--json"][..],
        &["--warmup", "7", "--iterations", "37", "--format", "json"],
        &["--format=json"],
    ] {
        let row = sample(cli, "excess", args, false);
        for (key, unit) in [("allocs", "allocations"), ("copy_bytes", "bytes")] {
            assert_eq!(
                row["budget"][key],
                json!({"observed":1,"limit":0,"unit":unit,"probe":1,"passed":false})
            );
        }
    }
    let text = run(
        &seed,
        &[
            "--target",
            "native",
            "--check-budget",
            "--filter",
            "excess",
            "--iterations",
            "2",
        ],
        false,
    );
    let text = String::from_utf8(text.stdout).unwrap();
    assert!(text.contains("native excess "));
    for (key, unit) in [("allocs", "allocations"), ("copy_bytes", "bytes")] {
        assert!(text.contains(&format!(
            "{key} EXCEEDED observed=1 limit=0 unit={unit} probe=1"
        )));
    }
    let ordinary = sample(&seed, "ordinary", &["--iterations", "1", "--json"], true);
    assert!(ordinary.get("budget").is_none());
    let unchecked = run(
        cli,
        &[
            "--target",
            "native",
            "--filter",
            "excess",
            "--iterations",
            "1",
            "--json",
        ],
        true,
    );
    let doc: Value = serde_json::from_slice(&unchecked.stdout).unwrap();
    assert!(doc["benchmarks"][0].get("budget").is_none());
    // A companion usage error must win even when a budget would reject JS.
    for program in [cli, seed.as_path()] {
        let out = run(program, &["--target", "js", "--locked"], false);
        assert_eq!(out.status.code(), Some(2), "{out:?}");
        assert!(String::from_utf8_lossy(&out.stderr).contains("--locked"));
    }
    let out = run(&seed, &["--target", "js", "--pipeline", "auto"], false);
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    for target in ["cpu", "interpreter", "js", "native,js"] {
        let out = run(cli, &["--target", target, "--json"], false);
        let d: Value = serde_json::from_slice(&out.stderr).unwrap();
        assert_eq!(d["code"], "SHK-B001");
        assert!(
            d["message"]
                .as_str()
                .unwrap()
                .contains("@budget requires --target native")
        );
    }
    let out = run(cli, &["--target", "native", "--release", "--json"], false);
    let d: Value = serde_json::from_slice(&out.stderr).unwrap();
    let message = d["message"].as_str().unwrap();
    assert!(message.contains("--release"), "{d}");
    assert!(!message.contains("@budget requires --target native"));

    // Both one-key forms work on imported cases. A failing row must not
    // suppress subsequent rows or add a limit for the unspecified metric.
    write("import helper\n");
    fs::write(
        dir.path().join("helper.shiki"),
        r#"module helper
import std.bench
@bench @budget(allocs = 0)
fn alloc() { let _ = bench.black_box(bench.black_box("") + "a") }
@bench @budget(copy_bytes = 1)
fn copy() { let _ = bench.black_box(bench.black_box("") + "a") }
"#,
    )
    .unwrap();
    let out = run(
        &seed,
        &[
            "--target",
            "native",
            "--check-budget",
            "--json",
            "--iterations",
            "2",
        ],
        false,
    );
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    let rows = doc["benchmarks"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["name"], "helper.alloc");
    assert_eq!(rows[0]["budget"]["allocs"]["passed"], false);
    assert!(rows[0]["budget"].get("copy_bytes").is_none());
    assert_eq!(rows[1]["name"], "helper.copy");
    assert_eq!(rows[1]["budget"]["copy_bytes"]["passed"], true);
    assert!(rows[1]["budget"].get("allocs").is_none());

    write(
        r#"@bench @budget(allocs = 1000)
fn workers() {
  let xs = [1, 2, 3].par_map(fn(i: Int) { i + 1 })
  assert xs[0] == 2
}
"#,
    );
    let out = run(
        &seed,
        &["--target", "native", "--check-budget", "--json"],
        false,
    );
    let d: Value = serde_json::from_slice(&out.stderr).unwrap();
    assert_eq!(d["code"], "SHK-B001");
    assert!(d["message"].as_str().unwrap().contains("single-threaded"));
    assert!(d["span"]["endByte"].as_u64().unwrap() > 0);

    write(
        "@bench @budget(allocs = 1,) fn trailing() {}\n@bench @budget(copy_bytes = 9223372036854775807) fn maximum() {}",
    );
    let trailing = sample(&seed, "trailing", &["--iterations", "1", "--json"], true);
    assert_eq!(trailing["budget"]["allocs"]["limit"], 1);
    let maximum = sample(&seed, "maximum", &["--iterations", "1", "--json"], true);
    assert_eq!(maximum["budget"]["copy_bytes"]["limit"], i64::MAX);

    // DensePack and StrFromBytes each write three bytes, even though their
    // inputs are an array of Int and a single Unicode scalar, respectively.
    write(
        r#"import std.bytes
import std.bench
@bench @budget(copy_bytes = 2)
fn pack() { let _ = bench.black_box(bytes.from_array([65, 66, 67]).unwrap()) }
@bench @budget(copy_bytes = 2)
fn text() { let _ = bench.black_box('日'.to_string()) }
"#,
    );
    let out = run(
        &seed,
        &[
            "--target",
            "native",
            "--check-budget",
            "--iterations",
            "1",
            "--json",
        ],
        false,
    );
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    let rows = doc["benchmarks"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    for row in rows {
        assert_eq!(
            row["budget"]["copy_bytes"],
            json!({"observed":3,"limit":2,"unit":"bytes","probe":1,"passed":false})
        );
    }

    // A match binding must survive both preflight and interpreter handoff.
    write(
        "fn both(x: Int) -> Int { match x { n @ budget => n + budget } }\n@bench fn plain() { assert both(21) == 42 }",
    );
    let args = ["--target", "interpreter", "--iterations", "1", "--json"];
    run(cli, &args, true);
    let out = Command::new(cli)
        .current_dir(dir.path())
        .env("SHIKI_FRONTEND", "stage0")
        .args(["bench", "main.shiki"])
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");

    let out = run(
        &seed,
        &["--check-budget", "--target", "wasm", "--json"],
        false,
    );
    assert!(
        String::from_utf8(out.stderr)
            .unwrap()
            .contains("--check-budget requires --target native")
    );

    for (source, message) in [
        (
            "@budge(allocs = 1) @bench fn f() {}",
            "did you mean 'budget'?",
        ),
        ("@bench @budget() fn f() {}", "at least one"),
        (
            "@bench @budget(allocs = 1, allocs = 0) fn f() {}",
            "duplicate",
        ),
        (
            "@budget(copy_bytes = 1) @bench @budget(allocs = 2) fn f() {}",
            "duplicate",
        ),
        ("@bench @budget(bytes = 0) fn f() {}", "unknown"),
        ("@bench @budget(allocs = -1) fn f() {}", "non-negative"),
        ("@bench @budget(copy_bytes = 0.5) fn f() {}", "non-negative"),
        ("@bench @budget(allocs = n) fn f() {}", "non-negative"),
        (
            "@bench @budget(allocs = 9223372036854775808) fn f() {}",
            "non-negative",
        ),
        (
            "@bench @budget(allocs = 1 copy_bytes = 2) fn f() {}",
            "expected ','",
        ),
        ("@budget(allocs = 0) fn f() {}", "@bench"),
        ("@budget(allocs = 0) struct S {}", "@bench"),
        (
            "@bench @budget(allocs = 1) async fn f() effects { Async } {}",
            "synchronous",
        ),
        ("@bench @budget(allocs = 1) fn f[T]() {}", "non-generic"),
        ("@test @budget(allocs = 0) fn f() {}", "@bench"),
        (
            "@bench @budget(allocs = 0) @no_alloc fn f() { let _ = \"x\" }",
            "@no_alloc",
        ),
    ] {
        write(source);
        let out = run(
            &seed,
            &["--target", "native", "--check-budget", "--json"],
            false,
        );
        let d: Value =
            serde_json::from_slice(&out.stderr).unwrap_or_else(|_| panic!("{source} {out:?}"));
        assert!(
            d["message"].as_str().unwrap().contains(message),
            "{source} {d}"
        );
        assert!(
            d["span"]["endByte"].as_u64().unwrap() > d["span"]["startByte"].as_u64().unwrap(),
            "{source} {d}"
        );
    }
}
