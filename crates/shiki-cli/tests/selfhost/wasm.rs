//! Builds a program with Stage 2 alone and runs the `.wasm` it wrote with
//! Wasmtime or Node. The `shiki` command would lower a program that Stage 2
//! refuses with the Rust backend instead, and the test would still pass.
#![allow(dead_code)]
#[path = "../selfhost_link/capture.rs"]
mod capture;
#[path = "stage1.rs"]
mod stage1;
use std::{
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::OnceLock,
};

/// The Stage 2 that the environment names. A wrong path is an error: a test
/// of another compiler would prove nothing.
pub fn prebuilt(name: &str, path: Option<OsString>) -> Option<PathBuf> {
    let path = PathBuf::from(path?);
    assert!(
        path.is_file(),
        "{name}: no Stage 2 compiler at {}",
        path.display()
    );
    Some(path.canonicalize().unwrap())
}

pub fn compiler() -> &'static Path {
    static STAGE: OnceLock<(Option<tempfile::TempDir>, PathBuf)> = OnceLock::new();
    &STAGE
        .get_or_init(|| {
            for name in ["SHIKI_TEST_STAGE2", "SHIKI_STAGE2_BIN"] {
                if let Some(path) = prebuilt(name, std::env::var_os(name)) {
                    return (None, path);
                }
            }
            let dir = tempfile::tempdir().unwrap();
            let seed = dir.path().join("seed.exe");
            let stage = dir.path().join("stage/app.exe");
            stage1::build(&seed);
            capture::stage2_or_capture(&seed, &stage);
            (Some(dir), stage)
        })
        .1
}

pub fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// The targets that this machine can run.
pub fn targets() -> &'static [&'static str] {
    static TARGETS: OnceLock<Vec<&'static str>> = OnceLock::new();
    TARGETS.get_or_init(|| {
        if Command::new("wasmtime").arg("--version").output().is_ok() {
            vec!["wasm-gc", "wasm", "wasip2"]
        } else {
            assert!(
                std::env::var_os("SHIKI_REQUIRE_WASI").is_none(),
                "Wasmtime is required"
            );
            eprintln!("Wasmtime unavailable: WASI is skipped");
            vec!["wasm-gc"]
        }
    })
}

/// Run Stage 2 itself. It asks for the Rust backend by creating the file
/// `handoff`, also when its own module does not validate.
pub fn stage2(dir: &Path, args: &[&str]) -> Output {
    let marker = dir.join("handoff");
    let output = Command::new(compiler())
        .current_dir(dir)
        .env_remove("SHIKI_STAGE2_BIN")
        .env_remove("SHIKI_TEST_EMITTER")
        .env_remove("SHIKI_PIPELINE")
        .env("SHIKI_STAGE2_HANDOFF", &marker)
        .env("SHIKI_NO_CACHE", "1")
        .env("CARGO", "/nonexistent/cargo")
        .env("RUSTC", "/nonexistent/rustc")
        .args(args)
        .output()
        .unwrap();
    assert!(
        !marker.exists(),
        "Stage 2 handed {args:?} to the host: {output:?}"
    );
    output
}

/// Build `main.shiki` of `dir` for `target`.
pub fn build(dir: &Path, target: &str) -> PathBuf {
    let file = format!("{target}.wasm");
    let output = stage2(
        dir,
        &["build", "main.shiki", "--target", target, "-o", &file],
    );
    assert!(output.status.success(), "{target}: {output:?}");
    let path = dir.join(file);
    let bytes = fs::read(&path).unwrap();
    assert!(bytes.starts_with(b"\0asm"), "{target}");
    assert_eq!(bytes[4..8] == [1, 0, 0, 0], target != "wasip2", "{target}");
    path
}

/// The diagnostic with which Stage 2 refuses `main.shiki` for `target`. It could
/// ask for the Rust backend, and does not.
pub fn refusal(dir: &Path, target: &str) -> String {
    let file = format!("refused-{target}.wasm");
    let output = stage2(
        dir,
        &["build", "main.shiki", "--target", target, "-o", &file],
    );
    assert!(!output.status.success(), "{target}: {output:?}");
    assert!(!dir.join(file).exists(), "{target}");
    text(&output.stdout) + &text(&output.stderr)
}

/// The JavaScript host as `shiki run --target wasm-gc` lays it out.
fn runner() -> &'static Path {
    static RUNNER: OnceLock<(tempfile::TempDir, PathBuf)> = OnceLock::new();
    &RUNNER
        .get_or_init(|| {
            let dir = tempfile::tempdir().unwrap();
            let backend = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/backend");
            for part in ["wasmgc", "javascript"] {
                let dst = dir.path().join(part);
                fs::create_dir(&dst).unwrap();
                for entry in fs::read_dir(backend.join(part)).unwrap() {
                    let path = entry.unwrap().path();
                    if path.extension().and_then(|e| e.to_str()) == Some("mjs") {
                        fs::copy(&path, dst.join(path.file_name().unwrap())).unwrap();
                    }
                }
            }
            let run = dir.path().join("wasmgc/run.mjs");
            fs::copy(backend.join("wasmgc.js"), &run).unwrap();
            (dir, run)
        })
        .1
}

/// What a program did: standard output, whether it succeeded, and the whole
/// diagnostic from its line number on.
#[derive(Debug, PartialEq)]
pub struct Outcome {
    pub stdout: String,
    pub success: bool,
    pub failure: Option<String>,
}

pub fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

pub fn outcome(output: &Output) -> Outcome {
    let stderr = text(&output.stderr);
    let failure = stderr
        .split_once("main.shiki:")
        .map(|(_, rest)| rest.trim_end().to_string());
    assert_eq!(output.status.success(), failure.is_none(), "{output:?}");
    Outcome {
        stdout: text(&output.stdout),
        success: output.status.success(),
        failure,
    }
}

pub fn interpret(dir: &Path) -> Outcome {
    let output = Command::new(env!("CARGO_BIN_EXE_shiki"))
        .current_dir(dir)
        .env_remove("SHIKI_PIPELINE")
        .env_remove("SHIKI_STAGE2_BIN")
        .env_remove("SHIKI_TEST_EMITTER")
        .args(["run", "main.shiki"])
        .output()
        .unwrap();
    outcome(&output)
}

/// Run a module that `build` wrote, without any compiler.
pub fn execute(dir: &Path, target: &str, module: &Path) -> Outcome {
    execute_within(dir, target, module, None)
}

/// Likewise with a limit in MB for the heap: the old space of V8, or the memory
/// in which Wasmtime keeps it.
pub fn execute_within(dir: &Path, target: &str, module: &Path, limit: Option<u32>) -> Outcome {
    let output = run_module(dir, target, module, limit);
    if target != "wasm-gc" {
        return outcome(&output);
    }
    let report = dir.join("trap.json");
    assert!(output.status.success(), "{output:?}");
    let failure = fs::read(&report).ok().map(|bytes| {
        fs::remove_file(&report).unwrap();
        let sites: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        let site = &sites[0];
        // Offsets count bytes and columns count characters.
        let source = fs::read_to_string(dir.join("main.shiki")).unwrap();
        let before = &source[..site[2].as_u64().unwrap() as usize];
        let line = before.rsplit('\n').next().unwrap();
        format!(
            "{}:{}: error[{}]: {}",
            before.matches('\n').count() + 1,
            line.chars().count() + 1,
            site[4].as_str().unwrap(),
            site[5].as_str().unwrap()
        )
    });
    Outcome {
        stdout: text(&output.stdout),
        success: failure.is_none(),
        failure,
    }
}

pub fn project(source: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("main.shiki"), source).unwrap();
    dir
}

pub fn compare(name: &str, dir: &Path, expected: &Outcome) {
    for target in targets() {
        let module = build(dir, target);
        assert_eq!(
            &execute(dir, target, &module),
            expected,
            "{name} on {target}"
        );
    }
}

/// The interpreter and every target agree on stdout, status and the whole
/// text of the failure.
pub fn same(name: &str, source: &str) -> Outcome {
    let dir = project(source);
    let expected = interpret(dir.path());
    compare(name, dir.path(), &expected);
    expected
}

/// For programs whose tasks race on the threads of the interpreter, or whose
/// time is too long for a real clock.
pub fn prints(name: &str, source: &str, stdout: &str, failure: Option<&str>) {
    let expected = Outcome {
        stdout: stdout.into(),
        success: failure.is_none(),
        failure: failure.map(String::from),
    };
    compare(name, project(source).path(), &expected);
}

#[macro_export]
macro_rules! fixtures {
    ($dir:literal: $($name:literal),* $(,)?) => {
        &[$(($name, include_str!(concat!("fixtures/", $dir, "/", $name, ".shiki")))),*]
    };
}

pub fn all(fixtures: &[(&str, &str)]) {
    compiler();
    std::thread::scope(|scope| {
        for lane in 0..3 {
            scope.spawn(move || {
                for (name, source) in fixtures.iter().skip(lane).step_by(3) {
                    same(name, source);
                }
            });
        }
    });
}

// Keep stderr intact for tests that compare cleanup traces across modules.
pub fn run_module(dir: &Path, target: &str, module: &Path, limit: Option<u32>) -> Output {
    if target != "wasm-gc" {
        return Command::new("wasmtime")
            .current_dir(dir)
            .args(["run", "-W"])
            .arg("gc=y,function-references=y,exceptions=y,max-wasm-stack=8388608")
            .args(limit.map(|mb| format!("-Wmax-memory-size={}", mb << 20)))
            .arg(module)
            .output()
            .unwrap();
    }
    let report = dir.join("trap.json");
    Command::new("node")
        .current_dir(dir)
        .args(limit.map(|mb| format!("--max-old-space-size={mb}")))
        .arg(runner())
        .arg(module)
        .arg(&report)
        .output()
        .unwrap()
}
