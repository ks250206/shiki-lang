#![cfg(not(target_family = "wasm"))]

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

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_AUTHOR_NAME", "Shiki Test")
        .env("GIT_AUTHOR_EMAIL", "test@shiki.invalid")
        .env("GIT_COMMITTER_NAME", "Shiki Test")
        .env("GIT_COMMITTER_EMAIL", "test@shiki.invalid")
        .output()
        .expect("run git");
    assert!(
        out.status.success(),
        "git {args:?} failed: {}",
        text(&out.stderr)
    );
    text(&out.stdout).trim().to_owned()
}

fn create_lib_member(ws: &Path, rel: &str, name: &str, deps: &str, src: &str) {
    let dir = ws.join(rel);
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::write(
        dir.join("shiki.toml"),
        format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2026\"\n{deps}"),
    )
    .unwrap();
    fs::write(dir.join("src/lib.shiki"), src).unwrap();
}

fn create_app_member(ws: &Path, rel: &str, name: &str, deps: &str, src: &str) {
    let dir = ws.join(rel);
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::write(
        dir.join("shiki.toml"),
        format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2026\"\n{deps}"),
    )
    .unwrap();
    fs::write(dir.join("src/main.shiki"), src).unwrap();
}

#[test]
fn workspace_all_six_commands_and_package_filtering() {
    let dir = tempdir().unwrap();
    let ws = dir.path().join("ws");
    fs::create_dir_all(&ws).unwrap();

    // List dependent before dependency to verify topological ordering.
    fs::write(
        ws.join("shiki.toml"),
        "[workspace]\nmembers = [\"apps/cli-app\", \"libs/core-lib\"]\n",
    )
    .unwrap();

    create_lib_member(
        &ws,
        "libs/core-lib",
        "core-lib",
        "",
        "/// Double an integer.\npub fn double(n: Int) -> Int {\n  n * 2\n}\n\n@test fn core_doubles() {\n  assert double(21) == 42\n}\n",
    );
    create_app_member(
        &ws,
        "apps/cli-app",
        "cli-app",
        "\n[dependencies]\ncore_lib = { path = \"../../libs/core-lib\" }\n",
        "import core_lib\n\n/// Entry point.\npub fn answer() -> Int {\n  core_lib.double(21)\n}\n\nfn main() effects { Console } {\n  println(answer())\n}\n\n@test fn app_answer() {\n  assert answer() == 42\n}\n",
    );

    // 1. fmt --check (explicit --workspace and implicit virtual root)
    let fmt_ok = shiki(&ws, &["fmt", "--workspace", "--check"]);
    assert!(fmt_ok.status.success(), "{}", text(&fmt_ok.stderr));
    let fmt_implicit = shiki(&ws, &["fmt", "--check"]);
    assert!(
        fmt_implicit.status.success(),
        "{}",
        text(&fmt_implicit.stderr)
    );

    // Unformat core-lib and verify fmt --check fails naming core-lib, then fmt fixes it.
    let lib_file = ws.join("libs/core-lib/src/lib.shiki");
    let orig_lib = fs::read_to_string(&lib_file).unwrap();
    fs::write(
        &lib_file,
        "/// Double an integer.\npub fn double(n:Int)->Int{n*2}\n\n@test fn core_doubles() { assert double(21) == 42 }\n",
    )
    .unwrap();
    let fmt_fail = shiki(&ws, &["fmt", "--workspace", "--check"]);
    assert!(!fmt_fail.status.success());
    let fmt_fail_err = text(&fmt_fail.stderr);
    assert!(fmt_fail_err.contains("core-lib"), "{fmt_fail_err}");

    let fmt_fix = shiki(&ws, &["fmt", "--workspace"]);
    assert!(fmt_fix.status.success(), "{}", text(&fmt_fix.stderr));
    assert!(
        shiki(&ws, &["fmt", "--workspace", "--check"])
            .status
            .success()
    );
    // Restore original formatting for clean doc/lint assertions.
    fs::write(&lib_file, orig_lib).unwrap();
    assert!(shiki(&ws, &["fmt", "--workspace"]).status.success());

    // 2. check (--workspace, implicit virtual root, -p, --format json)
    let chk = shiki(&ws, &["check", "--workspace"]);
    assert!(chk.status.success(), "{}", text(&chk.stderr));
    let chk_err = text(&chk.stderr);
    let pos_core = chk_err.find("core-lib").expect("core-lib in stderr");
    let pos_app = chk_err.find("cli-app").expect("cli-app in stderr");
    assert!(
        pos_core < pos_app,
        "core-lib must run before cli-app: {chk_err}"
    );

    let chk_implicit = shiki(&ws, &["check"]);
    assert!(
        chk_implicit.status.success(),
        "{}",
        text(&chk_implicit.stderr)
    );

    let chk_json = shiki(&ws, &["check", "--workspace", "--format", "json"]);
    assert!(chk_json.status.success(), "{}", text(&chk_json.stderr));
    assert!(
        chk_json.stderr.is_empty(),
        "check --format json stderr must be empty: {}",
        text(&chk_json.stderr)
    );
    let chk_val: Value = serde_json::from_slice(&chk_json.stdout).unwrap();
    assert_eq!(chk_val["workspace"], true);
    assert_eq!(chk_val["status"], "ok");
    let member_names: Vec<&str> = chk_val["members"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["name"].as_str().unwrap())
        .collect();
    assert_eq!(member_names, vec!["core-lib", "cli-app"]);

    // -p single selection and running --workspace from inside a member directory
    let chk_p = shiki(&ws, &["check", "-p", "core-lib", "--format=json"]);
    assert!(chk_p.status.success(), "{}", text(&chk_p.stderr));
    let chk_p_val: Value = serde_json::from_slice(&chk_p.stdout).unwrap();
    assert_eq!(chk_p_val["members"].as_array().unwrap().len(), 1);
    assert_eq!(chk_p_val["members"][0]["name"], "core-lib");

    let chk_from_member = shiki(
        &ws.join("libs/core-lib"),
        &["check", "-p", "cli-app", "--format", "json"],
    );
    assert!(
        chk_from_member.status.success(),
        "{}",
        text(&chk_from_member.stderr)
    );
    let from_val: Value = serde_json::from_slice(&chk_from_member.stdout).unwrap();
    assert_eq!(from_val["members"][0]["name"], "cli-app");

    // Normal single-package check inside a member is unchanged (no workspace header).
    let single = shiki(&ws.join("libs/core-lib"), &["check"]);
    assert!(single.status.success(), "{}", text(&single.stderr));
    assert!(single.stderr.is_empty(), "{}", text(&single.stderr));

    // 3. lint (--workspace, --format json, --fix)
    let lint_ok = shiki(&ws, &["lint", "--workspace", "--format", "json"]);
    assert!(lint_ok.status.success(), "{}", text(&lint_ok.stderr));
    assert!(lint_ok.stderr.is_empty(), "{}", text(&lint_ok.stderr));
    let lint_val: Value = serde_json::from_slice(&lint_ok.stdout).unwrap();
    assert_eq!(lint_val["workspace"], true);
    assert_eq!(lint_val["status"], "ok");
    assert_eq!(lint_val["members"].as_array().unwrap().len(), 2);

    // Introduce an unused mut in cli-app and fix via `shiki lint --workspace --fix`.
    let app_file = ws.join("apps/cli-app/src/main.shiki");
    let orig_app = fs::read_to_string(&app_file).unwrap();
    fs::write(
        &app_file,
        "import core_lib\n\npub fn answer() -> Int {\n  let mut v = core_lib.double(21)\n  v\n}\n\nfn main() effects { Console } {\n  println(answer())\n}\n\n@test fn app_answer() {\n  assert answer() == 42\n}\n",
    )
    .unwrap();
    let lint_fail = shiki(&ws, &["lint", "--workspace"]);
    assert!(!lint_fail.status.success());
    let lint_fail_err = text(&lint_fail.stderr);
    assert!(lint_fail_err.contains("cli-app"), "{lint_fail_err}");
    assert!(lint_fail_err.contains("SHK-W004"), "{lint_fail_err}");

    let lint_fix = shiki(&ws, &["lint", "--workspace", "--fix"]);
    assert!(lint_fix.status.success(), "{}", text(&lint_fix.stderr));
    assert!(!fs::read_to_string(&app_file).unwrap().contains("let mut v"));
    fs::write(&app_file, orig_app).unwrap();

    // 4. test (--workspace, -p, --format json)
    let test_ok = shiki(&ws, &["test", "--workspace"]);
    assert!(test_ok.status.success(), "{}", text(&test_ok.stderr));
    let test_err = text(&test_ok.stderr);
    assert!(
        test_err.contains("core-lib") && test_err.contains("cli-app"),
        "{test_err}"
    );

    let test_json = shiki(&ws, &["test", "--workspace", "--format=json"]);
    assert!(test_json.status.success(), "{}", text(&test_json.stderr));
    assert!(
        test_json.stderr.is_empty(),
        "test --workspace --format json stderr must be empty: {}",
        text(&test_json.stderr)
    );
    let test_stdout: Value = serde_json::from_slice(&test_json.stdout).unwrap();
    assert_eq!(test_stdout["command"], "test");
    assert_eq!(test_stdout["workspace"], true);
    assert_eq!(test_stdout["status"], "ok");
    assert_eq!(test_stdout["members"][0]["tests"]["passed"], 1);
    // The member runs its own test, not again the one of core-lib (#1134).
    assert_eq!(test_stdout["members"][1]["tests"]["passed"], 1);

    // fmt --workspace --check --format json produces a single valid JSON document on stdout with empty stderr.
    let fmt_json = shiki(&ws, &["fmt", "--workspace", "--check", "--format", "json"]);
    assert!(fmt_json.status.success(), "{}", text(&fmt_json.stderr));
    assert!(fmt_json.stderr.is_empty(), "{}", text(&fmt_json.stderr));
    let fmt_val: Value = serde_json::from_slice(&fmt_json.stdout).unwrap();
    assert_eq!(fmt_val["command"], "fmt");
    assert_eq!(fmt_val["workspace"], true);
    assert_eq!(fmt_val["status"], "ok");

    // 5. doc (--workspace, --format json, -p)
    let doc_ok = shiki(&ws, &["doc", "--workspace"]);
    assert!(doc_ok.status.success(), "{}", text(&doc_ok.stderr));
    let doc_out = text(&doc_ok.stdout);
    assert!(
        doc_out.contains("double") && doc_out.contains("answer"),
        "{doc_out}"
    );

    let doc_json = shiki(&ws, &["doc", "--workspace", "--format", "json"]);
    assert!(doc_json.status.success(), "{}", text(&doc_json.stderr));
    assert!(doc_json.stderr.is_empty(), "{}", text(&doc_json.stderr));
    let doc_val: Value = serde_json::from_slice(&doc_json.stdout).unwrap();
    assert_eq!(doc_val["workspace"], true);
    assert_eq!(doc_val["members"].as_array().unwrap().len(), 2);
    let fn_names: Vec<&str> = doc_val["functions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["name"].as_str().unwrap())
        .collect();
    assert!(
        fn_names.contains(&"double") && fn_names.contains(&"answer"),
        "{fn_names:?}"
    );

    // 6. build (--workspace --target js, --format json, -p with -o, multi-member -o rejected)
    let build_ok = shiki(&ws, &["build", "--workspace", "--target", "js"]);
    assert!(build_ok.status.success(), "{}", text(&build_ok.stderr));
    assert!(ws.join("libs/core-lib/target/lib.js").is_file());
    assert!(ws.join("apps/cli-app/target/main.js").is_file());

    let build_json = shiki(
        &ws,
        &["build", "--workspace", "--target", "js", "--format", "json"],
    );
    assert!(build_json.status.success(), "{}", text(&build_json.stderr));
    assert!(
        build_json.stderr.is_empty(),
        "build --workspace --format json stderr must be empty: {}",
        text(&build_json.stderr)
    );
    let build_val: Value = serde_json::from_slice(&build_json.stdout).unwrap_or_else(|e| {
        panic!(
            "build --workspace --format json must be a single valid JSON doc: {e}\n{}",
            text(&build_json.stdout)
        )
    });
    assert_eq!(build_val["command"], "build");
    assert_eq!(build_val["workspace"], true);
    assert_eq!(build_val["status"], "ok");
    assert_eq!(build_val["members"].as_array().unwrap().len(), 2);
    assert_eq!(build_val["members"][0]["artifacts"][0]["backend"], "js");
    assert_eq!(build_val["members"][1]["artifacts"][0]["backend"], "js");

    // Multi-member -o is rejected with exit 2; single-member -p with -o succeeds.
    let bad_out = shiki(
        &ws,
        &["build", "--workspace", "--target", "js", "-o", "out.js"],
    );
    assert_eq!(bad_out.status.code(), Some(2));
    let single_out = shiki(
        &ws,
        &[
            "build",
            "-p",
            "core-lib",
            "--target",
            "js",
            "-o",
            "custom.js",
        ],
    );
    assert!(single_out.status.success(), "{}", text(&single_out.stderr));
    assert!(ws.join("custom.js").is_file());

    // Failure in one member produces non-zero exit code, names the failed member,
    // and keeps `--format json` as ONE single valid JSON document on stdout with empty stderr.
    fs::write(&app_file, "fn main() {\n  let x: Int = \"oops\"\n}\n").unwrap();
    let fail_chk = shiki(&ws, &["check", "--workspace"]);
    assert_eq!(fail_chk.status.code(), Some(1));
    let fail_err = text(&fail_chk.stderr);
    assert!(
        fail_err.contains("workspace check failed for member(s): cli-app"),
        "{fail_err}"
    );
    let fail_json = shiki(&ws, &["check", "--workspace", "--format", "json"]);
    assert_eq!(fail_json.status.code(), Some(1));
    assert!(
        fail_json.stderr.is_empty(),
        "workspace JSON failure stderr must be empty: {}",
        text(&fail_json.stderr)
    );
    let fail_stdout: Value = serde_json::from_slice(&fail_json.stdout).unwrap();
    assert_eq!(fail_stdout["status"], "failed");
    assert_eq!(fail_stdout["members"][0]["status"], "ok");
    assert_eq!(fail_stdout["members"][1]["status"], "failed");
    assert_eq!(
        fail_stdout["members"][1]["diagnostics"][0]["code"],
        "SHK-T001"
    );
}

#[test]
fn workspace_hybrid_root_and_deterministic_topological_order() {
    let dir = tempdir().unwrap();
    let ws = dir.path().join("hybrid");
    fs::create_dir_all(ws.join("src")).unwrap();

    // Hybrid root package that depends on b-mid, which depends on a-base; z-leaf is independent.
    // Listed in reverse order in [workspace].members.
    fs::write(
        ws.join("shiki.toml"),
        "[package]\nname = \"root-app\"\nversion = \"0.1.0\"\nedition = \"2026\"\n\n[dependencies]\nb_mid = { path = \"b-mid\" }\n\n[workspace]\nmembers = [\"z-leaf\", \"b-mid\", \"a-base\"]\n",
    )
    .unwrap();
    fs::write(
        ws.join("src/main.shiki"),
        "import b_mid\n\nfn main() effects { Console } {\n  println(b_mid.val())\n}\n",
    )
    .unwrap();
    create_lib_member(&ws, "a-base", "a-base", "", "pub fn base() -> Int { 10 }\n");
    create_lib_member(
        &ws,
        "b-mid",
        "b-mid",
        "\n[dependencies]\na_base = { path = \"../a-base\" }\n",
        "import a_base\n\npub fn val() -> Int { a_base.base() + 1 }\n",
    );
    create_lib_member(&ws, "z-leaf", "z-leaf", "", "pub fn leaf() -> Int { 99 }\n");

    // Plain `shiki check` in hybrid root checks only the root package (no workspace JSON).
    let plain = shiki(&ws, &["check"]);
    assert!(plain.status.success(), "{}", text(&plain.stderr));
    assert!(plain.stderr.is_empty(), "{}", text(&plain.stderr));

    // `--workspace` runs all 4 members in exact deterministic topological order:
    // a-base -> b-mid -> root-app -> z-leaf.
    let ws_json = shiki(&ws, &["check", "--workspace", "--format", "json"]);
    assert!(ws_json.status.success(), "{}", text(&ws_json.stderr));
    let val: Value = serde_json::from_slice(&ws_json.stdout).unwrap();
    let names: Vec<&str> = val["members"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, vec!["a-base", "b-mid", "root-app", "z-leaf"]);

    // Comma-separated / repeated -p preserves topological order and deduplicates.
    let sub = shiki(
        &ws,
        &[
            "check",
            "-p",
            "root-app,a-base",
            "--package",
            "a-base",
            "--format=json",
        ],
    );
    assert!(sub.status.success(), "{}", text(&sub.stderr));
    let sub_val: Value = serde_json::from_slice(&sub.stdout).unwrap();
    let sub_names: Vec<&str> = sub_val["members"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["name"].as_str().unwrap())
        .collect();
    assert_eq!(sub_names, vec!["a-base", "root-app"]);
}

#[test]
fn workspace_rejects_invalid_structures_unknown_member_and_outside_workspace() {
    // 1. Outside a workspace: --workspace and -p fail with exit code 2.
    let solo = tempdir().unwrap();
    create_app_member(solo.path(), "app", "app", "", "fn main() {}\n");
    for args in [
        &["check", "--workspace"][..],
        &["check", "-p", "app"][..],
        &["fmt", "--workspace"][..],
        &["lint", "--workspace"][..],
        &["doc", "--workspace"][..],
        &["test", "--workspace"][..],
        &["build", "--workspace"][..],
        &["run", "--workspace"][..],
        &["lock", "--workspace"][..],
        &["cache", "--workspace"][..],
        &["cache", "info", "--workspace"][..],
        &["cache", "clean", "-p", "foo"][..],
    ] {
        let out = shiki(&solo.path().join("app"), args);
        assert_eq!(
            out.status.code(),
            Some(2),
            "{args:?} outside workspace must exit 2: {}",
            text(&out.stderr)
        );
    }

    // 2. Unknown -p member fails with exit code 2 and lists known workspace members.
    let dir = tempdir().unwrap();
    let ws = dir.path().join("ws");
    fs::create_dir_all(&ws).unwrap();
    fs::write(
        ws.join("shiki.toml"),
        "[workspace]\nmembers = [\"alpha\", \"beta\"]\n",
    )
    .unwrap();
    create_lib_member(&ws, "alpha", "alpha", "", "pub fn a() -> Int { 1 }\n");
    create_lib_member(&ws, "beta", "beta", "", "pub fn b() -> Int { 2 }\n");

    for args in [
        &["check", "-p", "ghost"][..],
        &["fmt", "-p", "ghost"][..],
        &["lint", "-p", "ghost"][..],
        &["doc", "-p", "ghost"][..],
        &["test", "-p", "ghost"][..],
        &["build", "-p", "ghost"][..],
    ] {
        let out = shiki(&ws, args);
        assert_eq!(
            out.status.code(),
            Some(2),
            "{args:?} must exit 2: {}",
            text(&out.stderr)
        );
        let err = text(&out.stderr);
        assert!(
            err.contains("ghost") && err.contains("alpha") && err.contains("beta"),
            "{args:?}: {err}"
        );
    }
    let unknown_json = shiki(&ws, &["check", "-p", "ghost", "--format", "json"]);
    assert_eq!(unknown_json.status.code(), Some(2));
    let diag: Value = serde_json::from_slice(&unknown_json.stderr).unwrap();
    assert!(diag["message"].as_str().unwrap().contains("ghost"));
    assert!(diag["message"].as_str().unwrap().contains("alpha"));

    // 3. Path escape via .. (both existing and non-existing)
    create_lib_member(
        dir.path(),
        "outside",
        "outside",
        "",
        "pub fn o() -> Int { 0 }\n",
    );
    fs::write(
        ws.join("shiki.toml"),
        "[workspace]\nmembers = [\"../outside\"]\n",
    )
    .unwrap();
    let esc = shiki(&ws, &["check", "--workspace"]);
    assert_eq!(esc.status.code(), Some(1));
    assert!(
        text(&esc.stderr).contains("escapes"),
        "{}",
        text(&esc.stderr)
    );

    // 4. Symlink escape
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        symlink(dir.path().join("outside"), ws.join("sym_outside")).unwrap();
        fs::write(
            ws.join("shiki.toml"),
            "[workspace]\nmembers = [\"sym_outside\"]\n",
        )
        .unwrap();
        let sym = shiki(&ws, &["check", "--workspace"]);
        assert_eq!(sym.status.code(), Some(1));
        assert!(
            text(&sym.stderr).contains("escapes"),
            "{}",
            text(&sym.stderr)
        );
    }

    // 5. Duplicate member paths spelled differently ("./alpha" and "alpha")
    fs::write(
        ws.join("shiki.toml"),
        "[workspace]\nmembers = [\"./alpha\", \"alpha\"]\n",
    )
    .unwrap();
    let dup = shiki(&ws, &["check", "--workspace"]);
    assert_eq!(dup.status.code(), Some(1));
    assert!(
        text(&dup.stderr).contains("duplicate workspace member"),
        "{}",
        text(&dup.stderr)
    );

    // 6. Member package name collision
    create_lib_member(&ws, "beta", "alpha", "", "pub fn b() -> Int { 2 }\n");
    fs::write(
        ws.join("shiki.toml"),
        "[workspace]\nmembers = [\"alpha\", \"beta\"]\n",
    )
    .unwrap();
    let coll = shiki(&ws, &["check", "--workspace"]);
    assert_eq!(coll.status.code(), Some(1));
    assert!(
        text(&coll.stderr).contains("duplicate workspace member package name"),
        "{}",
        text(&coll.stderr)
    );

    // 7. Nested [workspace] inside a member (rejected from both root and member)
    create_lib_member(
        &ws,
        "beta",
        "beta",
        "\n[workspace]\nmembers = [\"leaf\"]\n",
        "pub fn b() -> Int { 2 }\n",
    );
    let nested_root = shiki(&ws, &["check", "--workspace"]);
    assert_eq!(nested_root.status.code(), Some(1));
    assert!(
        text(&nested_root.stderr).contains("nested [workspace]"),
        "{}",
        text(&nested_root.stderr)
    );
    let nested_child = shiki(&ws.join("beta"), &["check", "--workspace"]);
    assert_eq!(nested_child.status.code(), Some(1));
    assert!(
        text(&nested_child.stderr).contains("nested [workspace]"),
        "{}",
        text(&nested_child.stderr)
    );

    // 8. Inter-member dependency cycle
    create_lib_member(
        &ws,
        "alpha",
        "alpha",
        "\n[dependencies]\nbeta = { path = \"../beta\" }\n",
        "pub fn a() -> Int { 1 }\n",
    );
    create_lib_member(
        &ws,
        "beta",
        "beta",
        "\n[dependencies]\nalpha = { path = \"../alpha\" }\n",
        "pub fn b() -> Int { 2 }\n",
    );
    let cyc = shiki(&ws, &["check", "--workspace"]);
    assert_eq!(cyc.status.code(), Some(1));
    let cyc_err = text(&cyc.stderr);
    assert!(
        cyc_err.contains("cyclic dependency")
            && cyc_err.contains("alpha")
            && cyc_err.contains("beta"),
        "{cyc_err}"
    );
}

#[test]
fn workspace_per_member_lockfiles_and_locked_offline_propagation() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let store = root.join("store");

    // Publish extlib 1.0.0 to local registry.
    let ext = root.join("extlib");
    fs::create_dir_all(ext.join("src")).unwrap();
    fs::write(
        ext.join("shiki.toml"),
        "[package]\nname = \"extlib\"\nversion = \"1.0.0\"\nedition = \"2026\"\n",
    )
    .unwrap();
    fs::write(ext.join("src/lib.shiki"), "pub fn k() -> Int { 7 }\n").unwrap();
    let pub_out = shiki(root, &["publish", "extlib", "--registry", "store"]);
    assert!(pub_out.status.success(), "{}", text(&pub_out.stderr));

    // Create virtual workspace with two members depending on extlib.
    let ws = root.join("ws");
    fs::create_dir_all(&ws).unwrap();
    fs::write(
        ws.join("shiki.toml"),
        "[workspace]\nmembers = [\"pkg-a\", \"pkg-b\"]\n",
    )
    .unwrap();
    create_lib_member(
        &ws,
        "pkg-a",
        "pkg-a",
        "\n[dependencies]\nextlib = \"=1.0.0\"\n",
        "import extlib\n\npub fn a() -> Int {\n  extlib.k() + 1\n}\n\n@test fn ta() {\n  assert a() == 8\n}\n",
    );
    create_lib_member(
        &ws,
        "pkg-b",
        "pkg-b",
        "\n[dependencies]\nextlib = \"=1.0.0\"\n",
        "import extlib\n\npub fn b() -> Int {\n  extlib.k() + 2\n}\n\n@test fn tb() {\n  assert b() == 9\n}\n",
    );

    // Lock only pkg-a first.
    let lock_a = shiki(
        &ws.join("pkg-a"),
        &["lock", "--registry", store.to_str().unwrap()],
    );
    assert!(lock_a.status.success(), "{}", text(&lock_a.stderr));
    assert!(ws.join("pkg-a/shiki.lock").is_file());
    assert!(!ws.join("shiki.lock").exists(), "no shared root lockfile");

    // --workspace --locked fails because pkg-b has no shiki.lock yet, while -p pkg-a --locked passes.
    let fail_locked = shiki(&ws, &["check", "--workspace", "--locked"]);
    assert_eq!(fail_locked.status.code(), Some(1));
    assert!(
        text(&fail_locked.stderr).contains("pkg-b"),
        "{}",
        text(&fail_locked.stderr)
    );
    let ok_a_locked = shiki(&ws, &["check", "-p", "pkg-a", "--locked"]);
    assert!(
        ok_a_locked.status.success(),
        "{}",
        text(&ok_a_locked.stderr)
    );

    // Lock pkg-b as well, then remove the registry directory to prove true --offline execution.
    let lock_b = shiki(
        &ws.join("pkg-b"),
        &["lock", "--registry", store.to_str().unwrap()],
    );
    assert!(lock_b.status.success(), "{}", text(&lock_b.stderr));
    assert!(ws.join("pkg-b/shiki.lock").is_file());
    assert!(!ws.join("shiki.lock").exists(), "still no root shiki.lock");

    // Verify independent lockfiles have schemaVersion 1.
    for member in ["pkg-a", "pkg-b"] {
        let lock_val: Value =
            serde_json::from_slice(&fs::read(ws.join(member).join("shiki.lock")).unwrap()).unwrap();
        assert_eq!(lock_val["schemaVersion"], 1);
    }

    fs::remove_dir_all(&store).unwrap();

    // All 6 commands succeed with --locked --offline!
    for args in [
        &["fmt", "--workspace", "--check", "--locked", "--offline"][..],
        &["check", "--workspace", "--locked", "--offline"][..],
        &["lint", "--workspace", "--locked", "--offline"][..],
        &["test", "--workspace", "--locked", "--offline"][..],
        &["doc", "--workspace", "--locked", "--offline"][..],
        &[
            "build",
            "--workspace",
            "--target",
            "js",
            "--locked",
            "--offline",
        ][..],
    ] {
        let out = shiki(&ws, args);
        assert!(
            out.status.success(),
            "{args:?} failed: {}",
            text(&out.stderr)
        );
    }
    // Aligned versions produce zero version-drift warnings!
    let aligned_json = shiki(
        &ws,
        &[
            "check",
            "--workspace",
            "--locked",
            "--offline",
            "--format",
            "json",
        ],
    );
    assert!(aligned_json.status.success());
    let val: Value = serde_json::from_slice(&aligned_json.stdout).unwrap();
    assert_eq!(val["versionDrift"].as_array().unwrap().len(), 0);
}

#[test]
fn workspace_reports_cross_member_registry_and_git_version_drift() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let store = root.join("store");

    // 1. Registry version drift: publish extlib 1.0.0 and 2.0.0.
    let ext = root.join("extlib");
    fs::create_dir_all(ext.join("src")).unwrap();
    for (ver, val) in [("1.0.0", "1"), ("2.0.0", "2")] {
        fs::write(
            ext.join("shiki.toml"),
            format!("[package]\nname = \"extlib\"\nversion = \"{ver}\"\nedition = \"2026\"\n"),
        )
        .unwrap();
        fs::write(
            ext.join("src/lib.shiki"),
            format!("pub fn v() -> Int {{ {val} }}\n"),
        )
        .unwrap();
        let out = shiki(root, &["publish", "extlib", "--registry", "store"]);
        assert!(out.status.success(), "{}", text(&out.stderr));
    }

    // 2. Git commit/SHA drift: local git repo with two commits.
    let git_repo = root.join("gitdep");
    fs::create_dir_all(git_repo.join("src")).unwrap();
    git(&git_repo, &["init"]);
    fs::write(
        git_repo.join("shiki.toml"),
        "[package]\nname = \"gitdep\"\nversion = \"0.1.0\"\nedition = \"2026\"\n",
    )
    .unwrap();
    fs::write(git_repo.join("src/lib.shiki"), "pub fn g() -> Int { 10 }\n").unwrap();
    git(&git_repo, &["add", "."]);
    git(&git_repo, &["commit", "-m", "v0.1.0"]);
    let rev1 = git(&git_repo, &["rev-parse", "HEAD"]);

    fs::write(
        git_repo.join("shiki.toml"),
        "[package]\nname = \"gitdep\"\nversion = \"0.2.0\"\nedition = \"2026\"\n",
    )
    .unwrap();
    fs::write(git_repo.join("src/lib.shiki"), "pub fn g() -> Int { 20 }\n").unwrap();
    git(&git_repo, &["add", "."]);
    git(&git_repo, &["commit", "-m", "v0.2.0"]);
    let rev2 = git(&git_repo, &["rev-parse", "HEAD"]);
    assert_ne!(rev1, rev2);

    let git_url = format!("file://{}", git_repo.display());

    // Build virtual workspace where pkg-a uses extlib 1.0.0 + gitdep rev1,
    // and pkg-b uses extlib 2.0.0 + gitdep rev2.
    let ws = root.join("ws");
    fs::create_dir_all(&ws).unwrap();
    fs::write(
        ws.join("shiki.toml"),
        "[workspace]\nmembers = [\"pkg-a\", \"pkg-b\"]\n",
    )
    .unwrap();
    create_lib_member(
        &ws,
        "pkg-a",
        "pkg-a",
        &format!(
            "\n[dependencies]\nextlib = \"=1.0.0\"\ngitdep = {{ git = \"{git_url}\", rev = \"{rev1}\" }}\n"
        ),
        "import extlib\nimport gitdep\n\npub fn a() -> Int {\n  extlib.v() + gitdep.g()\n}\n",
    );
    create_lib_member(
        &ws,
        "pkg-b",
        "pkg-b",
        &format!(
            "\n[dependencies]\nextlib = \"=2.0.0\"\ngitdep = {{ git = \"{git_url}\", rev = \"{rev2}\" }}\n"
        ),
        "import extlib\nimport gitdep\n\npub fn b() -> Int {\n  extlib.v() + gitdep.g()\n}\n",
    );

    for member in ["pkg-a", "pkg-b"] {
        let out = shiki(
            &ws.join(member),
            &["lock", "--registry", store.to_str().unwrap()],
        );
        assert!(out.status.success(), "{member}: {}", text(&out.stderr));
    }

    // Plain-text mode emits clear drift warnings on stderr naming dependency, members, versions, and git SHAs.
    let chk = shiki(&ws, &["check", "--workspace", "--offline"]);
    assert!(chk.status.success(), "{}", text(&chk.stderr));
    let stderr = text(&chk.stderr);
    assert!(
        stderr.contains("warning: dependency version drift for 'extlib'"),
        "{stderr}"
    );
    assert!(
        stderr.contains("pkg-a")
            && stderr.contains("1.0.0")
            && stderr.contains("pkg-b")
            && stderr.contains("2.0.0"),
        "{stderr}"
    );
    assert!(
        stderr.contains("warning: dependency version drift for 'gitdep'"),
        "{stderr}"
    );
    assert!(stderr.contains(&rev1) && stderr.contains(&rev2), "{stderr}");

    // JSON mode emits structured `versionDrift` and keeps stderr completely free of plain text!
    let chk_json = shiki(
        &ws,
        &["check", "--workspace", "--offline", "--format", "json"],
    );
    assert!(chk_json.status.success(), "{}", text(&chk_json.stderr));
    assert!(
        chk_json.stderr.is_empty(),
        "JSON stderr must not contain plain-text drift warnings: {}",
        text(&chk_json.stderr)
    );
    let val: Value = serde_json::from_slice(&chk_json.stdout).unwrap();
    let drifts = val["versionDrift"].as_array().unwrap();
    assert_eq!(drifts.len(), 2, "{val}");
    let ext_drift = drifts
        .iter()
        .find(|d| d["dependency"] == "extlib")
        .expect("extlib drift");
    assert_eq!(ext_drift["source"], "registry");
    assert_eq!(ext_drift["members"][0]["member"], "pkg-a");
    assert_eq!(ext_drift["members"][0]["version"], "1.0.0");
    assert_eq!(ext_drift["members"][1]["member"], "pkg-b");
    assert_eq!(ext_drift["members"][1]["version"], "2.0.0");

    let git_drift = drifts
        .iter()
        .find(|d| d["dependency"] == "gitdep")
        .expect("gitdep drift");
    assert_eq!(git_drift["source"], "git");
    assert_eq!(git_drift["members"][0]["rev"], rev1);
    assert_eq!(git_drift["members"][1]["rev"], rev2);

    // lint --workspace --format json also carries versionDrift with empty stderr!
    let lint_json = shiki(
        &ws,
        &["lint", "--workspace", "--offline", "--format", "json"],
    );
    assert!(lint_json.status.success(), "{}", text(&lint_json.stderr));
    assert!(lint_json.stderr.is_empty(), "{}", text(&lint_json.stderr));
    let lint_val: Value = serde_json::from_slice(&lint_json.stdout).unwrap();
    assert_eq!(lint_val["versionDrift"].as_array().unwrap().len(), 2);
}

#[test]
fn fmt_empty_directory_does_not_rewrite_current_package_src() {
    let dir = tempdir().unwrap();
    let pkg = dir.path().join("app");
    fs::create_dir_all(pkg.join("src")).unwrap();
    fs::create_dir_all(pkg.join("empty-dir")).unwrap();
    fs::write(
        pkg.join("shiki.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2026\"\n",
    )
    .unwrap();
    let unformatted = "fn main(){let x=1+2;let _=x}\n";
    let main_file = pkg.join("src/main.shiki");
    fs::write(&main_file, unformatted).unwrap();

    let out = shiki(&pkg, &["fmt", "empty-dir"]);
    assert!(!out.status.success(), "formatting an empty dir must fail");
    assert_eq!(
        fs::read_to_string(&main_file).unwrap(),
        unformatted,
        "explicit empty directory must NOT fall back to formatting current package's src/"
    );
}

#[test]
fn workspace_json_single_document_on_multi_member_failures_test_output_and_lock_refresh() {
    let dir = tempdir().unwrap();
    let ws = dir.path().join("ws");
    fs::create_dir_all(&ws).unwrap();
    fs::write(
        ws.join("shiki.toml"),
        "[workspace]\nmembers = [\"pkg-a\", \"pkg-b\"]\n",
    )
    .unwrap();

    // 1. Failing tests with Console stdout output in BOTH members must still emit ONE valid JSON doc on stdout and empty stderr!
    create_lib_member(
        &ws,
        "pkg-a",
        "pkg-a",
        "",
        "pub fn a() -> Int { 1 }\n\n@test fn fail_a() effects { Console } {\n  println(\"stdout-from-a\")\n  assert false\n}\n",
    );
    create_lib_member(
        &ws,
        "pkg-b",
        "pkg-b",
        "",
        "pub fn b() -> Int { 2 }\n\n@test fn fail_b() effects { Console } {\n  println(\"stdout-from-b\")\n  assert false\n}\n",
    );
    for args in [
        &["test", "--workspace", "--format", "json"][..],
        &["test", "--workspace", "--no-capture", "--format=json"][..],
    ] {
        let out = shiki(&ws, args);
        assert_eq!(out.status.code(), Some(1), "{args:?}");
        assert!(
            out.stderr.is_empty(),
            "{args:?} stderr must be empty: {}",
            text(&out.stderr)
        );
        let val: Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
            panic!(
                "{args:?} stdout must be single valid JSON: {e}\n{}",
                text(&out.stdout)
            )
        });
        assert_eq!(val["status"], "failed");
        assert_eq!(val["members"][0]["status"], "failed");
        assert_eq!(val["members"][1]["status"], "failed");
        assert!(
            val["members"][0]["output"][0]
                .as_str()
                .unwrap()
                .contains("stdout-from-a"),
            "{val}"
        );
        assert!(
            val["members"][1]["output"][0]
                .as_str()
                .unwrap()
                .contains("stdout-from-b"),
            "{val}"
        );
    }

    // 2. Multiple failing members in check, fmt --check, lint, doc, build --target js (both text and whole-stream JSON).
    fs::write(ws.join("pkg-a/src/lib.shiki"), "pub fn a()->Int{true}\n").unwrap();
    fs::write(ws.join("pkg-b/src/lib.shiki"), "pub fn b()->Int{false}\n").unwrap();

    for args in [
        &["check", "--workspace", "--format", "json"][..],
        &["fmt", "--workspace", "--check", "--format", "json"][..],
        &["lint", "--workspace", "--format", "json"][..],
        &["doc", "--workspace", "--format", "json"][..],
        &["build", "--workspace", "--target", "js", "--format", "json"][..],
    ] {
        let out = shiki(&ws, args);
        assert_eq!(out.status.code(), Some(1), "{args:?}");
        assert!(
            out.stderr.is_empty(),
            "{args:?} stderr must be empty: {}",
            text(&out.stderr)
        );
        let val: Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
            panic!(
                "{args:?} stdout must be single valid JSON: {e}\n{}",
                text(&out.stdout)
            )
        });
        assert_eq!(val["workspace"], true, "{args:?}: {val}");
        assert_eq!(val["status"], "failed", "{args:?}: {val}");
        assert_eq!(val["members"][0]["status"], "failed", "{args:?}: {val}");
        assert_eq!(val["members"][1]["status"], "failed", "{args:?}: {val}");
    }

    // Text mode names BOTH failing members.
    let chk_txt = shiki(&ws, &["check", "--workspace"]);
    assert_eq!(chk_txt.status.code(), Some(1));
    assert!(
        text(&chk_txt.stderr).contains("workspace check failed for member(s): pkg-a, pkg-b"),
        "{}",
        text(&chk_txt.stderr)
    );

    // 3. Path-lock refresh under `--format json` must NOT leak `note: refreshed ...` to stderr.
    create_lib_member(&ws, "pkg-a", "pkg-a", "", "pub fn a() -> Int {\n  1\n}\n");
    create_lib_member(
        &ws,
        "pkg-b",
        "pkg-b",
        "\n[dependencies]\npkg_a = { path = \"../pkg-a\" }\n",
        "import pkg_a\n\npub fn b() -> Int {\n  pkg_a.a() + 1\n}\n",
    );
    assert!(shiki(&ws.join("pkg-b"), &["lock"]).status.success());
    // Mutate pkg-a so pkg-b's shiki.lock needs a path-only refresh.
    fs::write(
        ws.join("pkg-a/src/lib.shiki"),
        "pub fn a() -> Int {\n  2\n}\n",
    )
    .unwrap();
    let refreshed = shiki(&ws, &["check", "--workspace", "--format", "json"]);
    assert!(refreshed.status.success(), "{}", text(&refreshed.stderr));
    assert!(
        refreshed.stderr.is_empty(),
        "path-lock refresh must not emit plain-text note in JSON mode: {}",
        text(&refreshed.stderr)
    );
    let ref_val: Value = serde_json::from_slice(&refreshed.stdout).unwrap();
    assert_eq!(ref_val["status"], "ok");
}

#[test]
fn workspace_unlocked_and_mixed_locked_version_drift_without_creating_lockfiles() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let store = root.join("store");

    // Publish extlib 1.0.0 and 2.0.0.
    let ext = root.join("extlib");
    fs::create_dir_all(ext.join("src")).unwrap();
    for (ver, val) in [("1.0.0", "1"), ("2.0.0", "2")] {
        fs::write(
            ext.join("shiki.toml"),
            format!("[package]\nname = \"extlib\"\nversion = \"{ver}\"\nedition = \"2026\"\n"),
        )
        .unwrap();
        fs::write(
            ext.join("src/lib.shiki"),
            format!("pub fn v() -> Int {{ {val} }}\n"),
        )
        .unwrap();
        assert!(
            shiki(root, &["publish", "extlib", "--registry", "store"])
                .status
                .success()
        );
    }

    // Create local git repo with 2 commits.
    let git_repo = root.join("gitdep");
    fs::create_dir_all(git_repo.join("src")).unwrap();
    git(&git_repo, &["init"]);
    fs::write(
        git_repo.join("shiki.toml"),
        "[package]\nname = \"gitdep\"\nversion = \"0.1.0\"\nedition = \"2026\"\n",
    )
    .unwrap();
    fs::write(git_repo.join("src/lib.shiki"), "pub fn g() -> Int { 1 }\n").unwrap();
    git(&git_repo, &["add", "."]);
    git(&git_repo, &["commit", "-m", "c1"]);
    let rev1 = git(&git_repo, &["rev-parse", "HEAD"]);
    fs::write(
        git_repo.join("shiki.toml"),
        "[package]\nname = \"gitdep\"\nversion = \"0.2.0\"\nedition = \"2026\"\n",
    )
    .unwrap();
    fs::write(git_repo.join("src/lib.shiki"), "pub fn g() -> Int { 2 }\n").unwrap();
    git(&git_repo, &["add", "."]);
    git(&git_repo, &["commit", "-m", "c2"]);
    let rev2 = git(&git_repo, &["rev-parse", "HEAD"]);
    let git_url = format!("file://{}", git_repo.display());

    // Unlocked workspace: NEITHER pkg-a nor pkg-b has shiki.lock.
    let ws = root.join("ws");
    fs::create_dir_all(&ws).unwrap();
    fs::write(
        ws.join("shiki.toml"),
        "[workspace]\nmembers = [\"pkg-a\", \"pkg-b\"]\n",
    )
    .unwrap();
    create_lib_member(
        &ws,
        "pkg-a",
        "pkg-a",
        &format!(
            "\n[dependencies]\nextlib = \"=1.0.0\"\ngitdep = {{ git = \"{git_url}\", rev = \"{rev1}\" }}\n"
        ),
        "import extlib\nimport gitdep\n\npub fn a() -> Int {\n  extlib.v() + gitdep.g()\n}\n",
    );
    create_lib_member(
        &ws,
        "pkg-b",
        "pkg-b",
        &format!(
            "\n[dependencies]\nextlib = \"=2.0.0\"\ngitdep = {{ git = \"{git_url}\", rev = \"{rev2}\" }}\n"
        ),
        "import extlib\nimport gitdep\n\npub fn b() -> Int {\n  extlib.v() + gitdep.g()\n}\n",
    );

    // 1. Unlocked workspace fmt --workspace --check --registry reports BOTH registry & git drift without writing shiki.lock!
    let fmt_txt = shiki(
        &ws,
        &[
            "fmt",
            "--workspace",
            "--check",
            "--registry",
            store.to_str().unwrap(),
        ],
    );
    assert!(fmt_txt.status.success(), "{}", text(&fmt_txt.stderr));
    let err = text(&fmt_txt.stderr);
    assert!(
        err.contains("dependency version drift for 'extlib'"),
        "{err}"
    );
    assert!(
        err.contains("dependency version drift for 'gitdep'"),
        "{err}"
    );
    assert!(err.contains(&rev1) && err.contains(&rev2), "{err}");
    assert!(
        !ws.join("pkg-a/shiki.lock").exists(),
        "must not create pkg-a/shiki.lock"
    );
    assert!(
        !ws.join("pkg-b/shiki.lock").exists(),
        "must not create pkg-b/shiki.lock"
    );
    assert!(
        !ws.join("shiki.lock").exists(),
        "must not create root shiki.lock"
    );

    let fmt_json = shiki(
        &ws,
        &[
            "fmt",
            "--workspace",
            "--check",
            "--registry",
            store.to_str().unwrap(),
            "--format",
            "json",
        ],
    );
    assert!(fmt_json.status.success(), "{}", text(&fmt_json.stderr));
    assert!(fmt_json.stderr.is_empty(), "{}", text(&fmt_json.stderr));
    let fval: Value = serde_json::from_slice(&fmt_json.stdout).unwrap();
    assert_eq!(fval["versionDrift"].as_array().unwrap().len(), 2, "{fval}");

    // 2. Mixed locked/unlocked workspace: lock only pkg-a, leave pkg-b unlocked.
    assert!(
        shiki(
            &ws.join("pkg-a"),
            &["lock", "--registry", store.to_str().unwrap()]
        )
        .status
        .success()
    );
    assert!(ws.join("pkg-a/shiki.lock").is_file());
    assert!(!ws.join("pkg-b/shiki.lock").exists());

    // Running `check -p pkg-a --registry <store>` succeeds and STILL detects drift with unlocked pkg-b without creating pkg-b/shiki.lock!
    let mixed = shiki(
        &ws,
        &[
            "check",
            "-p",
            "pkg-a",
            "--registry",
            store.to_str().unwrap(),
            "--format",
            "json",
        ],
    );
    assert!(mixed.status.success(), "{}", text(&mixed.stderr));
    assert!(mixed.stderr.is_empty(), "{}", text(&mixed.stderr));
    let mval: Value = serde_json::from_slice(&mixed.stdout).unwrap();
    assert_eq!(mval["versionDrift"].as_array().unwrap().len(), 2, "{mval}");
    assert!(!ws.join("pkg-b/shiki.lock").exists());

    // Strict --locked still fails on unlocked pkg-b!
    let strict_locked = shiki(&ws, &["check", "--workspace", "--locked"]);
    assert_eq!(strict_locked.status.code(), Some(1));
    assert!(text(&strict_locked.stderr).contains("pkg-b"));
}

#[test]
fn workspace_round1_edge_cases_selectors_reports_cycles_symlinks_and_unsupported_commands() {
    let dir = tempdir().unwrap();
    let root = dir.path();

    // 1. Unsupported early-dispatched commands MUST uniformly exit with code 2.
    let solo = root.join("solo");
    fs::create_dir_all(solo.join("src")).unwrap();
    fs::write(
        solo.join("src/main.shiki"),
        "fn main() effects { Console } {\n  println(\"ok\")\n}\n",
    )
    .unwrap();
    for args in [
        &["inspect", "--workspace"][..],
        &["inspect", "-p", "alpha"][..],
        &["inspect", "--package", "alpha"][..],
        &["patch", "--workspace"][..],
        &["notebook", "--workspace"][..],
        &["mcp", "--workspace"][..],
        &["plot", "--workspace"][..],
        &["wit-bindings", "--workspace"][..],
        &["kernel", "-p", "alpha"][..],
        &["model", "--workspace"][..],
        &["bench", "--workspace"][..],
        &["debug", "-p", "alpha"][..],
        &["fuzz", "--workspace"][..],
        &["explain", "-p", "alpha"][..],
        &["add", "foo", "--workspace"][..],
        &["add", "foo", "-p", "bar"][..],
        &["run", "--workspace"][..],
        &["lock", "--workspace"][..],
        &["cache", "--workspace"][..],
        &["cache", "info", "--workspace"][..],
        &["cache", "clean", "-p", "foo"][..],
    ] {
        let out = shiki(&solo, args);
        assert_eq!(
            out.status.code(),
            Some(2),
            "{args:?} must exit 2: {}",
            text(&out.stderr)
        );
    }
    // Arguments after `--` in `shiki run` are preserved!
    let run_passthrough = shiki(
        &solo,
        &["run", "src/main.shiki", "--", "--workspace", "-p", "alpha"],
    );
    assert!(
        run_passthrough.status.success(),
        "args after -- must not be rejected: {}",
        text(&run_passthrough.stderr)
    );

    // 2. Build a virtual workspace for selector, nested subdir, alias permutation, and test report checks.
    let ws = root.join("ws");
    fs::create_dir_all(&ws).unwrap();
    fs::write(
        ws.join("shiki.toml"),
        "[workspace]\nmembers = [\"libs/alpha\", \"apps/beta\"]\n",
    )
    .unwrap();
    create_lib_member(
        &ws,
        "libs/alpha",
        "alpha",
        "",
        "pub fn val() -> Int {\n  7\n}\n\n@test fn ta() {\n  assert val() == 7\n}\n",
    );
    create_lib_member(
        &ws,
        "apps/beta",
        "beta",
        "\n[dependencies]\nmy_custom_alias = { path = \"../../libs/alpha\" }\n",
        "import my_custom_alias\n\npub fn doubled() -> Int {\n  my_custom_alias.val() * 2\n}\n\n@test fn tb() {\n  assert doubled() == 14\n}\n",
    );

    // Combination semantics: --workspace -p, --package=, --workspace DIRECTORY, nested member subdir, file rejection.
    let combo = shiki(
        &ws,
        &[
            "check",
            "--workspace",
            "--package=alpha",
            "--format",
            "json",
        ],
    );
    assert!(combo.status.success(), "{}", text(&combo.stderr));
    let cval: Value = serde_json::from_slice(&combo.stdout).unwrap();
    assert_eq!(cval["members"].as_array().unwrap().len(), 1);
    assert_eq!(cval["members"][0]["name"], "alpha");

    let by_dir = shiki(root, &["check", "--workspace", "ws", "--format", "json"]);
    assert!(by_dir.status.success(), "{}", text(&by_dir.stderr));
    let dval: Value = serde_json::from_slice(&by_dir.stdout).unwrap();
    assert_eq!(dval["members"].as_array().unwrap().len(), 2);

    let from_nested = shiki(
        &ws.join("libs/alpha/src"),
        &["check", "-p", "beta", "--format", "json"],
    );
    assert!(
        from_nested.status.success(),
        "{}",
        text(&from_nested.stderr)
    );
    let nval: Value = serde_json::from_slice(&from_nested.stdout).unwrap();
    assert_eq!(nval["members"][0]["name"], "beta");

    // Explicit file path with --workspace is rejected with exit 2.
    let file_err = shiki(&ws, &["check", "--workspace", "libs/alpha/src/lib.shiki"]);
    assert_eq!(file_err.status.code(), Some(2));

    // Escaping/absolute selectors rejected with exit 2.
    for bad_sel in ["../alpha", "/alpha", ".."] {
        let out = shiki(&ws, &["check", "-p", bad_sel]);
        assert_eq!(out.status.code(), Some(2), "selector {bad_sel} must exit 2");
    }

    // Shared --junit / --coverage-lcov rejected for multi-member test (exit 2), allowed for single -p.
    let junit_multi = shiki(&ws, &["test", "--workspace", "--junit", "out.xml"]);
    assert_eq!(junit_multi.status.code(), Some(2));
    let lcov_multi = shiki(&ws, &["test", "--workspace", "--coverage-lcov", "out.lcov"]);
    assert_eq!(lcov_multi.status.code(), Some(2));
    let junit_single = shiki(&ws, &["test", "-p", "alpha", "--junit", "alpha.xml"]);
    assert!(
        junit_single.status.success(),
        "{}",
        text(&junit_single.stderr)
    );
    assert!(ws.join("alpha.xml").is_file());
    let lcov_single = shiki(
        &ws,
        &["test", "-p", "alpha", "--coverage-lcov", "alpha.lcov"],
    );
    assert!(
        lcov_single.status.success(),
        "{}",
        text(&lcov_single.stderr)
    );
    assert!(ws.join("alpha.lcov").is_file());

    // 3. Hybrid root with `members = []` and `members = [".", "./"]` rejected.
    let hybrid = root.join("hybrid-bad");
    fs::create_dir_all(hybrid.join("src")).unwrap();
    fs::write(hybrid.join("src/main.shiki"), "fn main() {}\n").unwrap();
    fs::write(
        hybrid.join("shiki.toml"),
        "[package]\nname = \"h\"\nversion = \"0.1.0\"\nedition = \"2026\"\n\n[workspace]\nmembers = []\n",
    )
    .unwrap();
    let empty_hyb = shiki(&hybrid, &["check", "--workspace"]);
    assert_eq!(empty_hyb.status.code(), Some(1));
    assert!(
        text(&empty_hyb.stderr).contains("at least one member"),
        "{}",
        text(&empty_hyb.stderr)
    );

    fs::write(
        hybrid.join("shiki.toml"),
        "[package]\nname = \"h\"\nversion = \"0.1.0\"\nedition = \"2026\"\n\n[workspace]\nmembers = [\".\", \"./\"]\n",
    )
    .unwrap();
    let dup_hyb = shiki(&hybrid, &["check", "--workspace"]);
    assert_eq!(dup_hyb.status.code(), Some(1));
    assert!(
        text(&dup_hyb.stderr).contains("duplicate workspace member"),
        "{}",
        text(&dup_hyb.stderr)
    );

    // 4. Symlink alias inside workspace pointing to the same member is rejected as duplicate.
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let sym_ws = root.join("sym-dup");
        fs::create_dir_all(&sym_ws).unwrap();
        create_lib_member(&sym_ws, "alpha", "alpha", "", "pub fn v() -> Int { 1 }\n");
        symlink(sym_ws.join("alpha"), sym_ws.join("alpha-alias")).unwrap();
        fs::write(
            sym_ws.join("shiki.toml"),
            "[workspace]\nmembers = [\"alpha\", \"alpha-alias\"]\n",
        )
        .unwrap();
        let sym_dup = shiki(&sym_ws, &["check", "--workspace"]);
        assert_eq!(sym_dup.status.code(), Some(1));
        assert!(
            text(&sym_dup.stderr).contains("duplicate workspace member"),
            "{}",
            text(&sym_dup.stderr)
        );
    }

    // 5. Indirect cycle through a valid non-member local path dependency is rejected.
    let cyc_root = root.join("indirect-cyc");
    let cyc_ws = cyc_root.join("ws");
    fs::create_dir_all(&cyc_ws).unwrap();
    create_lib_member(
        &cyc_root,
        "bridge",
        "bridge",
        "\n[dependencies]\nbeta = { path = \"../ws/beta\" }\n",
        "pub fn br() -> Int { 1 }\n",
    );
    create_lib_member(
        &cyc_ws,
        "alpha",
        "alpha",
        "\n[dependencies]\nbridge = { path = \"../../bridge\" }\n",
        "pub fn a() -> Int { 1 }\n",
    );
    create_lib_member(
        &cyc_ws,
        "beta",
        "beta",
        "\n[dependencies]\nalpha = { path = \"../alpha\" }\n",
        "pub fn b() -> Int { 2 }\n",
    );
    fs::write(
        cyc_ws.join("shiki.toml"),
        "[workspace]\nmembers = [\"alpha\", \"beta\"]\n",
    )
    .unwrap();
    let ind_cyc = shiki(&cyc_ws, &["check", "--workspace"]);
    assert_eq!(ind_cyc.status.code(), Some(1));
    let ind_err = text(&ind_cyc.stderr);
    assert!(
        ind_err.contains("cyclic dependency")
            && ind_err.contains("alpha")
            && ind_err.contains("beta"),
        "{ind_err}"
    );

    // 6. Identical multi-version dependency sets with different aliases across members produce ZERO false-positive drift.
    let store = root.join("multi-store");
    let shared = root.join("shared-pkg");
    fs::create_dir_all(shared.join("src")).unwrap();
    for (ver, n) in [("1.0.0", "1"), ("2.0.0", "2")] {
        fs::write(
            shared.join("shiki.toml"),
            format!("[package]\nname = \"shared\"\nversion = \"{ver}\"\nedition = \"2026\"\n"),
        )
        .unwrap();
        fs::write(
            shared.join("src/lib.shiki"),
            format!("pub fn v() -> Int {{ {n} }}\n"),
        )
        .unwrap();
        assert!(
            shiki(
                root,
                &["publish", "shared-pkg", "--registry", "multi-store"]
            )
            .status
            .success()
        );
    }
    let mv_ws = root.join("mv-ws");
    fs::create_dir_all(&mv_ws).unwrap();
    fs::write(
        mv_ws.join("shiki.toml"),
        "[workspace]\nmembers = [\"m1\", \"m2\"]\n",
    )
    .unwrap();
    // Different dependency aliases for the exact same two versions {1.0.0, 2.0.0}!
    create_lib_member(
        &mv_ws,
        "m1",
        "m1",
        "\n[dependencies]\ns_old = { package = \"shared\", version = \"=1.0.0\" }\ns_new = { package = \"shared\", version = \"=2.0.0\" }\n",
        "import s_old\nimport s_new\n\npub fn sum() -> Int {\n  s_old.v() + s_new.v()\n}\n",
    );
    create_lib_member(
        &mv_ws,
        "m2",
        "m2",
        "\n[dependencies]\nalt_two = { package = \"shared\", version = \"=2.0.0\" }\nalt_one = { package = \"shared\", version = \"=1.0.0\" }\n",
        "import alt_one\nimport alt_two\n\npub fn sum() -> Int {\n  alt_one.v() + alt_two.v()\n}\n",
    );
    for m in ["m1", "m2"] {
        assert!(
            shiki(
                &mv_ws.join(m),
                &["lock", "--registry", store.to_str().unwrap()]
            )
            .status
            .success()
        );
    }
    let mv_out = shiki(
        &mv_ws,
        &["check", "--workspace", "--offline", "--format", "json"],
    );
    assert!(mv_out.status.success(), "{}", text(&mv_out.stderr));
    assert!(mv_out.stderr.is_empty(), "{}", text(&mv_out.stderr));
    let mv_val: Value = serde_json::from_slice(&mv_out.stdout).unwrap();
    assert_eq!(
        mv_val["versionDrift"].as_array().unwrap().len(),
        0,
        "identical multi-version sets under different aliases must not trigger drift: {mv_val}"
    );
}

#[test]
fn workspace_json_captures_interop_wit_contract_and_native_diagnostics() {
    let dir = tempdir().unwrap();
    let ws = dir.path().join("ws");
    fs::create_dir_all(&ws).unwrap();
    fs::write(
        ws.join("shiki.toml"),
        "[workspace]\nmembers = [\"lib-a\", \"lib-b\"]\n",
    )
    .unwrap();
    create_lib_member(
        &ws,
        "lib-a",
        "lib-a",
        "",
        "pub fn add(a: Int, b: Int) -> Int {\n  a + b\n}\n",
    );
    create_lib_member(
        &ws,
        "lib-b",
        "lib-b",
        "",
        "pub fn mul(a: Int, b: Int) -> Int {\n  a * b\n}\n",
    );

    // 1. `build --workspace --target wit --format json` (interop::component -> interop.rs:444)
    // must emit ONE valid JSON document on stdout with empty stderr.
    let wit_out = shiki(
        &ws,
        &[
            "build",
            "--workspace",
            "--target",
            "wit",
            "--format",
            "json",
        ],
    );
    assert!(wit_out.status.success(), "{}", text(&wit_out.stderr));
    assert!(
        wit_out.stderr.is_empty(),
        "wit workspace JSON stderr must be empty: {}",
        text(&wit_out.stderr)
    );
    let wit_val: Value = serde_json::from_slice(&wit_out.stdout).unwrap_or_else(|e| {
        panic!(
            "wit workspace JSON stdout must be a single valid JSON doc: {e}\n{}",
            text(&wit_out.stdout)
        )
    });
    assert_eq!(wit_val["command"], "build");
    assert_eq!(wit_val["workspace"], true);
    assert_eq!(wit_val["status"], "ok");
    assert_eq!(wit_val["members"].as_array().unwrap().len(), 2);
    assert_eq!(wit_val["members"][0]["artifacts"][0]["backend"], "wit");
    assert_eq!(wit_val["members"][1]["artifacts"][0]["backend"], "wit");

    // 2. `build --workspace --target component --wit missing.wit --format json`
    // (interop::open_contract -> interop::contract_failed at interop.rs:342)
    // must capture contract diagnostics into ONE valid JSON doc on stdout with empty stderr.
    let bad_contract = shiki(
        &ws,
        &[
            "build",
            "--workspace",
            "--target",
            "component",
            "--wit",
            "missing.wit",
            "--format",
            "json",
        ],
    );
    assert_eq!(bad_contract.status.code(), Some(1));
    assert!(
        bad_contract.stderr.is_empty(),
        "contract failure workspace JSON stderr must be empty: {}",
        text(&bad_contract.stderr)
    );
    let contract_val: Value = serde_json::from_slice(&bad_contract.stdout).unwrap_or_else(|e| {
        panic!(
            "contract failure workspace JSON stdout must be single valid JSON: {e}\n{}",
            text(&bad_contract.stdout)
        )
    });
    assert_eq!(contract_val["status"], "failed");
    assert_eq!(contract_val["members"][0]["status"], "failed");
    assert_eq!(contract_val["members"][1]["status"], "failed");
    assert!(
        !contract_val["members"][0]["diagnostics"]
            .as_array()
            .unwrap()
            .is_empty(),
        "{contract_val}"
    );
    assert!(
        !contract_val["members"][1]["diagnostics"]
            .as_array()
            .unwrap()
            .is_empty(),
        "{contract_val}"
    );

    // 3. `build --workspace --target native --explain --format json`
    // (compiler_host::native::report at native.rs:134 and explain_copies at native.rs:322)
    // must capture native diagnostics/notes into ONE valid JSON doc on stdout with empty stderr.
    let app_ws = dir.path().join("native-ws");
    fs::create_dir_all(&app_ws).unwrap();
    fs::write(
        app_ws.join("shiki.toml"),
        "[workspace]\nmembers = [\"app-a\", \"app-b\"]\n",
    )
    .unwrap();
    // Use an unsupported native construct (or plain native with --explain + --pipeline legacy)
    // to exercise native::report and native::deprecated diagnostic capture.
    create_app_member(
        &app_ws,
        "app-a",
        "app-a",
        "",
        "fn main() effects { Console } {\n  let a = [1, 2]\n  let b = a\n  let c = a.push(3)\n  println(b.len() + c.len())\n}\n",
    );
    create_app_member(
        &app_ws,
        "app-b",
        "app-b",
        "",
        "fn main() effects { Console } {\n  println(42)\n}\n",
    );
    let native_explain = shiki(
        &app_ws,
        &[
            "build",
            "--workspace",
            "--target",
            "native",
            "--explain",
            "--format",
            "json",
        ],
    );
    assert!(
        native_explain.stderr.is_empty(),
        "native --explain workspace JSON stderr must be empty: {}",
        text(&native_explain.stderr)
    );
    let native_val: Value = serde_json::from_slice(&native_explain.stdout).unwrap_or_else(|e| {
        panic!(
            "native --explain workspace JSON stdout must be single valid JSON: {e}\n{}",
            text(&native_explain.stdout)
        )
    });
    assert_eq!(native_val["command"], "build");
    assert_eq!(native_val["workspace"], true);
    assert_eq!(native_val["members"].as_array().unwrap().len(), 2);
    assert!(
        !native_val["members"][0]["diagnostics"]
            .as_array()
            .unwrap()
            .is_empty(),
        "expected captured native explain/rejection diagnostics: {native_val}"
    );
}

#[cfg(unix)]
#[test]
fn workspace_fmt_json_uses_stage2_formatter_for_stage2_syntax_parity() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempdir().unwrap();
    let ws = dir.path().join("ws");
    fs::create_dir_all(&ws).unwrap();
    fs::write(
        ws.join("shiki.toml"),
        "[workspace]\nmembers = [\"pkg-a\", \"pkg-b\"]\n",
    )
    .unwrap();

    // Canonical Stage 2 array spread syntax (`[1, ..xs]`) is rejected by Stage 0's frozen parser.
    let unformatted_a = "pub fn spread_a(xs:Array[Int])->Array[Int]{[1,..xs]}\n";
    let unformatted_b = "pub fn spread_b(ys:Array[Int])->Array[Int]{[2,..ys]}\n";
    create_lib_member(&ws, "pkg-a", "pkg-a", "", unformatted_a);
    create_lib_member(&ws, "pkg-b", "pkg-b", "", unformatted_b);

    // Confirm Stage 0's frozen parser rejects canonical Stage 2 `..xs` spread syntax.
    let stage0_chk = shiki(
        &ws,
        &["fmt", "--frontend", "stage0", "--workspace", "--check"],
    );
    assert_eq!(stage0_chk.status.code(), Some(1));
    assert!(
        text(&stage0_chk.stderr).contains("error[SHK-P"),
        "expected Stage 0 syntax error for Stage 2 array spread `..xs`: {}",
        text(&stage0_chk.stderr)
    );

    // If Stage 2 is not embedded in this binary, supply a tiny SHIKI_STAGE2_BIN helper
    // implementing Stage 2's exact `format-host` and `fmt [--check]` protocol so the
    // Stage 2 formatting routing path in `fmt.rs` is exercised end-to-end.
    let mock_bin = dir.path().join("mock-stage2");
    if !cfg!(shiki_embedded_stage2) {
        let script = r#"#!/usr/bin/env python3
import json, os, sys
from pathlib import Path

def fmt_src(src: str) -> str:
    # Canonicalize Stage 2 array-spread test fixtures deterministically.
    out = src.replace(":Array[Int])->Array[Int]{[", ": Array[Int]) -> Array[Int] {\n  [")
    out = out.replace(",..", ", ..")
    out = out.replace("]}\n", "]\n}\n")
    return out

args = sys.argv[1:]
if args == ["format-host"]:
    marker = Path(os.environ["SHIKI_STAGE2_HANDOFF"])
    inputs = json.loads(marker.with_suffix(".inputs").read_text(encoding="utf-8"))
    formatted = fmt_src(inputs[0])
    marker.with_suffix(".diagnostics").write_text(formatted, encoding="utf-8")
    sys.exit(0)
if args and args[0] == "fmt":
    check = "--check" in args[1:]
    paths = [a for a in args[1:] if not a.startswith("-")]
    clean = True
    for p in paths:
        path = Path(p)
        src = path.read_text(encoding="utf-8")
        out = fmt_src(src)
        if src != out:
            clean = False
            if check:
                print(f"would format {p}", file=sys.stderr)
            else:
                path.write_text(out, encoding="utf-8")
    sys.exit(0 if (not check or clean) else 1)
sys.exit(2)
"#;
        fs::write(&mock_bin, script).unwrap();
        let mut perms = fs::metadata(&mock_bin).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&mock_bin, perms).unwrap();
    }

    let run_stage2 = |args: &[&str]| -> Output {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_shiki"));
        cmd.args(args).current_dir(&ws);
        if !cfg!(shiki_embedded_stage2) {
            cmd.env("SHIKI_STAGE2_BIN", &mock_bin);
        }
        cmd.output().expect("run shiki")
    };

    // 1. Both text `--check` and JSON `--check --format json` fail with parity (no Stage 0 parse error!).
    let chk_txt = run_stage2(&["fmt", "--workspace", "--check"]);
    assert_eq!(chk_txt.status.code(), Some(1));
    assert!(
        !text(&chk_txt.stderr).contains("error[SHK-P"),
        "Stage 2 fmt --check must not fail with Stage 0 syntax error: {}",
        text(&chk_txt.stderr)
    );

    let chk_json = run_stage2(&["fmt", "--workspace", "--check", "--format", "json"]);
    assert_eq!(chk_json.status.code(), Some(1));
    assert!(
        chk_json.stderr.is_empty(),
        "fmt --workspace --check --format json stderr must be empty: {}",
        text(&chk_json.stderr)
    );
    let chk_val: Value = serde_json::from_slice(&chk_json.stdout).unwrap();
    assert_eq!(chk_val["command"], "fmt");
    assert_eq!(chk_val["status"], "failed");
    assert!(
        chk_val["members"][0].get("error").is_none(),
        "must not fail with Stage 0 parse error: {chk_val}"
    );
    assert!(
        chk_val["members"][1].get("error").is_none(),
        "must not fail with Stage 0 parse error: {chk_val}"
    );
    assert_eq!(
        chk_val["members"][0]["changedFiles"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        chk_val["members"][1]["changedFiles"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    // 2. `fmt --workspace --format json` formats Stage 2 array spread syntax cleanly!
    let fmt_json = run_stage2(&["fmt", "--workspace", "--format", "json"]);
    assert!(fmt_json.status.success(), "{}", text(&fmt_json.stderr));
    assert!(
        fmt_json.stderr.is_empty(),
        "fmt --workspace --format json stderr must be empty: {}",
        text(&fmt_json.stderr)
    );
    let fmt_val: Value = serde_json::from_slice(&fmt_json.stdout).unwrap();
    assert_eq!(fmt_val["status"], "ok");
    assert_eq!(
        fmt_val["members"][0]["changedFiles"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        fmt_val["members"][1]["changedFiles"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let formatted_a = fs::read_to_string(ws.join("pkg-a/src/lib.shiki")).unwrap();
    let formatted_b = fs::read_to_string(ws.join("pkg-b/src/lib.shiki")).unwrap();
    assert!(formatted_a.contains("..xs"), "{formatted_a}");
    assert!(formatted_b.contains("..ys"), "{formatted_b}");

    // 3. Parity check: both `fmt --workspace --check` and `fmt --workspace --check --format json` now pass!
    let post_txt = run_stage2(&["fmt", "--workspace", "--check"]);
    assert!(post_txt.status.success(), "{}", text(&post_txt.stderr));
    let post_json = run_stage2(&["fmt", "--workspace", "--check", "--format", "json"]);
    assert!(post_json.status.success(), "{}", text(&post_json.stderr));
    assert!(post_json.stderr.is_empty(), "{}", text(&post_json.stderr));
    let post_val: Value = serde_json::from_slice(&post_json.stdout).unwrap();
    assert_eq!(post_val["status"], "ok");
    assert!(
        post_val["members"][0]["changedFiles"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert!(
        post_val["members"][1]["changedFiles"]
            .as_array()
            .unwrap()
            .is_empty()
    );
}

#[test]
fn workspace_check_json_suppresses_additional_effect_warning_on_path_dep_refresh() {
    let dir = tempdir().unwrap();
    let ws = dir.path().join("ws");
    fs::create_dir_all(&ws).unwrap();
    fs::write(
        ws.join("shiki.toml"),
        "[workspace]\nmembers = [\"lib-a\", \"app-b\"]\n",
    )
    .unwrap();

    create_lib_member(
        &ws,
        "lib-a",
        "lib-a",
        "",
        "pub fn greet() -> Int {\n  42\n}\n",
    );
    create_app_member(
        &ws,
        "app-b",
        "app-b",
        "\n[dependencies]\nlib_a = { path = \"../lib-a\" }\n",
        "import lib_a\n\nfn main() effects { Console } {\n  let _ = lib_a.greet()\n}\n",
    );

    // Pin initial lockfile where `lib-a` is pure (no declared effects).
    let lock_out = shiki(&ws.join("app-b"), &["lock"]);
    assert!(lock_out.status.success(), "{}", text(&lock_out.stderr));
    let initial_lock = fs::read_to_string(ws.join("app-b/shiki.lock")).unwrap();
    assert!(!initial_lock.contains("Console"), "{initial_lock}");

    // Give `lib-a` a new `Console` effect so refreshing `app-b/shiki.lock` triggers
    // `check_update`'s additional-effects check.
    fs::write(
        ws.join("lib-a/src/lib.shiki"),
        "pub fn greet() -> Int effects { Console } {\n  println(\"hi\")\n  42\n}\n",
    )
    .unwrap();

    // `shiki check --workspace --format json` must emit a single valid JSON document on
    // stdout and keep stderr completely empty (no plain-text additional-effect warning
    // or lock-refresh note).
    let out = shiki(&ws, &["check", "--workspace", "--format", "json"]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert!(
        out.stderr.is_empty(),
        "check --workspace --format json stderr must be empty even when a path dep gains an effect, got: {}",
        text(&out.stderr)
    );
    let val: Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
        panic!(
            "stdout must be a single valid JSON document ({e}): {}",
            text(&out.stdout)
        )
    });
    assert_eq!(val["command"], "check");
    assert_eq!(val["workspace"], true);
    assert_eq!(val["status"], "ok");
    assert_eq!(val["members"].as_array().unwrap().len(), 2);

    // Confirm the lockfile actually refreshed with the newly gained effect.
    let updated_lock = fs::read_to_string(ws.join("app-b/shiki.lock")).unwrap();
    assert!(updated_lock.contains("Console"), "{updated_lock}");
}
