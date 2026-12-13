use serde_json::Value;
use std::{
    fs,
    io::Write,
    path::Path,
    process::{Command, Output, Stdio},
};
use tempfile::tempdir;
fn cli(dir: &Path, args: &[&str], status: i32) -> Output {
    let out = Command::new(env!("CARGO_BIN_EXE_shiki"))
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(status), "{args:?} {out:?}");
    out
}
fn value(out: Output) -> Value {
    serde_json::from_slice(&out.stdout).unwrap()
}
const PROGRAM: &str = "/// Increase by one.\nfn add(x: Int) -> Int\n  requires x < Int.MAX\n  ensures result > x\n{\n  x + 1\n}\n\nfn main() effects { Console } {\n  let n = 41\n  println(add(n))\n}\n";

#[test]
fn lint_keeps_reasons_and_only_fixes_formatting() {
    let dir = tempdir().unwrap();
    let d = dir.path();
    fs::write(d.join("a.shiki"), "fn f(x:Int,y:Int)->Int{x}").unwrap();
    let args = ["lint", "a.shiki", "--format=json"];
    let warnings = value(cli(d, &args, 1));
    assert_eq!(warnings["diagnostics"][0]["message"], "unused parameter y");
    assert_eq!(warnings["diagnostics"][1]["code"], "SHK-W002");
    let fixed = value(cli(d, &["lint", "a.shiki", "--fix", "--format=json"], 1));
    assert_eq!(fixed["diagnostics"].as_array().unwrap().len(), 1);
    let src = fs::read_to_string(d.join("a.shiki")).unwrap();
    fs::write(
        d.join("a.shiki"),
        format!("// shiki-allow SHK-W001 needed for ABI\n{src}"),
    )
    .unwrap();
    let res = value(cli(d, &args, 0));
    assert_eq!(res["suppressed"][0]["reason"], "needed for ABI");
    fs::write(d.join("a.shiki"), format!("// shiki-allow SHK-W001\n{src}")).unwrap();
    cli(d, &args, 1);
    fs::write(d.join("a.shiki"), "fn bad()->Int{true}").unwrap();
    cli(d, &["lint", "a.shiki", "--fix"], 1);
    assert_eq!(
        fs::read_to_string(d.join("a.shiki")).unwrap(),
        "fn bad()->Int{true}"
    );
}

#[test]
fn api_documents_checked_contracts_without_claiming_solver_success() {
    let dir = tempdir().unwrap();
    fs::write(dir.path().join("a.shiki"), PROGRAM).unwrap();
    let res = value(cli(dir.path(), &["doc", "a.shiki", "--format", "json"], 0));
    let f = &res["functions"][0];
    assert_eq!(f["documentation"], "Increase by one.");
    assert_eq!(f["status"], "typed");
    assert_eq!(f["requires"][0], "x < Int.MAX");
    assert_eq!(f["ensures"][0], "result > x");
    assert_eq!(res["functions"][1]["effects"][0], "Console");
    let md = cli(dir.path(), &["doc", "a.shiki"], 0);
    assert!(String::from_utf8(md.stdout).unwrap().contains("## `add`"));
}

#[test]
fn benchmark_and_fuzz_bound_work_and_report_reproducible_inputs() {
    let dir = tempdir().unwrap();
    let d = dir.path();
    fs::write(d.join("a.shiki"), PROGRAM).unwrap();
    let b = value(cli(
        d,
        &["bench", "a.shiki", "--format=json", "--iterations", "4"],
        0,
    ));
    assert_eq!(b["iterations"], 4);
    assert!(
        b["minNs"].as_u64() <= b["medianNs"].as_u64()
            && b["medianNs"].as_u64() <= b["maxNs"].as_u64()
    );
    let args = [
        "fuzz",
        "a.shiki",
        "--format=json",
        "--seed",
        "0",
        "--iterations",
        "64",
    ];
    let a = value(cli(d, &args, 0));
    assert_eq!(a, value(cli(d, &args, 0)));
    assert_eq!(
        a["accepted"].as_u64().unwrap() + a["rejected"].as_u64().unwrap(),
        64
    );
    for args in [
        ["bench", "--iterations", "0"],
        ["bench", "--suite", "unknown"],
        ["fuzz", "--suite", "arrays"],
        ["fuzz", "--iterations", "10001"],
        ["doc", "--steps", "1"],
        ["debug", "--break", "0"],
    ] {
        cli(d, &args, 2);
    }
    cli(d, &["bench", "--suite", "arrays", "a.shiki"], 2);
    cli(d, &["bench", "a.shiki", "--suite", "arrays"], 2);
    // --explain describes native code generation, so only a native build takes it.
    cli(d, &["build", "a.shiki", "--explain"], 2);
    cli(d, &["build", "a.shiki", "--target", "wasm", "--explain"], 2);
    cli(d, &["run", "a.shiki", "--target", "native", "--explain"], 2);
    fs::write(d.join("a.shiki"), "fn main(){assert false}").unwrap();
    cli(d, &["bench", "a.shiki"], 1);
}

#[test]
fn debug_stops_before_evaluation_and_exposes_the_current_scope() {
    let dir = tempdir().unwrap();
    let d = dir.path();
    fs::write(d.join("a.shiki"), PROGRAM).unwrap();
    let stop = value(cli(
        d,
        &["debug", "a.shiki", "--break", "11", "--format=json"],
        0,
    ));
    assert_eq!(stop["locals"]["n"], "41");
    assert_eq!(stop["line"], 11);
    let limited = cli(d, &["debug", "a.shiki", "--steps", "2", "--format=json"], 1);
    assert_eq!(
        String::from_utf8(limited.stdout).unwrap().lines().count(),
        2
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&limited.stderr).unwrap()["code"],
        "SHK-D001"
    );
    let mut child = Command::new(env!("CARGO_BIN_EXE_shiki"))
        .current_dir(d)
        .args(["debug", "a.shiki", "--interactive"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"step\nquit\n")
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    assert_eq!(String::from_utf8(out.stdout).unwrap().lines().count(), 2);
}

#[test]
fn explain_known_diagnostics_and_update_project_lock() {
    let dir = tempdir().unwrap();
    let d = dir.path();
    let help = value(cli(d, &["explain", "SHK-T001", "--format=json"], 0));
    assert!(help["advice"].as_str().unwrap().contains("type"));
    cli(d, &["explain", "SHK-Z999"], 1);
    cli(d, &["new", "demo"], 0);
    cli(d, &["update", "demo"], 0);
    assert!(d.join("demo/shiki.lock").is_file());
    cli(d, &["check", "demo", "--locked"], 0);
}

#[test]
fn newtype_helpers_are_not_source_functions_and_methods_have_owners() {
    let dir = tempdir().unwrap();
    let d = dir.path();
    fs::write(d.join("a.shiki"), "newtype Count = Int\n").unwrap();
    let report = value(cli(d, &["doc", "a.shiki", "--format=json"], 0));
    assert_eq!(report["functions"], serde_json::json!([]));
    cli(d, &["lint", "a.shiki"], 0);
    fs::write(
        d.join("a.shiki"),
        include_str!("../../../examples/type_system.shiki"),
    )
    .unwrap();
    let report = value(cli(d, &["doc", "a.shiki", "--format=json"], 0));
    assert!(
        report["functions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["name"] == "Sample.read"),
        "{report}"
    );
}

#[test]
fn doc_and_coverage_exclude_synthesized_default_helpers_and_auto_defaults() {
    // Regression tests for P1-5 (`shiki doc`) and P2-8 (`shiki test --coverage-lcov`).
    let dir = tempdir().unwrap();
    let d = dir.path();
    let src = "pub struct Opts {\n  pub tol: F64 = 1e-8,\n}\npub fn run() -> Opts { Opts { .. } }\n@test fn check_opts() {\n  let o = run()\n  assert o.tol == 1e-8\n}\n";
    fs::write(d.join("a.shiki"), src).unwrap();

    let report = value(cli(d, &["doc", "a.shiki", "--format=json"], 0));
    let names: Vec<&str> = report["functions"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|f| f["name"].as_str())
        .collect();
    assert_eq!(names, vec!["run"], "{report}");

    let lcov_path = d.join("cov.lcov");
    cli(
        d,
        &[
            "test",
            "a.shiki",
            "--coverage-lcov",
            lcov_path.to_str().unwrap(),
        ],
        0,
    );
    let lcov = fs::read_to_string(&lcov_path).unwrap();
    // Line 1 is `pub struct Opts {`: no probe may be emitted for auto-Default on line 1.
    assert!(
        !lcov.lines().any(|line| line.starts_with("DA:1,")),
        "unexpected coverage probe on struct declaration line:\n{lcov}"
    );
}
