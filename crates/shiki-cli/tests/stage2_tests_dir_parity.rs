//! Issue #739: Stage 2 direct `check` / `test` parity for package `tests/` integration tests.
#![cfg(not(target_family = "wasm"))]

use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

const CLI: &str = env!("CARGO_BIN_EXE_shiki");

fn external_stage2() -> Option<PathBuf> {
    std::env::var_os("SHIKI_TEST_STAGE2")
        .or_else(|| std::env::var_os("SHIKI_STAGE2_BIN"))
        .map(PathBuf::from)
}

fn run_cli(dir: &Path, cache: &Path, args: &[&str], stage2: Option<&Path>) -> Output {
    let mut cmd = Command::new(CLI);
    cmd.args(args)
        .current_dir(dir)
        .env("SHIKI_TEST_CACHE", cache);
    if let Some(bin) = stage2 {
        cmd.env("SHIKI_STAGE2_BIN", bin);
    }
    cmd.output().unwrap()
}

fn json_summary(out: &Output) -> Value {
    let lines: Vec<Value> = out
        .stderr
        .split(|b| *b == b'\n')
        .filter(|l| !l.is_empty())
        .map(|l| {
            serde_json::from_slice(l).unwrap_or_else(|e| {
                panic!(
                    "expected JSON line, got error {e} on stderr:\n{}",
                    String::from_utf8_lossy(&out.stderr)
                )
            })
        })
        .collect();
    lines
        .into_iter()
        .last()
        .unwrap_or_else(|| panic!("empty JSON output: {out:?}"))
}

fn test_names(summary: &Value) -> Vec<String> {
    summary["tests"]
        .as_array()
        .unwrap_or_else(|| panic!("missing tests array in {summary}"))
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_owned())
        .collect()
}

fn setup_workspace(root: &Path) -> (PathBuf, PathBuf) {
    let dep = root.join("dep-util");
    fs::create_dir_all(dep.join("src")).unwrap();
    fs::create_dir_all(dep.join("tests")).unwrap();
    fs::write(
        dep.join("shiki.toml"),
        "[package]\nname = \"dep-util\"\nversion = \"0.1.0\"\nedition = \"2026\"\n\n[dependencies]\n",
    )
    .unwrap();
    fs::write(dep.join("src/lib.shiki"), "pub fn offset() -> Int { 10 }\n").unwrap();
    // Dependency tests/ must never be checked or executed as root package tests.
    fs::write(
        dep.join("tests/dep_only.shiki"),
        "import dep_util\n\n@test fn dep_test_must_not_run() {\n  assert dep_util.offset() == -1\n}\n",
    )
    .unwrap();
    fs::write(
        dep.join("tests/dep_broken.shiki"),
        "fn dep_type_error() -> Int { \"broken\" }\n",
    )
    .unwrap();

    let pkg = root.join("geo-lib");
    fs::create_dir_all(pkg.join("src")).unwrap();
    fs::create_dir_all(pkg.join("tests/nested")).unwrap();
    fs::write(
        pkg.join("shiki.toml"),
        "[package]\nname = \"geo-lib\"\nversion = \"0.1.0\"\nedition = \"2026\"\n\n[dependencies]\ndep_util = { path = \"../dep-util\" }\n",
    )
    .unwrap();
    fs::write(
        pkg.join("src/lib.shiki"),
        "module lib\n\npub fn double(n: Int) -> Int { n * 2 }\n\npub(pkg) fn internal_only() -> Int { 99 }\n\n@test fn doubles() {\n  assert double(21) == 42\n}\n",
    )
    .unwrap();
    fs::write(
        pkg.join("src/helper.shiki"),
        "import dep_util\n\npub fn shifted(n: Int) -> Int { n + dep_util.offset() }\n\n@test fn shifts() {\n  assert shifted(5) == 15\n}\n",
    )
    .unwrap();
    fs::write(
        pkg.join("tests/integ.shiki"),
        "import geo_lib\nimport geo_lib.helper as h\nimport dep_util\n\n@test fn doubles_twice() {\n  assert geo_lib.double(geo_lib.double(1)) == 4\n}\n\n@test fn uses_helper_and_dep() {\n  assert h.shifted(dep_util.offset()) == 20\n}\n",
    )
    .unwrap();
    fs::write(
        pkg.join("tests/nested/deep.shiki"),
        "import geo_lib as g\n\n@test fn nested_passes() {\n  assert g.double(3) == 6\n}\n\n@test fn nested_check() {\n  assert g.double(4) == 8\n}\n",
    )
    .unwrap();
    (pkg, dep)
}

#[test]
fn package_tests_dir_check_and_test_mode_parity() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let cache = root.join("cache");
    let (pkg, _dep) = setup_workspace(root);
    let stage2 = external_stage2();

    let expected_names = vec![
        "lib.doubles".to_owned(),
        "helper.shifts".to_owned(),
        "tests.integ.doubles_twice".to_owned(),
        "tests.integ.uses_helper_and_dep".to_owned(),
        "tests.nested.deep.nested_passes".to_owned(),
        "tests.nested.deep.nested_check".to_owned(),
    ];

    // 1. `shiki check` succeeds on valid src/ + tests/ while ignoring dep-util/tests/.
    let check_ok = run_cli(&pkg, &cache, &["check"], stage2.as_deref());
    assert!(
        check_ok.status.success(),
        "check failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&check_ok.stdout),
        String::from_utf8_lossy(&check_ok.stderr)
    );

    // 2. Default `shiki test`, `--junit`, `--coverage-lcov`, and `--failed` discover
    // the exact same test list and count.
    let direct = run_cli(&pkg, &cache, &["test", "--format=json"], stage2.as_deref());
    assert!(direct.status.success(), "direct test failed: {direct:?}");
    let direct_json = json_summary(&direct);
    assert_eq!(direct_json["passed"], 6, "{direct_json}");
    assert_eq!(test_names(&direct_json), expected_names);

    let junit_file = root.join("report.xml");
    let junit = run_cli(
        &pkg,
        &cache,
        &[
            "test",
            "--junit",
            junit_file.to_str().unwrap(),
            "--format=json",
        ],
        stage2.as_deref(),
    );
    assert!(junit.status.success(), "junit test failed: {junit:?}");
    let junit_json = json_summary(&junit);
    assert_eq!(junit_json["passed"], 6, "{junit_json}");
    assert_eq!(test_names(&junit_json), expected_names);
    let xml = fs::read_to_string(&junit_file).unwrap();
    assert!(
        xml.contains("tests=\"6\" failures=\"0\""),
        "unexpected junit xml:\n{xml}"
    );
    assert!(
        xml.contains("deep.shiki"),
        "junit missing nested integration test:\n{xml}"
    );
    assert!(
        !xml.contains("dep_test_must_not_run"),
        "dependency test leaked into junit:\n{xml}"
    );

    let lcov_file = root.join("coverage.info");
    let lcov = run_cli(
        &pkg,
        &cache,
        &[
            "test",
            "--coverage-lcov",
            lcov_file.to_str().unwrap(),
            "--format=json",
        ],
        stage2.as_deref(),
    );
    assert!(lcov.status.success(), "lcov test failed: {lcov:?}");
    let lcov_json = json_summary(&lcov);
    assert_eq!(lcov_json["passed"], 6, "{lcov_json}");
    assert_eq!(test_names(&lcov_json), expected_names);
    let lcov_text = fs::read_to_string(&lcov_file).unwrap();
    assert!(
        lcov_text.contains("integ.shiki") && lcov_text.contains("lib.shiki"),
        "lcov missing expected files:\n{lcov_text}"
    );

    let failed_empty = run_cli(
        &pkg,
        &cache,
        &["test", "--failed", "--format=json"],
        stage2.as_deref(),
    );
    assert!(
        failed_empty.status.success(),
        "--failed test failed: {failed_empty:?}"
    );
    let failed_empty_json = json_summary(&failed_empty);
    assert_eq!(failed_empty_json["skipped"], 6, "{failed_empty_json}");
    assert_eq!(test_names(&failed_empty_json), expected_names);

    // Standalone Stage 2 binary (when available) also matches directly.
    if let Some(bin) = stage2.as_deref() {
        let standalone_check = Command::new(bin)
            .args(["check", "."])
            .current_dir(&pkg)
            .output()
            .unwrap();
        assert!(
            standalone_check.status.success(),
            "standalone Stage 2 check failed: {standalone_check:?}"
        );
        let standalone_test = Command::new(bin)
            .args(["test", ".", "--format=json"])
            .current_dir(&pkg)
            .output()
            .unwrap();
        assert!(
            standalone_test.status.success(),
            "standalone Stage 2 test failed: {standalone_test:?}"
        );
        let standalone_json = json_summary(&standalone_test);
        assert_eq!(standalone_json["passed"], 6, "{standalone_json}");
        assert_eq!(test_names(&standalone_json), expected_names);
    }

    // 3. Failing integration test is reported identically and re-run by `--failed`.
    let deep_path = pkg.join("tests/nested/deep.shiki");
    let valid_deep = fs::read_to_string(&deep_path).unwrap();
    fs::write(
        &deep_path,
        "import geo_lib as g\n\n@test fn nested_passes() {\n  assert g.double(3) == 6\n}\n\n@test fn nested_check() {\n  assert g.double(4) == 9\n}\n",
    )
    .unwrap();

    let direct_fail = run_cli(&pkg, &cache, &["test", "--format=json"], stage2.as_deref());
    assert_eq!(direct_fail.status.code(), Some(1), "{direct_fail:?}");
    let direct_fail_json = json_summary(&direct_fail);
    assert_eq!(direct_fail_json["passed"], 5, "{direct_fail_json}");
    assert_eq!(direct_fail_json["failed"], 1, "{direct_fail_json}");
    assert_eq!(
        direct_fail_json["failures"],
        serde_json::json!(["tests.nested.deep.nested_check"])
    );
    assert_eq!(test_names(&direct_fail_json), expected_names);

    let junit_fail = run_cli(
        &pkg,
        &cache,
        &[
            "test",
            "--junit",
            root.join("fail.xml").to_str().unwrap(),
            "--format=json",
        ],
        stage2.as_deref(),
    );
    assert_eq!(junit_fail.status.code(), Some(1), "{junit_fail:?}");
    let junit_fail_json = json_summary(&junit_fail);
    assert_eq!(junit_fail_json["failures"], direct_fail_json["failures"]);
    assert_eq!(test_names(&junit_fail_json), expected_names);

    let rerun_failed = run_cli(
        &pkg,
        &cache,
        &["test", "--failed", "--format=json"],
        stage2.as_deref(),
    );
    assert_eq!(rerun_failed.status.code(), Some(1), "{rerun_failed:?}");
    let rerun_failed_json = json_summary(&rerun_failed);
    assert_eq!(rerun_failed_json["passed"], 0, "{rerun_failed_json}");
    assert_eq!(rerun_failed_json["failed"], 1, "{rerun_failed_json}");
    assert_eq!(rerun_failed_json["skipped"], 5, "{rerun_failed_json}");
    assert_eq!(
        rerun_failed_json["failures"],
        serde_json::json!(["tests.nested.deep.nested_check"])
    );
    assert_eq!(test_names(&rerun_failed_json), expected_names);

    // 4. `shiki check` catches type errors and pub(pkg) boundary violations in tests/.
    fs::write(&deep_path, "fn bad() -> Int { \"nope\" }\n").unwrap();
    let check_type_err = run_cli(&pkg, &cache, &["check"], stage2.as_deref());
    assert!(
        !check_type_err.status.success(),
        "check should fail on type error in tests/"
    );
    let stderr = String::from_utf8_lossy(&check_type_err.stderr);
    assert!(
        stderr.contains("SHK-T001") && stderr.contains("deep.shiki"),
        "expected SHK-T001 on deep.shiki, got:\n{stderr}"
    );
    if let Some(bin) = stage2.as_deref() {
        let standalone_err = Command::new(bin)
            .args(["check", "."])
            .current_dir(&pkg)
            .output()
            .unwrap();
        assert!(!standalone_err.status.success());
        let s = String::from_utf8_lossy(&standalone_err.stderr);
        assert!(
            s.contains("SHK-T001") && s.contains("deep.shiki"),
            "standalone Stage 2 check should catch SHK-T001 in tests/, got:\n{s}"
        );
    }

    fs::write(&deep_path, valid_deep).unwrap();
    let integ_path = pkg.join("tests/integ.shiki");
    fs::write(
        &integ_path,
        "import geo_lib\n\n@test fn leaks_internal() {\n  assert geo_lib.internal_only() == 99\n}\n",
    )
    .unwrap();
    let check_vis_err = run_cli(&pkg, &cache, &["check"], stage2.as_deref());
    assert!(
        !check_vis_err.status.success(),
        "check should reject pub(pkg) access from tests/"
    );
    let stderr = String::from_utf8_lossy(&check_vis_err.stderr);
    assert!(
        stderr.contains("SHK-N004"),
        "expected SHK-N004 for pub(pkg) access from tests/, got:\n{stderr}"
    );
}

#[test]
fn package_build_and_run_ignore_tests_directory() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let cache = root.join("cache");
    let app = root.join("demo-app");
    fs::create_dir_all(app.join("src")).unwrap();
    fs::create_dir_all(app.join("tests")).unwrap();
    fs::write(
        app.join("shiki.toml"),
        "[package]\nname = \"demo-app\"\nversion = \"0.1.0\"\nedition = \"2026\"\n\n[dependencies]\n",
    )
    .unwrap();
    fs::write(
        app.join("src/main.shiki"),
        "fn main() effects { Console } {\n  println(\"ok\")\n}\n",
    )
    .unwrap();
    // Broken integration test must fail `check` but must NOT break `build` or `run`.
    fs::write(
        app.join("tests/broken.shiki"),
        "fn bad() -> Int { \"not an int\" }\n",
    )
    .unwrap();

    let stage2 = external_stage2();

    let check = run_cli(&app, &cache, &["check"], stage2.as_deref());
    assert!(!check.status.success(), "check must catch broken tests/");
    assert!(
        String::from_utf8_lossy(&check.stderr).contains("SHK-T001"),
        "{check:?}"
    );

    let out_wasm = root.join("demo.wasm");
    let build = run_cli(
        &app,
        &cache,
        &[
            "build",
            "--target",
            "wasm",
            "-o",
            out_wasm.to_str().unwrap(),
        ],
        stage2.as_deref(),
    );
    assert!(
        build.status.success() && out_wasm.is_file(),
        "build should ignore tests/: {build:?}"
    );

    let run = run_cli(
        &app,
        &cache,
        &["run", "--target", "interpreter"],
        stage2.as_deref(),
    );
    assert!(
        run.status.success() && run.stdout == b"ok\n",
        "run should ignore tests/: {run:?}"
    );
}
