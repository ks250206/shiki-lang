use serde_json::Value;
use std::{
    fs,
    path::PathBuf,
    process::{Command, Output},
};

fn shiki(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_shiki"))
        .args(args)
        .current_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
        .output()
        .unwrap()
}

fn fixtures(directory: &str) -> Vec<PathBuf> {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests")
        .join(directory);
    let mut paths: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .map(|p| p.unwrap().path())
        .filter(|p| p.extension().unwrap() == "shiki")
        .collect();
    paths.sort();
    assert!(!paths.is_empty());
    paths
}

#[test]
fn golden_output() {
    for path in fixtures("conformance") {
        let output = shiki(&["run", path.to_str().unwrap()]);
        assert!(
            output.status.success(),
            "{path:?} {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            output.stdout,
            fs::read(path.with_extension("stdout")).unwrap(),
            "{path:?}"
        );
        assert!(output.stderr.is_empty());
    }
}

#[test]
fn compile_fail() {
    for path in fixtures("compile-fail") {
        let output = shiki(&["check", "--format", "json", path.to_str().unwrap()]);
        assert_eq!(output.status.code(), Some(1), "{path:?}");
        assert!(output.stdout.is_empty());
        let json: Value = serde_json::from_slice(&output.stderr).unwrap();
        let source = fs::read_to_string(&path).unwrap();
        assert_eq!(json["schemaVersion"], 1);
        assert_eq!(
            json["code"],
            source.lines().next().unwrap().trim_start_matches("// "),
            "{path:?} {json}"
        );
        let span = &json["span"];
        let start = span["startByte"].as_u64().unwrap() as usize;
        let end = span["endByte"].as_u64().unwrap() as usize;
        assert!(source.get(start..end).is_some_and(|s| !s.is_empty()));
    }
}

#[test]
fn examples() {
    for (name, expected) in [
        ("hello", "Hello, Shiki!\n"),
        ("modules/main", "25\n"),
        ("traits", "42\n"),
        ("collections", "Some(2)\n2\n15\n"),
        ("map", "[2, 4, 6]\n[false, true, true]\n45\n"),
        ("tree", "8\n"),
        ("factorial", "3628800\n"),
        ("result", "42\n"),
        ("contracts", "42\n"),
        ("verified", "42\n"),
    ] {
        let path = format!("examples/{name}.shiki");
        let check = shiki(&["check", &path]);
        assert!(check.status.success() && check.stdout.is_empty());
        let run = shiki(&["run", &path]);
        assert!(
            run.status.success(),
            "{name} {}",
            String::from_utf8_lossy(&run.stderr)
        );
        assert_eq!(run.stdout, expected.as_bytes());
    }
}

#[test]
fn commands() {
    let test = shiki(&["test", "examples/factorial.shiki", "--format=json"]);
    assert!(test.status.success() && test.stdout.is_empty());
    assert_eq!(
        serde_json::from_slice::<Value>(&test.stderr).unwrap()["passed"],
        1
    );
    let doctor = shiki(&["doctor", "--format", "json"]);
    let manifest: Value = serde_json::from_slice(&doctor.stdout).unwrap();
    assert_eq!(manifest["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(
        shiki(&["prove", "examples/contracts.shiki", "--timeout-ms", "bad"])
            .status
            .code(),
        Some(2)
    );
    assert_eq!(shiki(&["run", "nonexistent.shiki"]).status.code(), Some(1));
}

#[test]
fn synchronous_main_result_sets_the_exit_status() {
    let dir = tempfile::tempdir().unwrap();
    let fail = dir.path().join("fail.shiki");
    let ok = dir.path().join("ok.shiki");
    fs::write(
        &fail,
        "fn main() -> Result[Unit, String] effects { Console } {\n  println(\"before\")\n  Err(\"boom\")\n}\n",
    )
    .unwrap();
    fs::write(
        &ok,
        "fn main() -> Result[Unit, String] effects { Console } { Ok(()) }\n",
    )
    .unwrap();
    let out = shiki(&["run", fail.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert_eq!(out.stdout, b"before\n");
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("error[SHK-R011]: boom"),
        "{out:?}"
    );
    let out = shiki(&["run", ok.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert!(out.stderr.is_empty(), "{out:?}");
}
