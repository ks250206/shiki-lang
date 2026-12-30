//! Issue #739: Stage 2 direct `check` / `test` parity for package `tests/` integration tests.
//! Registered as a `selfhost_*` test binary so CI `selfhost` shards execute it under Stage 2.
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
        .stdout
        .split(|b| *b == b'\n')
        .filter(|l| !l.is_empty())
        .map(|l| {
            serde_json::from_slice(l).unwrap_or_else(|e| {
                panic!(
                    "expected JSON line, got error {e} on stdout:\n{}",
                    String::from_utf8_lossy(&out.stdout)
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

/// Set up a package workspace covering:
/// - root `src/lib.shiki` + `src/helper.shiki`
/// - path dependency `dep-util` whose `src/lib.shiki` imports its own `src/helper.shiki`
///   (testing package-qualified canonical module identity without root/dep collision!)
/// - `dep-util/tests/` containing failing & invalid files that must never run/check
/// - root `tests/a/b.shiki`, `tests/a.shiki`, `tests/integ.shiki`, `tests/lib.shiki`,
///   and `tests/nested/deep.shiki` (testing component-wise path sorting + `tests/lib.shiki`
///   naming as `tests.<fn>`!)
fn setup_workspace(root: &Path) -> (PathBuf, PathBuf) {
    let dep = root.join("dep-util");
    fs::create_dir_all(dep.join("src")).unwrap();
    fs::create_dir_all(dep.join("tests")).unwrap();
    fs::write(
        dep.join("shiki.toml"),
        "[package]\nname = \"dep-util\"\nversion = \"0.1.0\"\nedition = \"2026\"\n\n[dependencies]\n",
    )
    .unwrap();
    // Dependency has its own `src/helper.shiki` with the same filename as root's `src/helper.shiki`.
    fs::write(
        dep.join("src/helper.shiki"),
        "pub fn dep_bias() -> Int { 7 }\n",
    )
    .unwrap();
    fs::write(
        dep.join("src/lib.shiki"),
        "import helper\n\npub fn offset() -> Int { 3 + helper.dep_bias() }\n",
    )
    .unwrap();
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
    fs::create_dir_all(pkg.join("tests/a")).unwrap();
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
    // Component-wise ordering: `tests/a/b.shiki` MUST sort BEFORE `tests/a.shiki`.
    fs::write(
        pkg.join("tests/a/b.shiki"),
        "import geo_lib\n\n@test fn nested_first() {\n  assert geo_lib.double(1) == 2\n}\n",
    )
    .unwrap();
    fs::write(
        pkg.join("tests/a.shiki"),
        "import geo_lib\n\n@test fn flat_second() {\n  assert geo_lib.double(2) == 4\n}\n",
    )
    .unwrap();
    fs::write(
        pkg.join("tests/integ.shiki"),
        "import geo_lib\nimport geo_lib.helper as h\nimport dep_util\n\n@test fn doubles_twice() {\n  assert geo_lib.double(geo_lib.double(1)) == 4\n}\n\n@test fn uses_helper_and_dep() {\n  assert h.shifted(dep_util.offset()) == 20\n}\n",
    )
    .unwrap();
    // `tests/lib.shiki` must be named `tests.<fn>`, NOT `tests.lib.<fn>`.
    fs::write(
        pkg.join("tests/lib.shiki"),
        "import geo_lib\n\n@test fn lib_root_case() {\n  assert geo_lib.double(5) == 10\n}\n",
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
        "tests.a.b.nested_first".to_owned(),
        "tests.a.flat_second".to_owned(),
        "tests.integ.doubles_twice".to_owned(),
        "tests.integ.uses_helper_and_dep".to_owned(),
        "tests.lib_root_case".to_owned(),
        "tests.nested.deep.nested_passes".to_owned(),
        "tests.nested.deep.nested_check".to_owned(),
    ];

    // 1. `shiki check` succeeds on valid src/ + tests/ (with root & dep both having helper.shiki)
    // while ignoring dep-util/tests/.
    let check_ok = run_cli(&pkg, &cache, &["check"], stage2.as_deref());
    assert!(
        check_ok.status.success(),
        "check failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&check_ok.stdout),
        String::from_utf8_lossy(&check_ok.stderr)
    );

    // 2. Default `shiki test`, `--junit`, `--coverage-lcov`, and `--failed` discover
    // the exact same test list, names, and component-wise order.
    let direct = run_cli(&pkg, &cache, &["test", "--format=json"], stage2.as_deref());
    assert!(direct.status.success(), "direct test failed: {direct:?}");
    let direct_json = json_summary(&direct);
    assert_eq!(direct_json["passed"], 9, "{direct_json}");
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
    assert_eq!(junit_json["passed"], 9, "{junit_json}");
    assert_eq!(test_names(&junit_json), expected_names);
    let xml = fs::read_to_string(&junit_file).unwrap();
    assert!(
        xml.contains("tests=\"9\" failures=\"0\""),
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
            "--frontend",
            "stage0", // Only the interpreter supplies line probes (ADR 0399).
            "--coverage-lcov",
            lcov_file.to_str().unwrap(),
            "--format=json",
        ],
        stage2.as_deref(),
    );
    assert!(lcov.status.success(), "lcov test failed: {lcov:?}");
    let lcov_json = json_summary(&lcov);
    assert_eq!(lcov_json["passed"], 9, "{lcov_json}");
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
    assert_eq!(failed_empty_json["skipped"], 9, "{failed_empty_json}");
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
            .env("SHIKI_TEST_CACHE", &cache)
            .output()
            .unwrap();
        assert!(
            standalone_test.status.success(),
            "standalone Stage 2 test failed: {standalone_test:?}"
        );
        let standalone_json = json_summary(&standalone_test);
        assert_eq!(standalone_json["passed"], 9, "{standalone_json}");
        assert_eq!(test_names(&standalone_json), expected_names);
    }

    // 3. Direct Stage 2 `shiki test` failure updates the failed-test record immediately:
    // running `shiki test --failed` with a FRESH cache and NO `--junit` in between
    // must re-run the exact failed test(s) under `tests/` and clear once fixed.
    let fresh_cache = root.join("fresh-cache");
    let deep_path = pkg.join("tests/nested/deep.shiki");
    let valid_deep = fs::read_to_string(&deep_path).unwrap();
    fs::write(
        &deep_path,
        "import geo_lib as g\n\n@test fn nested_passes() {\n  assert g.double(3) == 6\n}\n\n@test fn nested_check() {\n  assert g.double(4) == 9\n}\n",
    )
    .unwrap();

    let direct_fail = run_cli(
        &pkg,
        &fresh_cache,
        &["test", "--format=json"],
        stage2.as_deref(),
    );
    assert_eq!(direct_fail.status.code(), Some(1), "{direct_fail:?}");
    let direct_fail_json = json_summary(&direct_fail);
    assert_eq!(direct_fail_json["passed"], 8, "{direct_fail_json}");
    assert_eq!(direct_fail_json["failed"], 1, "{direct_fail_json}");
    assert_eq!(
        direct_fail_json["failures"],
        serde_json::json!(["tests.nested.deep.nested_check"])
    );
    assert_eq!(test_names(&direct_fail_json), expected_names);

    // Immediately run `--failed` with NO `--junit` in between!
    let rerun_failed = run_cli(
        &pkg,
        &fresh_cache,
        &["test", "--failed", "--format=json"],
        stage2.as_deref(),
    );
    assert_eq!(rerun_failed.status.code(), Some(1), "{rerun_failed:?}");
    let rerun_failed_json = json_summary(&rerun_failed);
    assert_eq!(rerun_failed_json["passed"], 0, "{rerun_failed_json}");
    assert_eq!(rerun_failed_json["failed"], 1, "{rerun_failed_json}");
    assert_eq!(rerun_failed_json["skipped"], 8, "{rerun_failed_json}");
    assert_eq!(
        rerun_failed_json["failures"],
        serde_json::json!(["tests.nested.deep.nested_check"])
    );
    assert_eq!(test_names(&rerun_failed_json), expected_names);

    // Fix the failure and run direct Stage 2 `shiki test` again -> clears failed record.
    fs::write(&deep_path, &valid_deep).unwrap();
    let direct_pass = run_cli(
        &pkg,
        &fresh_cache,
        &["test", "--format=json"],
        stage2.as_deref(),
    );
    assert!(direct_pass.status.success(), "{direct_pass:?}");
    let after_clear = run_cli(
        &pkg,
        &fresh_cache,
        &["test", "--failed", "--format=json"],
        stage2.as_deref(),
    );
    assert!(after_clear.status.success(), "{after_clear:?}");
    let after_clear_json = json_summary(&after_clear);
    assert_eq!(after_clear_json["passed"], 0, "{after_clear_json}");
    assert_eq!(after_clear_json["skipped"], 9, "{after_clear_json}");
    assert_eq!(test_names(&after_clear_json), expected_names);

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
fn package_build_and_run_ignore_tests_including_missing_imports() {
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
    // Non-fallbackable SHK-I002 in tests/ must fail `check` but must NOT break
    // host-routed `run --target interpreter`, `run`, or `build` preflight!
    fs::write(
        app.join("tests/broken.shiki"),
        "import missing\n\n@test fn bad() { assert true }\n",
    )
    .unwrap();

    let stage2 = external_stage2();

    let check = run_cli(&app, &cache, &["check"], stage2.as_deref());
    assert!(!check.status.success(), "check must catch broken tests/");
    assert!(
        String::from_utf8_lossy(&check.stderr).contains("SHK-I002"),
        "expected SHK-I002 from tests/broken.shiki: {check:?}"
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
        "host-routed run --target interpreter should ignore tests/: {run:?}"
    );

    let run_default = run_cli(&app, &cache, &["run"], stage2.as_deref());
    assert!(
        run_default.status.success() && run_default.stdout == b"ok\n",
        "default run should ignore tests/: {run_default:?}"
    );
}

#[test]
fn package_without_tests_deduplicates_dep_and_dep_lib_and_isolates_helpers() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let cache = root.join("cache");

    let dep = root.join("dep");
    fs::create_dir_all(dep.join("src")).unwrap();
    fs::write(
        dep.join("shiki.toml"),
        "[package]\nname = \"dep\"\nversion = \"0.1.0\"\nedition = \"2026\"\n\n[dependencies]\n",
    )
    .unwrap();
    fs::write(
        dep.join("src/helper.shiki"),
        "pub fn seed() -> Int { 20 }\n",
    )
    .unwrap();
    fs::write(
        dep.join("src/lib.shiki"),
        "import helper\n\npub fn value() -> Int { helper.seed() + 1 }\n",
    )
    .unwrap();

    let app = root.join("app");
    fs::create_dir_all(app.join("src")).unwrap();
    fs::write(
        app.join("shiki.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2026\"\n\n[dependencies]\ndep = { path = \"../dep\" }\n",
    )
    .unwrap();
    fs::write(
        app.join("src/helper.shiki"),
        "pub fn seed() -> Int { 100 }\n",
    )
    .unwrap();
    // No tests/ directory! Imports both `dep as a` and `dep.lib as b` plus root's `helper`.
    fs::write(
        app.join("src/main.shiki"),
        "import dep as a\nimport dep.lib as b\nimport helper\n\n@test fn aliases_and_helpers() {\n  assert a.value() + b.value() + helper.seed() == 142\n}\n\nfn main() effects { Console } {\n  println(a.value() + b.value() + helper.seed())\n}\n",
    )
    .unwrap();

    let stage2 = external_stage2();

    let check = run_cli(&app, &cache, &["check"], stage2.as_deref());
    assert!(check.status.success(), "check failed: {check:?}");

    let test = run_cli(&app, &cache, &["test", "--format=json"], stage2.as_deref());
    assert!(test.status.success(), "test failed: {test:?}");
    let summary = json_summary(&test);
    assert_eq!(summary["passed"], 1, "{summary}");
    assert_eq!(test_names(&summary), vec!["aliases_and_helpers".to_owned()]);

    let run = run_cli(
        &app,
        &cache,
        &["run", "--target", "interpreter"],
        stage2.as_deref(),
    );
    assert!(
        run.status.success() && run.stdout == b"142\n",
        "run failed: {run:?}"
    );

    let out_js = root.join("app.mjs");
    let build_js = run_cli(
        &app,
        &cache,
        &["build", "--target", "js", "-o", out_js.to_str().unwrap()],
        stage2.as_deref(),
    );
    assert!(
        build_js.status.success() && out_js.is_file(),
        "js build failed: {build_js:?}"
    );

    if cfg!(shiki_embedded_stage2) || stage2.is_some() {
        let out_wasm = root.join("app.wasm");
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
            "stage2 wasm build failed: {build:?}"
        );
    }

    if let Some(bin) = stage2.as_deref() {
        let standalone_check = Command::new(bin)
            .args(["check", "."])
            .current_dir(&app)
            .output()
            .unwrap();
        assert!(
            standalone_check.status.success(),
            "standalone check failed: {standalone_check:?}"
        );
        let standalone_wasm = root.join("standalone-app.wasm");
        let standalone_build = Command::new(bin)
            .args([
                "build",
                ".",
                "--target",
                "wasm",
                "-o",
                standalone_wasm.to_str().unwrap(),
            ])
            .current_dir(&app)
            .output()
            .unwrap();
        assert!(
            standalone_build.status.success() && standalone_wasm.is_file(),
            "standalone wasm build failed: {standalone_build:?}"
        );
    }
}

/// The name under which `tests/` is mounted hides neither a module of `src/`
/// nor a dependency (ADR 0389): every test runs exactly once.
#[test]
fn integration_tests_mount_hides_no_module_and_no_dependency() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let write = |file: &str, text: &str| {
        let path = root.join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    };
    let manifest = |name: &str, deps: &str| {
        format!(
            "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2026\"\n\n[dependencies]\n{deps}"
        )
    };
    write("other/shiki.toml", &manifest("other", ""));
    write("other/src/lib.shiki", "pub fn seven() -> Int { 7 }\n");
    let stage2 = external_stage2();

    // (package, other modules of src/, dependency, the mount)
    let hidden = "pub fn five() -> Int { 5 }\n@test fn in_hidden() { assert five() == 5 }\n";
    let other = "__shiki_tests = { path = \"../other\" }\n";
    for (name, modules, deps, mount) in [
        ("one", &[][..], "", "__shiki_tests"),
        ("file", &["__shiki_tests.shiki"], "", "__shiki_tests_1"),
        ("dir", &["__shiki_tests/lib.shiki"], "", "__shiki_tests_1"),
        ("alias", &[], other, "__shiki_tests_1"),
        ("both", &["__shiki_tests_1.shiki"], other, "__shiki_tests_2"),
    ] {
        write(&format!("{name}/shiki.toml"), &manifest(name, deps));
        // The package itself uses what the mount could hide.
        let mut lib = String::new();
        let mut value = "2".to_owned();
        let mut expected = Vec::new();
        for file in modules {
            write(&format!("{name}/src/{file}"), hidden);
            let module = file.trim_end_matches(".shiki").replace('/', ".");
            lib += &format!("import {module} as hidden\n");
            value += " + hidden.five()";
            expected.push(format!("{module}.in_hidden"));
        }
        if !deps.is_empty() {
            lib += "import __shiki_tests as other\n";
            value += " + other.seven()";
        }
        let total = 2 + 5 * modules.len() + if deps.is_empty() { 0 } else { 7 };
        lib += &format!(
            "pub fn total() -> Int {{ {value} }}\n@test fn in_lib() {{ assert total() == {total} }}\n"
        );
        write(&format!("{name}/src/lib.shiki"), &lib);
        write(
            &format!("{name}/src/tests.shiki"),
            "@test fn in_tests() { assert 1 + 1 == 2 }\n",
        );
        write(
            &format!("{name}/tests/lib.shiki"),
            &format!("import {name}\n@test fn in_dir() {{ assert {name}.total() == {total} }}\n"),
        );
        write(
            &format!("{name}/tests/more.shiki"),
            "@test fn in_more() { assert true }\n",
        );
        // A module comes after its imports.
        expected.push("lib.in_lib".into());
        expected.push("tests.in_tests".into());
        expected.push(format!("{mount}.in_dir"));
        expected.push(format!("{mount}.more.in_more"));

        let pkg = root.join(name);
        let cache = root.join(format!("cache-{name}"));
        let check = |what: &str, out: Output| {
            assert!(out.status.success(), "{name} {what}: {out:?}");
            let summary = json_summary(&out);
            assert_eq!(
                summary["passed"],
                expected.len(),
                "{name} {what}: {summary}"
            );
            assert_eq!(test_names(&summary), expected, "{name} {what}");
        };
        let out = run_cli(&pkg, &cache, &["check"], stage2.as_deref());
        assert!(out.status.success(), "{name} check: {out:?}");
        let args = ["test", "--format=json"];
        check("test", run_cli(&pkg, &cache, &args, stage2.as_deref()));
        let selected = [&args[..], &["--frontend", "stage0"]].concat();
        check("stage0", run_cli(&pkg, &cache, &selected, None));
        if let Some(bin) = stage2.as_deref() {
            let mut cmd = Command::new(bin);
            cmd.args(["test", ".", "--format=json"])
                .current_dir(&pkg)
                .env("SHIKI_TEST_CACHE", &cache);
            check("standalone", cmd.output().unwrap());
        }
    }
}

#[test]
fn single_file_test_failure_record_uses_full_path_without_collision() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let cache = root.join("cache");
    fs::create_dir_all(root.join("sub")).unwrap();
    fs::create_dir_all(root.join("other")).unwrap();

    let sub_file = root.join("sub/foo.shiki");
    let other_file = root.join("other/foo.shiki");
    fs::write(
        &sub_file,
        "@test fn ok_case() { assert true }\n\n@test fn broken_case() { assert 1 == 2 }\n",
    )
    .unwrap();
    fs::write(
        &other_file,
        "@test fn ok_case() { assert true }\n\n@test fn broken_case() { assert true }\n",
    )
    .unwrap();

    let stage2 = external_stage2();

    // Direct single-file `shiki test sub/foo.shiki` fails and records under canonical `sub/foo.shiki`.
    let fail = run_cli(
        root,
        &cache,
        &["test", "sub/foo.shiki", "--format=json"],
        stage2.as_deref(),
    );
    assert_eq!(fail.status.code(), Some(1), "{fail:?}");
    let fail_json = json_summary(&fail);
    assert_eq!(fail_json["passed"], 1, "{fail_json}");
    assert_eq!(fail_json["failed"], 1, "{fail_json}");
    assert_eq!(fail_json["failures"], serde_json::json!(["broken_case"]));

    // Immediately running `shiki test sub/foo.shiki --failed` re-runs ONLY `broken_case`.
    let rerun = run_cli(
        root,
        &cache,
        &["test", "sub/foo.shiki", "--failed", "--format=json"],
        stage2.as_deref(),
    );
    assert_eq!(rerun.status.code(), Some(1), "{rerun:?}");
    let rerun_json = json_summary(&rerun);
    assert_eq!(rerun_json["passed"], 0, "{rerun_json}");
    assert_eq!(rerun_json["failed"], 1, "{rerun_json}");
    assert_eq!(rerun_json["skipped"], 1, "{rerun_json}");
    assert_eq!(rerun_json["failures"], serde_json::json!(["broken_case"]));

    // Sibling `other/foo.shiki` has the same basename but MUST NOT collide with `sub/foo.shiki`'s record.
    let other_rerun = run_cli(
        root,
        &cache,
        &["test", "other/foo.shiki", "--failed", "--format=json"],
        stage2.as_deref(),
    );
    assert!(other_rerun.status.success(), "{other_rerun:?}");
    let other_json = json_summary(&other_rerun);
    assert_eq!(other_json["passed"], 0, "{other_json}");
    assert_eq!(other_json["skipped"], 2, "{other_json}");

    // Fixing `sub/foo.shiki` and running direct `shiki test sub/foo.shiki` clears its record.
    fs::write(
        &sub_file,
        "@test fn ok_case() { assert true }\n\n@test fn broken_case() { assert 2 == 2 }\n",
    )
    .unwrap();
    let pass = run_cli(
        root,
        &cache,
        &["test", "sub/foo.shiki", "--format=json"],
        stage2.as_deref(),
    );
    assert!(pass.status.success(), "{pass:?}");
    let cleared = run_cli(
        root,
        &cache,
        &["test", "sub/foo.shiki", "--failed", "--format=json"],
        stage2.as_deref(),
    );
    assert!(cleared.status.success(), "{cleared:?}");
    let cleared_json = json_summary(&cleared);
    assert_eq!(cleared_json["passed"], 0, "{cleared_json}");
    assert_eq!(cleared_json["skipped"], 2, "{cleared_json}");
}

#[test]
fn package_prove_with_dependency_importing_bundled_stdlib() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let cache = root.join("cache");

    let dep = root.join("const-dep");
    fs::create_dir_all(dep.join("src")).unwrap();
    fs::write(
        dep.join("shiki.toml"),
        "[package]\nname = \"const-dep\"\nversion = \"0.1.0\"\nedition = \"2026\"\n\n[dependencies]\n",
    )
    .unwrap();
    fs::write(
        dep.join("src/lib.shiki"),
        "import std.constants\n\npub fn light_speed() -> Quantity[F64, MeterPerSecond] { constants.c() }\n",
    )
    .unwrap();

    let app = root.join("prove-app");
    fs::create_dir_all(app.join("src")).unwrap();
    fs::write(
        app.join("shiki.toml"),
        "[package]\nname = \"prove-app\"\nversion = \"0.1.0\"\nedition = \"2026\"\n\n[dependencies]\nconst_dep = { path = \"../const-dep\" }\n",
    )
    .unwrap();
    fs::write(
        app.join("src/main.shiki"),
        "import const_dep\n\ntheorem trivial_ok(n: Nat): n == n by { simp }\n\nfn main() {\n  let _ = const_dep.light_speed()\n}\n",
    )
    .unwrap();

    let stage2 = external_stage2();
    let prove = run_cli(&app, &cache, &["prove"], stage2.as_deref());
    assert!(
        prove.status.success(),
        "prove failed when dependency imports std.constants:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&prove.stdout),
        String::from_utf8_lossy(&prove.stderr)
    );
    if let Some(bin) = stage2.as_deref() {
        let standalone = Command::new(bin)
            .args(["prove", "."])
            .current_dir(&app)
            .output()
            .unwrap();
        assert!(
            standalone.status.success(),
            "standalone Stage 2 prove failed:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&standalone.stdout),
            String::from_utf8_lossy(&standalone.stderr)
        );
    }

    // Also verify a dependency importing `std.math` never hits `invalid vc1 source reference`.
    fs::write(
        dep.join("src/lib.shiki"),
        "import std.math\n\npub fn light_speed() -> F64 { math.pi() }\n",
    )
    .unwrap();
    let math_prove = run_cli(&app, &cache, &["prove"], stage2.as_deref());
    let stderr = String::from_utf8_lossy(&math_prove.stderr);
    assert!(
        !stderr.contains("invalid vc1 source reference"),
        "prove failed with invalid vc1 source reference on dependency std.math:\n{stderr}"
    );
}

/// #1099: `tests/` may convert its own records, private fields included,
/// through the `T: Codec` functions of the package. Both frontends agree, for
/// the whole package and for one file, which the host runner always checks.
#[test]
fn package_tests_convert_private_records_through_codec_bounds() {
    let tmp = tempfile::tempdir().unwrap();
    let pkg = tmp.path().join("demo");
    fs::create_dir_all(pkg.join("src")).unwrap();
    fs::create_dir_all(pkg.join("tests")).unwrap();
    let write = |path: &str, text: &str| fs::write(pkg.join(path), text).unwrap();
    write(
        "shiki.toml",
        "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2026\"\n",
    );
    write(
        "src/lib.shiki",
        r#"pub struct Page[T] { items: Array[T], total: Int }
pub fn first[T](p: Page[T]) -> Option[T] { p.items.get(0) }
pub fn parse[T: Codec](s: String) -> Result[T, String] { Json.decode[T](s) }
pub fn encode[T: Codec](x: T) -> Result[String, String] { Json.encode(x) }
pub fn toml[T: Codec](x: T) -> Result[T, String] { Toml.decode[T](Toml.encode(x)?) }
pub fn yaml[T: Codec](x: T) -> Result[T, String] { Yaml.decode[T](Yaml.encode(x)?) }
pub fn page[T: Codec](s: String) -> Result[Page[T], String] { parse[Page[T]](s) }
"#,
    );
    write(
        "src/hop.shiki",
        r#"import lib
import other
pub fn page[T: Codec](s: String) -> Result[lib.Page[T], String] { lib.page[T](s) }
@test fn package_fields() { assert lib.encode(other.shared()) == Ok("{\"id\":4}") }
"#,
    );
    write(
        "src/other.shiki",
        r#"pub struct Shared { pub(pkg) id: Int }
pub fn shared() -> Shared { Shared { id: 4 } }
pub struct Hidden { secret: Int }
pub fn hidden() -> Hidden { Hidden { secret: 1 } }
"#,
    );
    let stage2 = external_stage2();
    // Every run gets its own cache, so none replays another's result.
    let run = |name: &str, args: &[&str]| {
        let cache = tmp.path().join(format!("cache-{name}"));
        run_cli(&pkg, &cache, args, stage2.as_deref())
    };
    let routes: [(&str, &[&str]); 3] = [
        ("default", &["test", "--format=json"]),
        ("stage0", &["test", "--frontend", "stage0", "--format=json"]),
        ("file", &["test", "tests/example.shiki", "--format=json"]),
    ];
    for (i, row) in [
        "struct Row { id: Int }",
        "pub struct Row { id: Int }",
        "struct Row { pub id: Int }",
    ]
    .into_iter()
    .enumerate()
    {
        write(
            "tests/example.shiki",
            &format!(
                r#"import demo
import demo.hop
{row}
@test fn decode_row() {{
  let row = demo.parse[Row]("{{\"id\":1}}").unwrap()
  assert row.id == 1
}}
@test fn round_trips() {{
  assert demo.encode(Row {{ id: 2 }}) == Ok("{{\"id\":2}}")
  assert demo.toml(Row {{ id: 3 }}).unwrap().id == 3
  assert demo.yaml(Row {{ id: 3 }}).unwrap().id == 3
}}
@test fn forwards_through_modules() {{
  let page = hop.page[Row]("{{\"items\":[{{\"id\":5}}],\"total\":1}}").unwrap()
  assert demo.first(page).unwrap().id == 5
}}
"#
            ),
        );
        for (route, args) in routes {
            let out = run(&format!("{route}-{i}"), args);
            assert!(out.status.success(), "{route} {row}: {out:?}");
            // One file of `tests/` leaves out the test in `src/hop.shiki`.
            let passed = if route == "file" { 3 } else { 4 };
            assert_eq!(json_summary(&out)["passed"], passed, "{route} {row}");
        }
    }

    // `tests/` is outside the package for `pub(pkg)`.
    for (i, (call, code, field)) in [
        (
            "demo.parse[other.Hidden](\"{}\").is_ok()",
            "SHK-T007",
            "secret",
        ),
        ("demo.encode(other.hidden()).is_ok()", "SHK-T007", "secret"),
        ("demo.encode(other.shared()).is_ok()", "SHK-T007", "id"),
        (
            "Json.decode[other.Hidden](\"{}\").is_ok()",
            "SHK-N004",
            "secret",
        ),
        ("Json.encode(other.hidden()).is_ok()", "SHK-N004", "secret"),
    ]
    .into_iter()
    .enumerate()
    {
        write(
            "tests/example.shiki",
            &format!("import demo\nimport demo.other\n@test fn f() {{ assert {call} }}\n"),
        );
        let out = run(&format!("hidden-{i}"), &["test", "--frontend", "stage0"]);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(1), "{call}: {out:?}");
        assert!(
            stderr.contains(code) && stderr.contains(&format!("field '{field}' is private")),
            "{call}: {stderr}"
        );
    }
}
