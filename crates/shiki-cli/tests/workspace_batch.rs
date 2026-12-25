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
    let test_stdout: Value = serde_json::from_slice(&test_json.stdout).unwrap();
    assert_eq!(test_stdout["command"], "test");
    assert_eq!(test_stdout["status"], "ok");
    // Every stderr line in JSON mode must be valid JSON (no plain-text corruption).
    for line in text(&test_json.stderr).lines() {
        let _: Value = serde_json::from_str(line)
            .unwrap_or_else(|e| panic!("corrupt JSON stderr line '{line}': {e}"));
    }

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
    assert!(build_json.stderr.is_empty(), "{}", text(&build_json.stderr));
    let lines: Vec<Value> = text(&build_json.stdout)
        .lines()
        .map(|l| serde_json::from_str(l).unwrap_or_else(|e| panic!("bad JSON '{l}': {e}")))
        .collect();
    assert!(lines.len() >= 3, "{lines:?}");
    let last = lines.last().unwrap();
    assert_eq!(last["command"], "build");
    assert_eq!(last["workspace"], true);
    assert_eq!(last["status"], "ok");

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

    // Failure in one member produces non-zero exit code and names the failed member.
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
    let fail_stdout: Value = serde_json::from_slice(&fail_json.stdout).unwrap();
    assert_eq!(fail_stdout["status"], "failed");
    assert_eq!(fail_stdout["members"][0]["status"], "ok");
    assert_eq!(fail_stdout["members"][1]["status"], "failed");
    // Stderr diagnostic must still be valid JSON without plain-text lines.
    let fail_diag: Value = serde_json::from_slice(&fail_json.stderr).unwrap();
    assert_eq!(fail_diag["code"], "SHK-T001");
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
