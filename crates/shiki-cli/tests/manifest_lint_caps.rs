use serde_json::Value;
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};
use tempfile::tempdir;

fn shiki(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_shiki"))
        .args(args)
        .current_dir(dir)
        .output()
        .expect("run shiki")
}

#[test]
fn unknown_sections_and_keys_emit_warnings_without_breaking_commands() {
    let dir = tempdir().unwrap();
    let app = dir.path().join("app");
    fs::create_dir_all(app.join("src")).unwrap();
    fs::write(
        app.join("shiki.toml"),
        r#"[package]
name = "app"
version = "0.1.0"
edition = "2026"
versoin = "0.2.0"

[workspace]
members = ["sub"]
bogus = 1

[dev-dependencies]
helper = "0.1"

[unknown-section]
extra = 1

[build]
debug_trace = false
debug_trce = true

[capabilities]
console = true
netwrok = ["api.example.com"]

[permissions]
extra_perm = true

[lint]
SHK-W999 = "allow"
"#,
    )
    .unwrap();
    fs::write(
        app.join("src/main.shiki"),
        "fn main() effects { Console } {\n  println(\"ok\")\n}\n",
    )
    .unwrap();

    let out = shiki(&app, &["check"]);
    assert!(
        out.status.success(),
        "unknown sections/keys should warn, not fail: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("shiki.toml"), "{stderr}");
    assert!(
        !stderr.contains("unknown section [workspace]"),
        "[workspace] is now a known section: {stderr}"
    );
    assert!(
        stderr.contains("unknown key 'bogus' in [workspace]"),
        "{stderr}"
    );
    assert!(
        stderr.contains("unknown section [dev-dependencies]"),
        "{stderr}"
    );
    assert!(
        stderr.contains("unknown section [unknown-section]"),
        "{stderr}"
    );
    assert!(
        stderr.contains("unknown key 'versoin' in [package]")
            && stderr.contains("did you mean 'version'"),
        "{stderr}"
    );
    assert!(
        stderr.contains("unknown key 'debug_trce' in [build]")
            && stderr.contains("did you mean 'debug_trace'"),
        "{stderr}"
    );
    assert!(
        stderr.contains("unknown key 'netwrok' in [capabilities]")
            && stderr.contains("did you mean 'network'"),
        "{stderr}"
    );
    assert!(
        stderr.contains("unknown key 'extra_perm' in [permissions]"),
        "{stderr}"
    );
    assert!(
        stderr.contains("unknown lint rule 'SHK-W999' in [lint]"),
        "{stderr}"
    );

    // Clean manifest emits zero warnings.
    fs::write(
        app.join("shiki.toml"),
        r#"[package]
name = "app"
version = "0.1.0"
edition = "2026"
license = "MIT"
shiki = ">=0.1"

[build]
debug_trace = false

[capabilities]
console = true
network = ["api.example.com"]

[lint]
unused_variable = "warn"
"#,
    )
    .unwrap();
    let clean = shiki(&app, &["check"]);
    assert!(clean.status.success());
    assert!(
        clean.stderr.is_empty(),
        "clean manifest produced unexpected stderr: {}",
        String::from_utf8_lossy(&clean.stderr)
    );
}

#[test]
fn package_shiki_version_requirement_satisfied_unsatisfied_and_malformed() {
    let dir = tempdir().unwrap();
    let app = dir.path().join("app");
    fs::create_dir_all(app.join("src")).unwrap();
    fs::write(app.join("src/main.shiki"), "fn main() {}\n").unwrap();

    let cli_ver = env!("CARGO_PKG_VERSION");

    // Satisfied requirements pass
    for req in [
        format!(">={cli_ver}"),
        format!("={cli_ver}"),
        ">=0.1, <99.0".to_owned(),
    ] {
        fs::write(
            app.join("shiki.toml"),
            format!(
                "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2026\"\nshiki = \"{req}\"\n"
            ),
        )
        .unwrap();
        let out = shiki(&app, &["check"]);
        assert!(
            out.status.success(),
            "req {req} should satisfy {cli_ver}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    // Unsatisfied requirements fail with package name, declared requirement, and CLI version
    for req in [">=99.0", ">99.0.0", "<0.1.0", ">=0.1, <0.2"] {
        fs::write(
            app.join("shiki.toml"),
            format!(
                "[package]\nname = \"my_tool\"\nversion = \"0.1.0\"\nedition = \"2026\"\nshiki = \"{req}\"\n"
            ),
        )
        .unwrap();
        let out = shiki(&app, &["check"]);
        assert!(!out.status.success(), "req {req} must fail for {cli_ver}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains("SHK-I004"), "{stderr}");
        assert!(stderr.contains("my_tool"), "{stderr}");
        assert!(stderr.contains(req), "{stderr}");
        assert!(stderr.contains(cli_ver), "{stderr}");
    }

    // Dependency with unsatisfied `package.shiki` also fails cleanly
    let dep = dir.path().join("future_dep");
    fs::create_dir_all(dep.join("src")).unwrap();
    fs::write(
        dep.join("shiki.toml"),
        "[package]\nname = \"future_dep\"\nversion = \"0.1.0\"\nedition = \"2026\"\nshiki = \">=99.0\"\n",
    )
    .unwrap();
    fs::write(dep.join("src/lib.shiki"), "pub fn v() -> Int { 1 }\n").unwrap();
    fs::write(
        app.join("shiki.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2026\"\n\n[dependencies]\nfuture_dep = { path = \"../future_dep\" }\n",
    )
    .unwrap();
    let dep_out = shiki(&app, &["check"]);
    assert!(!dep_out.status.success());
    let dep_err = String::from_utf8_lossy(&dep_out.stderr);
    assert!(dep_err.contains("future_dep"), "{dep_err}");
    assert!(dep_err.contains(">=99.0"), "{dep_err}");
    assert!(dep_err.contains(cli_ver), "{dep_err}");

    // Malformed `package.shiki` strings and non-strings fail cleanly
    for bad_line in [
        "shiki = \"not-a-version\"",
        "shiki = \"\"",
        "shiki = \">>0.11\"",
        "shiki = 11",
    ] {
        fs::write(
            app.join("shiki.toml"),
            format!("[package]\nname = \"app\"\nversion = \"0.1.0\"\n{bad_line}\n"),
        )
        .unwrap();
        let out = shiki(&app, &["check"]);
        assert!(!out.status.success(), "expected failure for {bad_line}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains("SHK-I004"), "{stderr}");
        assert!(stderr.contains("invalid package.shiki"), "{stderr}");
    }
}

#[test]
fn lint_section_per_rule_allow_warn_deny_and_validation() {
    let dir = tempdir().unwrap();
    let app = dir.path().join("app");
    fs::create_dir_all(app.join("src")).unwrap();
    // Triggers SHK-W003 (unused variable), SHK-W004 (unused mut), SHK-W002 (unformatted)
    let src = "fn main() {\n  let unused=1\n  let mut never=2\n  let _=never\n}\n";
    fs::write(app.join("src/main.shiki"), src).unwrap();

    // 1. Default (no [lint]): fails with exit code 1
    fs::write(
        app.join("shiki.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2026\"\n",
    )
    .unwrap();
    let def = shiki(&app, &["lint"]);
    assert_eq!(def.status.code(), Some(1));
    let def_err = String::from_utf8_lossy(&def.stderr);
    assert!(def_err.contains("warning[SHK-W003]"), "{def_err}");
    assert!(def_err.contains("warning[SHK-W004]"), "{def_err}");
    assert!(def_err.contains("warning[SHK-W002]"), "{def_err}");

    // 2. allow + warn: suppressed rules omitted, warned rules printed, exit code 0!
    fs::write(
        app.join("shiki.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2026\"\n\n[lint]\nunused_variable = \"allow\"\nSHK-W004 = \"warn\"\nformatting = \"allow\"\n",
    )
    .unwrap();
    let warn_only = shiki(&app, &["lint"]);
    assert_eq!(
        warn_only.status.code(),
        Some(0),
        "warn-only lint must exit 0: {}",
        String::from_utf8_lossy(&warn_only.stderr)
    );
    let warn_err = String::from_utf8_lossy(&warn_only.stderr);
    assert!(warn_err.contains("warning[SHK-W004]"), "{warn_err}");
    assert!(!warn_err.contains("SHK-W003"), "{warn_err}");
    assert!(!warn_err.contains("SHK-W002"), "{warn_err}");

    // JSON output matches
    let warn_json_out = shiki(&app, &["lint", "--format", "json"]);
    assert_eq!(warn_json_out.status.code(), Some(0));
    let report: Value = serde_json::from_slice(&warn_json_out.stdout).unwrap();
    let diags = report["files"][0]["diagnostics"].as_array().unwrap();
    assert_eq!(diags.len(), 1, "{report}");
    assert_eq!(diags[0]["code"], "SHK-W004");
    assert_eq!(diags[0]["severity"], "warning");
    let supp: Vec<&str> = report["files"][0]["suppressed"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["code"].as_str().unwrap())
        .collect();
    assert!(supp.contains(&"SHK-W003"), "{supp:?}");
    assert!(supp.contains(&"SHK-W002"), "{supp:?}");

    // Single file inside package src/ also honors [lint]
    let single_file = shiki(&app, &["lint", "src/main.shiki"]);
    assert_eq!(
        single_file.status.code(),
        Some(0),
        "single-file lint inside package should honor [lint]: {}",
        String::from_utf8_lossy(&single_file.stderr)
    );
    let single_err = String::from_utf8_lossy(&single_file.stderr);
    assert!(single_err.contains("warning[SHK-W004]"), "{single_err}");
    assert!(!single_err.contains("SHK-W003"), "{single_err}");

    // 3. warn + deny: fails with exit code 1 and emits error[...] for denied rule
    fs::write(
        app.join("shiki.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2026\"\n\n[lint]\nunused_variable = \"warn\"\nunused-mut = \"deny\"\nformatting = \"allow\"\n",
    )
    .unwrap();
    let denied = shiki(&app, &["lint"]);
    assert_eq!(denied.status.code(), Some(1));
    let denied_err = String::from_utf8_lossy(&denied.stderr);
    assert!(denied_err.contains("warning[SHK-W003]"), "{denied_err}");
    assert!(denied_err.contains("error[SHK-W004]"), "{denied_err}");
    assert!(!denied_err.contains("SHK-W002"), "{denied_err}");

    let denied_json_out = shiki(&app, &["lint", "--format", "json"]);
    assert_eq!(denied_json_out.status.code(), Some(1));
    let denied_report: Value = serde_json::from_slice(&denied_json_out.stdout).unwrap();
    let diags = denied_report["files"][0]["diagnostics"].as_array().unwrap();
    assert!(
        diags
            .iter()
            .any(|d| d["code"] == "SHK-W003" && d["severity"] == "warning"),
        "{diags:?}"
    );
    assert!(
        diags
            .iter()
            .any(|d| d["code"] == "SHK-W004" && d["severity"] == "error"),
        "{diags:?}"
    );

    // 4. Invalid severity values are rejected cleanly with SHK-I004
    for bad in [
        "[lint]\nSHK-W003 = \"error\"\n",
        "[lint]\nunused_mut = \"off\"\n",
        "[lint]\nSHK-W001 = true\n",
        "[lint]\nSHK-W003 = \"allow\"\nunused_variable = \"deny\"\n",
    ] {
        fs::write(
            app.join("shiki.toml"),
            format!("[package]\nname = \"app\"\nversion = \"0.1.0\"\n{bad}"),
        )
        .unwrap();
        let out = shiki(&app, &["lint"]);
        assert_eq!(out.status.code(), Some(1), "expected failure for {bad}");
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(err.contains("SHK-I004"), "{err}");
    }
}

#[test]
fn add_clarifies_capabilities_and_permissions_are_metadata_only() {
    let dir = tempdir().unwrap();
    let root = dir.path();

    let lib = root.join("netlib");
    fs::create_dir_all(lib.join("src")).unwrap();
    fs::write(
        lib.join("shiki.toml"),
        "[package]\nname = \"netlib\"\nversion = \"0.2.0\"\nedition = \"2026\"\n\n[capabilities]\nnetwork = [\"api.example.com\"]\n\n[permissions]\nrandom = true\n",
    )
    .unwrap();
    fs::write(
        lib.join("src/lib.shiki"),
        "pub async fn id() -> Result[String, String] effects { Async, Random } {\n  await Uuid.v4()\n}\n",
    )
    .unwrap();

    let pure = root.join("purelib");
    fs::create_dir_all(pure.join("src")).unwrap();
    fs::write(
        pure.join("shiki.toml"),
        "[package]\nname = \"purelib\"\nversion = \"0.1.0\"\nedition = \"2026\"\n",
    )
    .unwrap();
    fs::write(
        pure.join("src/lib.shiki"),
        "pub fn double(n: Int) -> Int { n * 2 }\n",
    )
    .unwrap();

    let app = root.join("app");
    assert!(shiki(root, &["new", "app"]).status.success());

    let add_net = shiki(&app, &["add", "netlib", "--path", "../netlib"]);
    assert!(
        add_net.status.success(),
        "{}",
        String::from_utf8_lossy(&add_net.stderr)
    );
    let net_stdout = String::from_utf8_lossy(&add_net.stdout);
    assert!(
        net_stdout.contains("network=[\"api.example.com\"]"),
        "{net_stdout}"
    );
    assert!(net_stdout.contains("random=true"), "{net_stdout}");
    assert!(
        net_stdout.contains("self-declared metadata only")
            && net_stdout.contains("grants no runtime permissions")
            && net_stdout.contains("--policy"),
        "{net_stdout}"
    );

    let add_pure = shiki(&app, &["add", "purelib", "--path", "../purelib"]);
    assert!(
        add_pure.status.success(),
        "{}",
        String::from_utf8_lossy(&add_pure.stderr)
    );
    let pure_stdout = String::from_utf8_lossy(&add_pure.stdout);
    assert!(pure_stdout.contains("permissions: none"), "{pure_stdout}");
    assert!(
        pure_stdout.contains("self-declared metadata only") && pure_stdout.contains("--policy"),
        "{pure_stdout}"
    );

    // Runtime check: declaring [capabilities] random = true grants ZERO runtime permission without --policy.
    fs::write(
        app.join("shiki.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2026\"\n\n[dependencies]\nnetlib = { path = \"../netlib\" }\n\n[capabilities]\nrandom = true\n",
    )
    .unwrap();
    fs::write(
        app.join("src/main.shiki"),
        "import netlib\n\nasync fn main() effects { Async, Console, Random } {\n  println(await netlib.id())\n}\n",
    )
    .unwrap();
    let run_out = shiki(&app, &["run"]);
    assert!(
        run_out.status.success(),
        "{}",
        String::from_utf8_lossy(&run_out.stderr)
    );
    let run_stdout = String::from_utf8_lossy(&run_out.stdout);
    assert!(
        run_stdout.contains("permission denied"),
        "[capabilities] must not grant runtime permissions: {run_stdout}"
    );
}

#[test]
fn json_format_stderr_is_not_corrupted_by_manifest_warnings() {
    let dir = tempdir().unwrap();
    let app = dir.path().join("app");
    fs::create_dir_all(app.join("src")).unwrap();
    fs::write(
        app.join("shiki.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2026\"\n\n[dev-dependencies]\nhelper = \"0.1\"\n",
    )
    .unwrap();
    fs::write(
        app.join("src/main.shiki"),
        "@test fn ok() {\n  assert 1 + 1 == 2\n}\n\nfn main() {}\n",
    )
    .unwrap();

    // Passing `shiki check --format json` must not emit plain-text warnings to stderr.
    let ok_check = shiki(&app, &["check", "--format", "json"]);
    assert!(
        ok_check.status.success(),
        "{}",
        String::from_utf8_lossy(&ok_check.stderr)
    );
    assert!(
        ok_check.stderr.is_empty(),
        "JSON check stderr must not contain plain-text warnings: {}",
        String::from_utf8_lossy(&ok_check.stderr)
    );

    // `shiki test --format json` stderr must be a single valid JSON object.
    let test_json = shiki(&app, &["test", "--format", "json"]);
    assert!(test_json.status.success());
    let summary: Value = serde_json::from_slice(&test_json.stderr).unwrap_or_else(|e| {
        panic!(
            "test --format json stderr corrupted: {e}\n{}",
            String::from_utf8_lossy(&test_json.stderr)
        )
    });
    assert_eq!(summary["passed"], 1);

    // Failing `shiki check --format json` stderr must remain a single valid JSON diagnostic.
    fs::write(
        app.join("src/main.shiki"),
        "fn bad() -> Int { true }\nfn main() {}\n",
    )
    .unwrap();
    let bad_check = shiki(&app, &["check", "--format", "json"]);
    assert!(!bad_check.status.success());
    let diag: Value = serde_json::from_slice(&bad_check.stderr).unwrap_or_else(|e| {
        panic!(
            "check --format json stderr corrupted: {e}\n{}",
            String::from_utf8_lossy(&bad_check.stderr)
        )
    });
    assert_eq!(diag["code"], "SHK-T001");
}

#[test]
fn single_file_run_and_check_enforce_mandatory_manifest_validation() {
    let dir = tempdir().unwrap();
    let app = dir.path().join("app");
    fs::create_dir_all(app.join("src")).unwrap();
    // Zero imports in src/main.shiki — mandatory manifest errors must still fail!
    fs::write(
        app.join("src/main.shiki"),
        "fn main() effects { Console } { println(\"hi\") }\n",
    )
    .unwrap();

    let cli_ver = env!("CARGO_PKG_VERSION");
    for (manifest, expected) in [
        (
            "[package]\nname = \"solo_app\"\nversion = \"0.1.0\"\nedition = \"2026\"\nshiki = \">=99.0\"\n",
            ">=99.0",
        ),
        (
            "[package]\nname = \"solo_app\"\nversion = \"0.1.0\"\nedition = \"2026\"\nshiki = \"bad-req\"\n",
            "invalid package.shiki",
        ),
        (
            "[package]\nname = \"solo_app\"\nversion = \"0.1.0\"\nedition = \"2026\"\n\n[lint]\nSHK-W003 = \"error\"\n",
            "invalid [lint] severity",
        ),
    ] {
        fs::write(app.join("shiki.toml"), manifest).unwrap();
        for args in [
            &["run", "src/main.shiki"][..],
            &["check", "src/main.shiki"][..],
        ] {
            let out = shiki(&app, args);
            assert!(
                !out.status.success(),
                "{args:?} must enforce mandatory manifest error for:\n{manifest}"
            );
            let err = String::from_utf8_lossy(&out.stderr);
            assert!(err.contains("SHK-I004"), "{args:?}: {err}");
            assert!(err.contains(expected), "{args:?}: {err}");
        }
    }

    // JSON diagnostics also carry SHK-I004 for both root and dependency package.shiki.
    fs::write(
        app.join("shiki.toml"),
        "[package]\nname = \"solo_app\"\nversion = \"0.1.0\"\nedition = \"2026\"\nshiki = \">=99.0\"\n",
    )
    .unwrap();
    let root_json = shiki(&app, &["check", "--format", "json"]);
    assert!(!root_json.status.success());
    let diag: Value = serde_json::from_slice(&root_json.stderr).unwrap();
    assert_eq!(diag["code"], "SHK-I004");
    assert!(diag["message"].as_str().unwrap().contains("solo_app"));
    assert!(diag["message"].as_str().unwrap().contains(cli_ver));

    let dep = dir.path().join("dep_req");
    fs::create_dir_all(dep.join("src")).unwrap();
    fs::write(dep.join("src/lib.shiki"), "pub fn k() -> Int { 1 }\n").unwrap();
    fs::write(
        dep.join("shiki.toml"),
        "[package]\nname = \"dep_req\"\nversion = \"0.1.0\"\nedition = \"2026\"\nshiki = \">=99.0\"\n",
    )
    .unwrap();
    fs::write(
        app.join("shiki.toml"),
        "[package]\nname = \"solo_app\"\nversion = \"0.1.0\"\nedition = \"2026\"\n\n[dependencies]\ndep_req = { path = \"../dep_req\" }\n",
    )
    .unwrap();
    let dep_json = shiki(&app, &["check", "--format", "json"]);
    assert!(!dep_json.status.success());
    let dep_diag: Value = serde_json::from_slice(&dep_json.stderr).unwrap();
    assert_eq!(dep_diag["code"], "SHK-I004");
    assert!(dep_diag["message"].as_str().unwrap().contains("dep_req"));
    assert!(dep_diag["message"].as_str().unwrap().contains(cli_ver));
}

#[test]
fn lint_subdir_resolves_owning_package_and_fix_respects_allow() {
    let dir = tempdir().unwrap();
    let app = dir.path().join("app");
    fs::create_dir_all(app.join("src/sub")).unwrap();
    fs::write(
        app.join("shiki.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2026\"\n\n[lint]\nunused_variable = \"allow\"\nSHK-W004 = \"warn\"\nformatting = \"allow\"\n",
    )
    .unwrap();
    let src = "fn main() {\n  let unused = 1\n  let mut never = 2\n  let _ = never\n}\n";
    fs::write(app.join("src/main.shiki"), src).unwrap();
    fs::write(
        app.join("src/sub/helper.shiki"),
        "pub fn f() -> Int {\n  let unused_sub = 9\n  let mut kept = 3\n  kept\n}\n",
    )
    .unwrap();

    // `shiki lint`, `shiki lint src`, and `shiki lint src/main.shiki` all honor [lint] identically.
    for args in [
        &["lint"][..],
        &["lint", "src"][..],
        &["lint", "src/sub"][..],
        &["lint", "src/main.shiki"][..],
    ] {
        let out = shiki(&app, args);
        assert_eq!(
            out.status.code(),
            Some(0),
            "{args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(err.contains("warning[SHK-W004]"), "{args:?}: {err}");
        assert!(!err.contains("SHK-W003"), "{args:?}: {err}");
    }

    // `shiki lint src --fix` fixes SHK-W004 while skipping `"allow"`-ed SHK-W003.
    let fix_out = shiki(&app, &["lint", "src", "--fix"]);
    assert_eq!(
        fix_out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&fix_out.stderr)
    );
    let fixed_main = fs::read_to_string(app.join("src/main.shiki")).unwrap();
    assert!(
        fixed_main.contains("let unused = 1"),
        "allowed SHK-W003 must not be rewritten:\n{fixed_main}"
    );
    assert!(
        !fixed_main.contains("let mut never"),
        "SHK-W004 should be fixed:\n{fixed_main}"
    );
    let fixed_sub = fs::read_to_string(app.join("src/sub/helper.shiki")).unwrap();
    assert!(
        fixed_sub.contains("let unused_sub = 9"),
        "allowed SHK-W003 in subdir must not be rewritten:\n{fixed_sub}"
    );
    assert!(
        !fixed_sub.contains("let mut kept"),
        "SHK-W004 in subdir should be fixed:\n{fixed_sub}"
    );
}

#[test]
fn dependency_table_reports_exact_unknown_and_conflicting_fields() {
    let dir = tempdir().unwrap();
    let app = dir.path().join("app");
    fs::create_dir_all(app.join("src")).unwrap();
    fs::write(app.join("src/main.shiki"), "fn main() {}\n").unwrap();

    for (dep_line, expected_substr) in [
        (
            "foo = { path = \"../foo\", branch = \"main\" }",
            "cannot combine 'path' with 'branch'",
        ),
        (
            "foo = { path = \"../foo\", bogus = \"1\" }",
            "unknown field 'bogus' in path dependency",
        ),
        (
            "foo = { git = \"github.com/owner/repo\", bogus = \"1\" }",
            "unknown field 'bogus' in git dependency",
        ),
        (
            "foo = { git = \"github.com/owner/repo\", path = \"../foo\" }",
            "cannot combine 'git' with 'path'",
        ),
        (
            "foo = { version = \"^0.1\", bogus = \"1\" }",
            "unknown field 'bogus' in version dependency",
        ),
    ] {
        fs::write(
            app.join("shiki.toml"),
            format!(
                "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[dependencies]\n{dep_line}\n"
            ),
        )
        .unwrap();
        let out = shiki(&app, &["check"]);
        assert!(!out.status.success(), "expected error for {dep_line}");
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(err.contains("SHK-I004"), "{dep_line}: {err}");
        assert!(err.contains(expected_substr), "{dep_line}: {err}");
    }
}

#[test]
fn registry_add_displays_declared_permissions_metadata_only_disclaimer() {
    let dir = tempdir().unwrap();
    let root = dir.path();

    let lib = root.join("caplib");
    fs::create_dir_all(lib.join("src")).unwrap();
    fs::write(
        lib.join("shiki.toml"),
        "[package]\nname = \"caplib\"\nversion = \"0.1.0\"\nedition = \"2026\"\n\n[capabilities]\nnetwork = [\"api.example.com\"]\nmax_retries = 3\n",
    )
    .unwrap();
    fs::write(lib.join("src/lib.shiki"), "pub fn ping() -> Int { 1 }\n").unwrap();

    let pub_out = shiki(root, &["publish", "caplib", "--registry", "store"]);
    assert!(
        pub_out.status.success(),
        "{}",
        String::from_utf8_lossy(&pub_out.stderr)
    );
    assert!(
        pub_out.stderr.is_empty(),
        "max_retries should be accepted without warning: {}",
        String::from_utf8_lossy(&pub_out.stderr)
    );

    assert!(shiki(root, &["new", "app"]).status.success());
    let app = root.join("app");
    let add_out = shiki(
        &app,
        &[
            "add",
            "caplib",
            "--version",
            "^0.1",
            "--registry",
            "../store",
        ],
    );
    assert!(
        add_out.status.success(),
        "{}",
        String::from_utf8_lossy(&add_out.stderr)
    );
    let stdout = String::from_utf8_lossy(&add_out.stdout);
    assert!(
        stdout.contains("Added caplib (registry, version ^0.1)"),
        "{stdout}"
    );
    assert!(stdout.contains("network=[\"api.example.com\"]"), "{stdout}");
    assert!(stdout.contains("max_retries=3"), "{stdout}");
    assert!(
        stdout.contains("self-declared metadata only")
            && stdout.contains("grants no runtime permissions")
            && stdout.contains("--policy"),
        "{stdout}"
    );
}

#[test]
fn stale_lock_still_enforces_mandatory_manifest_validation_on_single_file_run() {
    let dir = tempdir().unwrap();
    let app = dir.path().join("app");
    fs::create_dir_all(app.join("src")).unwrap();
    fs::write(
        app.join("shiki.toml"),
        "[package]\nname = \"locked_app\"\nversion = \"0.1.0\"\nedition = \"2026\"\n",
    )
    .unwrap();
    // Import-free entry file so standalone fallback would trigger if mandatory flag were lost.
    fs::write(
        app.join("src/main.shiki"),
        "fn main() effects { Console } { println(\"ok\") }\n",
    )
    .unwrap();

    // Create a valid shiki.lock first.
    let lock_out = shiki(&app, &["lock"]);
    assert!(
        lock_out.status.success(),
        "{}",
        String::from_utf8_lossy(&lock_out.stderr)
    );
    assert!(app.join("shiki.lock").is_file());

    // Edit shiki.toml to require an unsatisfied Shiki version (making shiki.lock stale).
    fs::write(
        app.join("shiki.toml"),
        "[package]\nname = \"locked_app\"\nversion = \"0.1.0\"\nedition = \"2026\"\nshiki = \">=99.0\"\n",
    )
    .unwrap();

    let cli_ver = env!("CARGO_PKG_VERSION");
    for args in [
        &["run", "src/main.shiki"][..],
        &["check", "src/main.shiki"][..],
        &["run", "--locked"][..],
        &["run", "--offline"][..],
    ] {
        let out = shiki(&app, args);
        assert!(
            !out.status.success(),
            "{args:?} must fail with SHK-I004 even with stale shiki.lock"
        );
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(err.contains("SHK-I004"), "{args:?}: {err}");
        assert!(err.contains("locked_app"), "{args:?}: {err}");
        assert!(err.contains(">=99.0"), "{args:?}: {err}");
        assert!(err.contains(cli_ver), "{args:?}: {err}");
    }

    // Even with a corrupted shiki.lock, single-file `shiki run src/main.shiki` still enforces package.shiki.
    fs::write(app.join("shiki.lock"), "{corrupt").unwrap();
    let corrupt_out = shiki(&app, &["run", "src/main.shiki"]);
    assert!(!corrupt_out.status.success());
    let corrupt_err = String::from_utf8_lossy(&corrupt_out.stderr);
    assert!(corrupt_err.contains("SHK-I004"), "{corrupt_err}");
    assert!(corrupt_err.contains(">=99.0"), "{corrupt_err}");
    assert!(corrupt_err.contains(cli_ver), "{corrupt_err}");
}
