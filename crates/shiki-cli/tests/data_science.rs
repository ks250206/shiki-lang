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
