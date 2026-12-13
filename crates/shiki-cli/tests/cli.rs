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
        ("dyn_shapes", "(円, 3)\n(長方形, 6)\n9\n"),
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

#[test]
fn test_reports_every_failure_and_a_summary() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("t.shiki");
    fs::write(
        &file,
        "@test\nfn adds() { assert 1 + 1 == 3 }\n@test\nfn passes() { assert true }\n@test\nfn divides() { let z = 0\n let _ = 1 / z }\n",
    )
    .unwrap();
    let path = file.to_str().unwrap();
    let out = shiki(&["test", path]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert_eq!(
        String::from_utf8(out.stderr).unwrap(),
        format!(
            "test 'adds' failed\n{path}:2:20: error[SHK-R003]: assertion failed: left == right; left: 2, right: 3\n\
             test 'divides' failed\n{path}:7:10: error[SHK-R002]: division by zero\n\
             1 test(s) passed, 2 failed: adds, divides\n"
        )
    );
    let out = shiki(&["test", path, "--format", "json"]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let lines: Vec<Value> = out
        .stderr
        .split(|b| *b == b'\n')
        .filter(|l| !l.is_empty())
        .map(|l| serde_json::from_slice(l).unwrap())
        .collect();
    assert_eq!(lines.len(), 3);
    assert_eq!(lines[0]["test"], "adds");
    assert_eq!(lines[0]["code"], "SHK-R003");
    assert_eq!(lines[1]["test"], "divides");
    // ADR 0087 adds keys to the summary; the Edition 2026 keys are unchanged.
    for (key, value) in
        serde_json::json!({"schemaVersion":1,"passed":1,"failed":2,"failures":["adds","divides"]})
            .as_object()
            .unwrap()
    {
        assert_eq!(&lines[2][key], value, "{key}");
    }
    assert_eq!(lines[2]["skipped"], 0);
    assert_eq!(lines[2]["tests"].as_array().unwrap().len(), 3);
}

#[test]
fn usage_errors_name_the_problem() {
    let stderr = |args: &[&str]| {
        let out = shiki(args);
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        let text = String::from_utf8(out.stderr).unwrap();
        text.lines().next().unwrap().to_owned()
    };
    assert_eq!(
        stderr(&["chek", "examples/factorial.shiki"]),
        "error: unknown command 'chek'; did you mean 'check'?"
    );
    assert_eq!(
        stderr(&["check", "--profle", "typed", "examples/factorial.shiki"]),
        "error: unexpected option '--profle'; did you mean '--profile'?"
    );
    assert_eq!(
        stderr(&["check", "--profile", "strct", "examples/factorial.shiki"]),
        "error: invalid value 'strct' for '--profile'; expected one of 'typed', 'checked', 'verified' or 'strict'"
    );
    assert_eq!(
        stderr(&["check", "--format", "yaml", "examples/factorial.shiki"]),
        "error: invalid value 'yaml' for '--format'; expected 'json'"
    );
    let out = shiki(&["explain", "shk-n001"]);
    assert_eq!(
        String::from_utf8(out.stderr).unwrap(),
        "unknown diagnostic code shk-n001; did you mean 'SHK-N001'?\n"
    );
}

#[test]
fn policy_errors_list_valid_values() {
    let dir = tempfile::tempdir().unwrap();
    let policy = dir.path().join("policy.json");
    let run = |text: &str| {
        fs::write(&policy, text).unwrap();
        let out = shiki(&[
            "run",
            "examples/factorial.shiki",
            "--policy",
            policy.to_str().unwrap(),
        ]);
        assert_eq!(out.status.code(), Some(1));
        String::from_utf8(out.stderr).unwrap()
    };
    assert!(
        run(r#"{"files":{"root":".","allow":["write"]}}"#).ends_with(
            "error[SHK-I005]: unknown file permission 'write'; expected one of 'read', 'create' or 'modify'\n"
        )
    );
    assert!(
        run(r#"{"redd_root":"."}"#).ends_with("; did you mean 'read_root'?\n"),
        "unknown policy fields name the closest field"
    );
}

#[test]
fn plot_help_names_external_tools() {
    let out = shiki(&["plot", "--help"]);
    assert!(out.status.success());
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("pdf, eps, png    Inkscape 1.x as `inkscape` on PATH."));
    assert!(text.contains("plot.publication"));
}
