//! #652, ADR 0372: the optimizations of the Wasm emitter keep every result,
//! error, position, effect and cleanup. Each program runs on wasm-gc, wasm
//! (Preview 1) and wasip2 with the optimizations on and off. The interpreter
//! is the reference for both.
#![cfg(not(target_family = "wasm"))]
#[path = "selfhost_link/capture.rs"]
mod capture;
#[path = "selfhost/stage1.rs"]
mod stage1;
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    sync::OnceLock,
    time::{Duration, Instant},
};

const TARGETS: [&str; 3] = ["wasm-gc", "wasm", "wasip2"];
const PASSES: [&str; 4] = [
    "array-growth",
    "structured-control",
    "range-facts",
    "scalar-operands",
];

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn fixtures() -> PathBuf {
    root().join("crates/shiki-cli/tests/fixtures/wasm_opt")
}

fn available() -> bool {
    let found = ["wasmtime", "node"]
        .iter()
        .all(|exe| Command::new(exe).arg("--version").output().is_ok());
    if !found {
        assert!(
            std::env::var_os("SHIKI_REQUIRE_WASI").is_none(),
            "missing Wasmtime or Node"
        );
        eprintln!("Wasmtime or Node unavailable");
    }
    found
}

/// Stage 2 of this source tree, built once for the test process.
fn stage2() -> &'static Path {
    static STAGE: OnceLock<PathBuf> = OnceLock::new();
    STAGE.get_or_init(|| {
        // A static is never dropped, so the directory lies under `target`.
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("wasm_opt");
        fs::create_dir_all(&dir).unwrap();
        let stage = dir.join("stage/app.exe");
        let seed = dir.join("seed.exe");
        if std::env::var_os("SHIKI_TEST_STAGE2").is_none() {
            stage1::build(&seed);
        }
        capture::stage2_or_capture(&seed, &stage);
        stage
    })
}

fn command(source: &Path, action: &str, target: &str, disabled: &str) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_shiki"));
    command
        .current_dir(root())
        .env_remove("SHIKI_PIPELINE")
        .env_remove("SHIKI_FRONTEND")
        .env_remove("SHIKI_STAGE2_BIN")
        .env_remove("SHIKI_PIPELINE_TRACE")
        .env_remove("SHIKI_OPT_DISABLE")
        .arg(action)
        .arg(source)
        .args(["--no-cache", "--target", target]);
    if target != "interpreter" {
        // Core only: a program that needs the interpreter is an error.
        command
            .env("SHIKI_STAGE2_BIN", stage2())
            .env("SHIKI_OPT_DISABLE", disabled)
            .args(["--pipeline", "core"]);
    }
    command
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// Every target gives the bytes, the diagnostic and the status of the
/// interpreter, whichever of `sets` is disabled.
fn parity(source: &Path, sets: &[&str]) -> Output {
    let expected = command(source, "run", "interpreter", "").output().unwrap();
    let name = &source.file_name().unwrap().to_string_lossy().into_owned();
    std::thread::scope(|s| {
        for target in TARGETS {
            let expected = &expected;
            s.spawn(move || {
                for disabled in sets {
                    let out = command(source, "run", target, disabled).output().unwrap();
                    let case = format!("{name} on {target} without [{disabled}]");
                    assert_eq!(text(&out.stderr), text(&expected.stderr), "{case}");
                    assert_eq!(text(&out.stdout), text(&expected.stdout), "{case}");
                    assert_eq!(out.status.code(), expected.status.code(), "{case}");
                }
            });
        }
    });
    expected
}

/// Results, with every pass, without each one, and without any.
fn fixture(name: &str) {
    if available() {
        let off = PASSES.join(",");
        let mut sets = vec!["", "all", off.as_str()];
        sets.extend(PASSES);
        let out = parity(&fixtures().join(format!("{name}.shiki")), &sets);
        assert_eq!(out.status.code(), Some(0), "{name}: {out:?}");
    }
}

/// Arrays and text that grow, and older values of them.
#[test]
fn growth() {
    fixture("growth");
}

#[test]
fn control() {
    fixture("control");
}

#[test]
fn iterators() {
    fixture("iterators");
}

/// Programs that stop: the code, the position, the output before it, and
/// what `defer` and `errdefer` print on the way out.
#[test]
fn traps() {
    if !available() {
        return;
    }
    let off = PASSES.join(",");
    let mut count = 0;
    for entry in fs::read_dir(fixtures().join("traps")).unwrap() {
        let path = entry.unwrap().path();
        let out = parity(&path, &["", &off]);
        assert_eq!(out.status.code(), Some(1), "{}: {out:?}", path.display());
        assert!(
            text(&out.stderr).contains("error[SHK-R00"),
            "{}: {out:?}",
            path.display()
        );
        count += 1;
    }
    assert_eq!(count, 34);
}

/// Programs that `fuzz.py` of #652 made: arrays that alias, grow, change and
/// leave their loops in every order.
#[test]
fn generated() {
    if !available() {
        return;
    }
    let off = PASSES.join(",");
    for entry in fs::read_dir(fixtures().join("generated")).unwrap() {
        parity(&entry.unwrap().path(), &["", &off]);
    }
}

/// The output of `source`, which must end within two minutes.
fn soon(source: &Path, target: &str) -> String {
    let mut child = command(source, "run", target, "")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let start = Instant::now();
    while child.try_wait().unwrap().is_none() {
        if start.elapsed() > Duration::from_secs(120) {
            child.kill().unwrap();
            panic!("{} on {target} takes too long", source.display());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "{} on {target}: {out:?}",
        source.display()
    );
    text(&out.stdout)
}

/// Appending takes linear time. A copy for each item would move terabytes.
#[test]
fn appending_is_linear() {
    if !available() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("append.shiki");
    fs::write(
        &path,
        "fn main() effects { Console } {\n  let mut xs: Array[Int] = []\n  \
         for i in 0..<1000000 { xs = xs.push(i) }\n  let mut s = \"\"\n  \
         for i in 0..<200000 { s += \"ab\" }\n  let mut t = 0\n  \
         for x in xs { t += x }\n  println((xs.len(), t, s.len()))\n}\n",
    )
    .unwrap();
    for target in TARGETS {
        assert_eq!(
            soon(&path, target),
            "(1000000, 499999500000, 400000)\n",
            "{target}"
        );
    }
}

/// A traversal makes no closure for an item, so its length does not count
/// against the 65,536 closures of ADR 0283.
#[test]
fn a_traversal_makes_no_closures() {
    if !available() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("chain.shiki");
    fs::write(
        &path,
        "fn main() effects { Console } {\n  let xs = (0..<200000).collect()\n  \
         println(xs.iter().enumerate().map(fn(p: (Int, Int)) { p.0 + p.1 })\n    \
         .filter(fn(x: Int) { x % 3 == 0 }).skip(5).take(60000).zip(xs.iter().rev())\n    \
         .chain(xs.iter().map(fn(x: Int) { (x, 1) })).step_by(2)\n    \
         .fold(0, fn(a: Int, p: (Int, Int)) { a + p.0 - p.1 }))\n}\n",
    )
    .unwrap();
    let expected = command(&path, "run", "interpreter", "").output().unwrap();
    assert!(expected.status.success(), "{expected:?}");
    for target in TARGETS {
        assert_eq!(soon(&path, target), text(&expected.stdout), "{target}");
    }
}

/// Each pass changes the module that it names, and never makes it larger
/// than the module without any, but for the buffers of `array-growth`.
#[test]
fn each_pass_has_an_effect() {
    if !available() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let build = |target: &str, disabled: &str| {
        let artifact = tmp.path().join("app.wasm");
        let out = command(&fixtures().join("growth.shiki"), "build", target, disabled)
            .arg("-o")
            .arg(&artifact)
            .output()
            .unwrap();
        assert!(out.status.success(), "{target} [{disabled}]: {out:?}");
        fs::read(&artifact).unwrap()
    };
    for target in TARGETS {
        let on = build(target, "");
        assert_eq!(on, build(target, ""), "{target}: not deterministic");
        for pass in PASSES {
            let without = build(target, pass);
            assert_ne!(on, without, "{target} [{pass}]");
            assert_eq!(
                on.len() > without.len(),
                pass == "array-growth",
                "{target} [{pass}]"
            );
        }
        assert!(
            on.len() < build(target, &PASSES.join(",")).len(),
            "{target}"
        );
    }
}
