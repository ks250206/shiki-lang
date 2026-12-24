use serde_json::json;
use std::{fs, path::Path, process::Command};

#[test]
fn inference_reads_only_the_requested_local_weights() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/inference");
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_shiki"));
    cmd.current_dir(dir).args(["run", "main.shiki"]);
    assert!(!cmd.output().unwrap().status.success());
    let out = cmd.args(["--policy", "policy.json"]).output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(String::from_utf8(out.stdout).unwrap(), "式言語。\n");
}

#[test]
#[ignore = "set SHIKI_PYTHON to an absolute Python path with PyArrow and NumPy installed"]
fn columnar_round_trip() {
    let dir = tempfile::tempdir().unwrap();
    let base = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap();
    let python = std::env::var("SHIKI_PYTHON").expect("set SHIKI_PYTHON to an absolute path");
    let script = base.join("scripts/columnar.py");
    let source = base.join("examples/columnar.shiki");
    let policy = json!({
        "create_root": ".",
        "processes": [
            [python, "-I", script, "write", "first.json", "samples.arrow"],
            [python, "-I", script, "read", "samples.arrow"],
            [python, "-I", script, "write", "second.json", "samples.parquet"],
            [python, "-I", script, "read", "samples.parquet"]
        ]
    });
    fs::write(dir.path().join("policy.json"), policy.to_string()).unwrap();
    let run = || {
        Command::new(env!("CARGO_BIN_EXE_shiki"))
            .current_dir(&dir)
            .arg("run")
            .arg(&source)
            .args(["--policy", "policy.json", "--", &python])
            .arg(&script)
            .output()
            .unwrap()
    };
    let out = run();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        String::from_utf8(out.stdout).unwrap(),
        "[Some(12), None, Some(18)]\n"
    );
    for (name, magic) in [
        ("samples.arrow", b"ARROW1".as_slice()),
        ("samples.parquet", b"PAR1".as_slice()),
    ] {
        let file = fs::read(dir.path().join(name)).unwrap();
        assert!(file.starts_with(magic) && file.ends_with(magic));
    }
    assert!(!run().status.success(), "staging files must be create-only");
    let result = Command::new(&python)
        .current_dir(&dir)
        .arg("-I")
        .arg(&script)
        .args(["write", "first.json", "samples.arrow"])
        .output()
        .unwrap();
    assert!(!result.status.success(), "adapter must never replace files");
}

/// The columnar kernels of `std.data` (ADR 0329) against its Shiki bodies.
/// `fixtures/data-columnar.out` is the output of the pure Shiki
/// implementation; the interpreter, the native and WASI bundles that embed
/// it and the JavaScript that runs the bodies must all print it.
#[test]
fn columnar_kernels_match_the_shiki_bodies_on_every_target() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("columnar.shiki");
    fs::write(&source, include_str!("fixtures/data-columnar.shiki")).unwrap();
    let expected = include_str!("fixtures/data-columnar.out").replace("\r\n", "\n");
    let shiki = || {
        let mut command = Command::new(env!("CARGO_BIN_EXE_shiki"));
        command.current_dir(dir.path());
        command
    };
    let check = |what: &str, out: std::process::Output| {
        assert!(
            out.status.success(),
            "{what}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(String::from_utf8_lossy(&out.stdout), expected, "{what}");
    };
    for target in ["interpreter", "native", "wasm", "js"] {
        let out = shiki()
            .args(["run", "columnar.shiki", "--target", target])
            .output()
            .unwrap();
        check(target, out);
    }
    // The deprecated native bundle runs the embedded interpreter (ADR 0368).
    let built = shiki()
        .args([
            "build",
            "columnar.shiki",
            "--target",
            "native",
            "--pipeline",
            "legacy",
            "-o",
            "columnar.bin",
        ])
        .output()
        .unwrap();
    assert!(
        built.status.success(),
        "build native: {}",
        String::from_utf8_lossy(&built.stderr)
    );
    check(
        "native bundle",
        Command::new(dir.path().join("columnar.bin"))
            .output()
            .unwrap(),
    );
    // So does the WASI bundle, where its runner and Wasmtime are present.
    let runner =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/wasm32-wasip1/release/shiki.wasm");
    if runner.is_file() && Command::new("wasmtime").arg("--version").output().is_ok() {
        let built = shiki()
            .args([
                "build",
                "columnar.shiki",
                "--target",
                "wasm",
                "-o",
                "columnar.wasm",
            ])
            .output()
            .unwrap();
        assert!(
            built.status.success(),
            "build wasm: {}",
            String::from_utf8_lossy(&built.stderr)
        );
        check(
            "wasi bundle",
            Command::new("wasmtime")
                .current_dir(dir.path())
                .args(["run", "columnar.wasm"])
                .output()
                .unwrap(),
        );
    }
}
