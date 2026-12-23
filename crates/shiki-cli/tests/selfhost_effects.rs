//! ADR 0280, Issue #639. Synchronous handlers in the direct Wasm output.
//!
//! Every program runs with the interpreter, with Native, and as a module of
//! each Wasm target. Output, exit status and diagnostic must agree. The Wasm
//! builds get no Rust tools, and each module must be the direct output.
#![cfg(not(target_family = "wasm"))]
#[path = "selfhost_link/capture.rs"]
mod capture;
#[path = "selfhost/stage1.rs"]
mod stage1;
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::atomic::{AtomicUsize, Ordering},
};

const WASM: [&str; 3] = ["wasm-gc", "wasm", "wasip2"];

/// Exit status, stdout, and the code, message and byte range of the failure.
type Observed = (Option<i32>, String, Option<(String, String, u64, u64)>);

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap()
}

fn observed(out: &Output, context: &str) -> Observed {
    let stderr = String::from_utf8_lossy(&out.stderr);
    let trap = (!out.status.success()).then(|| {
        let line = stderr.trim().lines().last().unwrap_or("");
        let d: serde_json::Value =
            serde_json::from_str(line).unwrap_or_else(|e| panic!("{context}: {e}: {stderr}"));
        (
            d["code"].as_str().unwrap().to_owned(),
            d["message"].as_str().unwrap().to_owned(),
            d["span"]["startByte"].as_u64().unwrap(),
            d["span"]["endByte"].as_u64().unwrap(),
        )
    });
    if trap.is_none() {
        assert_eq!(stderr, "", "{context}");
    }
    let stdout = String::from_utf8(out.stdout.clone()).unwrap();
    (out.status.code(), stdout, trap)
}

fn check(stage: &Path, program: &Path, wasmtime: bool) {
    let name = program.file_stem().unwrap().to_str().unwrap();
    let tmp = tempfile::tempdir().unwrap();
    fs::copy(program, tmp.path().join("main.shiki")).unwrap();
    let shiki = |action: &str, target: &str| {
        let mut c = Command::new(env!("CARGO_BIN_EXE_shiki"));
        c.current_dir(tmp.path())
            .env("SHIKI_STAGE2_BIN", stage)
            .args([action, "main.shiki", "--target", target, "--format=json"]);
        c
    };
    let run = |target: &str| observed(&shiki("run", target).output().unwrap(), name);
    let mut expected = run("interpreter");
    assert_eq!(run("native"), expected, "{name} on native");
    for target in WASM {
        if target != "wasm-gc" && !wasmtime {
            continue;
        }
        let direct = |action: &str| {
            let mut c = shiki(action, target);
            c.env("RUSTC", "/nonexistent/rustc")
                .env("CARGO", "/nonexistent/cargo");
            c
        };
        let built = direct("build").args(["-o", "out.wasm"]).output().unwrap();
        if name == "values_map" && target == "wasm-gc" {
            // Maps need `value.cmp`, which wasm-gc lacks with or without
            // handlers. Drop this case once it is supported.
            assert!(!built.status.success(), "{name} now builds on {target}");
            continue;
        }
        assert!(built.status.success(), "{name} on {target}: {built:?}");
        // A bundled interpreter has no trap sites of the program.
        let module = fs::read(tmp.path().join("out.wasm")).unwrap();
        assert!(
            module.windows(11).any(|s| s == b"shiki.sites"),
            "{name} on {target} is not the direct module"
        );
        let mut found = observed(&direct("run").output().unwrap(), name);
        if name == "trap_depth" {
            // The Core optimizer inlines the body into its function value, so
            // the limit is reached in another function of the same cycle.
            for side in [&mut expected, &mut found] {
                let trap = side.2.as_mut().unwrap();
                (trap.2, trap.3) = (0, 0);
            }
        }
        assert_eq!(found, expected, "{name} on {target}");
    }
}

#[test]
fn wasm_handlers_agree_with_the_interpreter_and_native() {
    let wasmtime = Command::new("wasmtime").arg("--version").output().is_ok();
    if !wasmtime {
        assert!(
            std::env::var_os("SHIKI_REQUIRE_WASI").is_none(),
            "missing Wasmtime"
        );
        eprintln!("Wasmtime unavailable");
    }
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().canonicalize().unwrap();
    let seed = dir.join("seed.exe");
    stage1::build(&seed);
    let stage = dir.join("stage/app.exe");
    capture::stage2_or_capture(&seed, &stage);

    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/effect_handlers");
    let mut programs: Vec<_> = fs::read_dir(fixtures)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    assert!(programs.len() >= 16);
    programs.push(root().join("examples/effects.shiki"));
    programs.push(root().join("tests/conformance/user-effects.shiki"));
    let next = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                while let Some(program) = programs.get(next.fetch_add(1, Ordering::Relaxed)) {
                    check(&stage, program, wasmtime);
                }
            });
        }
    });
}
