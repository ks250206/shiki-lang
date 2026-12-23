//! ADR 0280, Issue #639. Synchronous handlers in the direct Wasm output.
//!
//! Every program runs with the interpreter and with Native. The Stage 2
//! executable then builds it for each Wasm target on its own: it has no parent
//! CLI that could take over with the Rust emitter or a bundled interpreter.
//! Wasmtime and the portable host run the modules. Output, exit status and
//! diagnostic must agree.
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
    time::{Duration, Instant},
};

const WASM: [&str; 3] = ["wasm-gc", "wasm", "wasip2"];

/// The portable host and its runner, at their paths in `src/backend`.
const HOST: [&str; 7] = [
    "javascript/fmath.mjs",
    "javascript/regex.mjs",
    "wasmgc/crypto.mjs",
    "wasmgc/host.mjs",
    "wasmgc/json.mjs",
    "wasmgc/regex.mjs",
    "wasmgc.js",
];

/// Results that must not change together on every target: stdout, code,
/// message and the source text of the failure.
type Pinned = (
    &'static str,
    Option<(&'static str, &'static str, &'static str)>,
);

fn pinned(name: &str) -> Option<Pinned> {
    Some(match name {
        // The operands of the first assertion, not of the one in cleanup.
        "cleanup_assert" => (
            "saw bad\nsaw body\nmain\n",
            Some((
                "SHK-R003",
                "assertion failed: left == right; left: bad\n, right: never",
                "t == \"never\"",
            )),
        ),
        "capture_dag" => (
            "[\"after\\n\"]\n",
            Some(("SHK-R006", "Console.capture exceeds 64 KiB", "print(p)")),
        ),
        "capture_rendered" => (
            "65536\n32769\n70004\n()\nraw \"text\"\n",
            Some((
                "SHK-R006",
                "Console.capture exceeds 64 KiB",
                "print([(\"\\n\".repeat(32764), 1.5)])",
            )),
        ),
        "capture_escape" => (
            concat!(
                r#"['\n', '\'', '\\', '\t']["\u{9f}"]"#,
                "\n",
                r#"['\r', '\0', '"', '\u{1}', '\u{1f}', ' ', '~', '\u{7f}', '\u{80}', '\u{9f}', '"#,
                "\u{a0}",
                r#"', 'é', '雪', '🎉']"#,
                "\n",
                r#"["\n'\"\\\t\r\0", "\u{1}\u{1f}\u{7f}", "\u{80}\u{9f}"#,
                "\u{a0}",
                r#"é雪🎉", "Â\u{85}Â"]"#,
                "\n",
                r#"Label { mark: '\u{9f}', text: "\u{9f}" }"#,
                "\n\n\u{9f}\n",
            ),
            None,
        ),
        _ => return None,
    })
}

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

/// Run a module without the CLI.
fn execute(dir: &Path, host: &Path, target: &str) -> Observed {
    if target == "wasm-gc" {
        let report = dir.join("trap.json");
        let out = Command::new("node")
            .arg(host.join("wasmgc/run.mjs"))
            .args([&dir.join("out.wasm"), &report])
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        assert!(out.stderr.is_empty(), "{out:?}");
        let stdout = String::from_utf8(out.stdout).unwrap();
        if !report.exists() {
            return (Some(0), stdout, None);
        }
        let sites: Vec<(String, usize, u64, u64, String, String)> =
            serde_json::from_slice(&fs::read(&report).unwrap()).unwrap();
        let (_, file, start, end, code, message) = sites[0].clone();
        assert_eq!(file, 0);
        fs::remove_file(report).unwrap();
        return (Some(1), stdout, Some((code, message, start, end)));
    }
    let mut wasmtime = Command::new("wasmtime");
    wasmtime.current_dir(dir).args([
        "run",
        "-C",
        "cache=n",
        "-W",
        "gc=y,function-references=y,exceptions=y,max-wasm-stack=8388608",
        // Fail before a value that should not be rendered fills the machine.
        "-W",
        "max-memory-size=268435456,timeout=60s",
        "--env=SHIKI_DIAGNOSTIC_FORMAT=json",
    ]);
    if target == "wasip2" {
        wasmtime.args(["-S", "cli-exit-with-code=y"]);
    }
    observed(&wasmtime.arg("out.wasm").output().unwrap(), target)
}

fn check(stage: &Path, host: &Path, program: &Path, wasmtime: bool) {
    let name = program.file_stem().unwrap().to_str().unwrap();
    let tmp = tempfile::tempdir().unwrap();
    fs::copy(program, tmp.path().join("main.shiki")).unwrap();
    let run = |target: &str| {
        let out = Command::new(env!("CARGO_BIN_EXE_shiki"))
            .current_dir(tmp.path())
            .env("SHIKI_STAGE2_BIN", stage)
            .args(["run", "main.shiki", "--target", target, "--format=json"])
            .output()
            .unwrap();
        observed(&out, name)
    };
    let mut expected = run("interpreter");
    assert_eq!(run("native"), expected, "{name} on native");
    if let Some((stdout, trap)) = pinned(name) {
        let source = fs::read_to_string(program).unwrap();
        let trap = trap.map(|(code, message, text)| {
            let start = source.find(text).unwrap();
            assert_eq!(source.matches(text).count(), 1, "{name}: {text}");
            let end = start + text.len();
            (code.into(), message.into(), start as u64, end as u64)
        });
        let status = i32::from(trap.is_some());
        assert_eq!(expected, (Some(status), stdout.into(), trap), "{name}");
    }
    for target in WASM {
        if target != "wasm-gc" && !wasmtime {
            continue;
        }
        let built = Command::new(stage)
            .current_dir(tmp.path())
            .args(["build", "main.shiki", "--target", target, "-o", "out.wasm"])
            .env_remove("SHIKI_STAGE2_HANDOFF")
            .env_remove("SHIKI_STAGE2_BIN")
            .env_remove("SHIKI_FRONTEND")
            .env("RUSTC", "/nonexistent/rustc")
            .env("CARGO", "/nonexistent/cargo")
            .output()
            .unwrap();
        if name == "values_map" && target == "wasm-gc" {
            // Maps need `value.cmp`, which wasm-gc lacks with or without
            // handlers. Drop this case once it is supported.
            let text = String::from_utf8_lossy(&built.stderr);
            assert!(!built.status.success(), "{name} now builds on {target}");
            assert!(text.contains("intrinsic value.cmp"), "{built:?}");
            continue;
        }
        assert!(built.status.success(), "{name} on {target}: {built:?}");
        let started = Instant::now();
        let mut found = execute(tmp.path(), host, target);
        assert!(
            started.elapsed() < Duration::from_secs(60),
            "{name} on {target}"
        );
        if name == "trap_depth" {
            // The Core optimizer inlines the body into its function value, so
            // the limit is reached in another function of the same cycle.
            for side in [&mut expected, &mut found] {
                let trap = side.2.as_mut().unwrap();
                (trap.2, trap.3) = (0, 0);
            }
        }
        assert_eq!(found, expected, "{name} on {target}");
        fs::remove_file(tmp.path().join("out.wasm")).unwrap();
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
    let host = dir.join("host");
    for path in HOST {
        // The runner imports the host from its own directory.
        let to = host.join(if path == "wasmgc.js" {
            "wasmgc/run.mjs"
        } else {
            path
        });
        fs::create_dir_all(to.parent().unwrap()).unwrap();
        fs::copy(root().join("crates/shiki-cli/src/backend").join(path), to).unwrap();
    }

    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/effect_handlers");
    let mut programs: Vec<_> = fs::read_dir(fixtures)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    assert!(programs.len() >= 25);
    programs.push(root().join("examples/effects.shiki"));
    programs.push(root().join("tests/conformance/user-effects.shiki"));
    let next = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                while let Some(program) = programs.get(next.fetch_add(1, Ordering::Relaxed)) {
                    check(&stage, &host, program, wasmtime);
                }
            });
        }
    });
}
