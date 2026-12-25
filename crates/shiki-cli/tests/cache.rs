//! Integration tests for `shiki cache info` and `shiki cache clean` (#748).
#![cfg(not(target_family = "wasm"))]
use serde_json::Value;
use std::{
    fs,
    path::Path,
    process::{Command, Output, Stdio},
};
use url::Url;

fn shiki_with_cache(cwd: &Path, cache_dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_shiki"))
        .args(args)
        .current_dir(cwd)
        .env("SHIKI_CACHE_DIR", cache_dir)
        .env_remove("SHIKI_BUILD_CACHE")
        .env_remove("SHIKI_TEST_CACHE")
        .env_remove("SHIKI_NO_CACHE")
        .env_remove("SHIKI_REGISTRY")
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn parse_json(out: &Output) -> Value {
    assert!(
        out.stderr.is_empty(),
        "expected empty stderr for --format json, got: {}",
        text(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
        panic!(
            "invalid JSON on stdout: {e}\nstdout:\n{}",
            text(&out.stdout)
        )
    })
}

fn write_file(path: &Path, bytes: &[u8]) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, bytes).unwrap();
}

#[test]
fn cache_info_on_nonexistent_dirs_reports_zero_and_creates_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let work = tmp.path().join("work");
    let cache = tmp.path().join("does-not-exist-yet");
    fs::create_dir_all(&work).unwrap();

    // Text mode
    let out = shiki_with_cache(&work, &cache, &["cache", "info"]);
    assert_eq!(out.status.code(), Some(0), "stderr: {}", text(&out.stderr));
    let stdout = text(&out.stdout);
    assert!(stdout.contains("Build cache: 0 B, 0 entries"), "{stdout}");
    assert!(
        stdout.contains("Legacy generations: 0 B, 0 entries"),
        "{stdout}"
    );
    assert!(
        stdout.contains("Dependency cache: 0 B, 0 entries"),
        "{stdout}"
    );
    assert!(
        stdout.contains("Failed-test records: 0 B, 0 entries"),
        "{stdout}"
    );
    assert!(stdout.contains("Total: 0 B, 0 entries"), "{stdout}");
    assert!(
        !cache.exists(),
        "shiki cache info must not create cache directories"
    );

    // JSON mode (both `--format json` and `--format=json`)
    for args in [
        &["cache", "info", "--format", "json"][..],
        &["cache", "info", "--format=json"][..],
    ] {
        let out = shiki_with_cache(&work, &cache, args);
        assert_eq!(out.status.code(), Some(0), "stderr: {}", text(&out.stderr));
        let v = parse_json(&out);
        assert_eq!(v["schemaVersion"], 1);
        assert_eq!(v["command"], "info");
        assert_eq!(v["totalBytes"], 0);
        assert_eq!(v["totalHuman"], "0 B");
        assert_eq!(v["totalEntries"], 0);
        assert_eq!(v["defaultReclaimableBytes"], 0);
        assert_eq!(v["categories"]["build"]["bytes"], 0);
        assert_eq!(v["categories"]["legacy"]["bytes"], 0);
        assert_eq!(v["categories"]["deps"]["bytes"], 0);
        assert_eq!(v["categories"]["failedTests"]["bytes"], 0);
        assert!(
            !cache.exists(),
            "shiki cache info --format json must not create cache directories"
        );
    }

    // Running clean on non-existent dirs is idempotent and exits 0.
    let clean = shiki_with_cache(&work, &cache, &["cache", "clean", "--format=json"]);
    assert_eq!(
        clean.status.code(),
        Some(0),
        "stderr: {}",
        text(&clean.stderr)
    );
    let v = parse_json(&clean);
    assert_eq!(v["reclaimedBytes"], 0);
    assert_eq!(v["removedEntries"], 0);
    assert!(!cache.exists());
}

fn populate_all_categories(cache: &Path, pkg: &Path) {
    // Build cache: stage2-v1 (200 B) + dev-rt-v1 (350 B) + runtime-locks (0 B) = 550 B, 4 entries
    write_file(&cache.join("stage2-v1/entry_a"), &[b'a'; 120]);
    write_file(&cache.join("stage2-v1/entry_b"), &[b'b'; 80]);
    write_file(&cache.join("dev-rt-v1/key1/runtime.o"), &[b'r'; 350]);
    write_file(&cache.join("runtime-locks/key1"), b"");

    // Legacy generations: cargo-v1 (1024 B) + runtime-v1 (512 B) + native-v1 (64 B) + incremental-v0 (32 B) = 1632 B, 4 entries
    write_file(&cache.join("cargo-v1/old/target/dep.rlib"), &[b'c'; 1024]);
    write_file(
        &cache.join("runtime-v1/old/libshiki_runtime.rlib"),
        &[b'u'; 512],
    );
    write_file(&cache.join("native-v1/00.sha256"), &[b'n'; 64]);
    write_file(&cache.join("incremental-v0/blob"), &[b'i'; 32]);

    // Global dependency cache: git (400 B, 2 entries)
    write_file(&cache.join("git/bundles/abc.json"), &[b'g'; 250]);
    write_file(&cache.join("git/repos/r1.git/HEAD"), &[b'h'; 150]);

    // Workspace dependency cache: .shiki/cache (300 B, 1 entry)
    write_file(&pkg.join(".shiki/cache/pkg1.json"), &[b'w'; 300]);

    // Failed-test records: test-v1 (90 B, 1 entry)
    write_file(&cache.join("test-v1/0a.json"), &[b't'; 90]);
}

#[test]
fn cache_info_categorizes_all_four_buckets_and_distinguishes_global_vs_workspace() {
    let tmp = tempfile::tempdir().unwrap();
    let cache = tmp.path().join("cache");
    let pkg = tmp.path().join("my_pkg");
    write_file(
        &pkg.join("shiki.toml"),
        b"[package]\nname = \"my_pkg\"\nversion = \"0.1.0\"\nedition = \"2026\"\n",
    );
    populate_all_categories(&cache, &pkg);

    // JSON check
    let out = shiki_with_cache(&pkg, &cache, &["cache", "info", "--format", "json"]);
    assert_eq!(out.status.code(), Some(0), "stderr: {}", text(&out.stderr));
    let v = parse_json(&out);
    assert_eq!(v["categories"]["build"]["bytes"], 550);
    assert_eq!(v["categories"]["build"]["entries"], 4);
    assert_eq!(v["categories"]["legacy"]["bytes"], 1632);
    assert_eq!(v["categories"]["legacy"]["entries"], 4);
    assert_eq!(v["categories"]["deps"]["bytes"], 700);
    assert_eq!(v["categories"]["deps"]["entries"], 3);
    assert_eq!(v["categories"]["deps"]["globalBytes"], 400);
    assert_eq!(v["categories"]["deps"]["workspaceBytes"], 300);
    assert_eq!(v["categories"]["failedTests"]["bytes"], 90);
    assert_eq!(v["categories"]["failedTests"]["entries"], 1);
    assert_eq!(v["totalBytes"], 550 + 1632 + 700 + 90);
    assert_eq!(v["defaultReclaimableBytes"], 550 + 1632 + 90);

    // Verify legacy paths include cargo-v1 and runtime-v1
    let legacy_names: Vec<&str> = v["categories"]["legacy"]["paths"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        legacy_names,
        vec!["cargo-v1", "incremental-v0", "native-v1", "runtime-v1"]
    );

    // Verify deps paths distinguish global vs workspace
    let deps_scopes: Vec<(&str, &str)> = v["categories"]["deps"]["paths"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| (p["scope"].as_str().unwrap(), p["name"].as_str().unwrap()))
        .collect();
    assert_eq!(
        deps_scopes,
        vec![("global", "git"), ("workspace", "packages")]
    );

    // Text check
    let out = shiki_with_cache(&pkg, &cache, &["cache", "info"]);
    assert_eq!(out.status.code(), Some(0), "stderr: {}", text(&out.stderr));
    let stdout = text(&out.stdout);
    assert!(stdout.contains("stage2-v1"), "{stdout}");
    assert!(stdout.contains("dev-rt-v1"), "{stdout}");
    assert!(stdout.contains("cargo-v1"), "{stdout}");
    assert!(stdout.contains("runtime-v1"), "{stdout}");
    assert!(stdout.contains("global (git)"), "{stdout}");
    assert!(stdout.contains("workspace (packages)"), "{stdout}");
    assert!(stdout.contains("test-v1"), "{stdout}");
    assert!(stdout.contains("1.6 KiB (1632 B)"), "{stdout}");
}

#[test]
fn cache_clean_dry_run_and_selective_flags_work_precisely() {
    let tmp = tempfile::tempdir().unwrap();
    let cache = tmp.path().join("cache");
    let pkg = tmp.path().join("my_pkg");
    write_file(
        &pkg.join("shiki.toml"),
        b"[package]\nname = \"my_pkg\"\nversion = \"0.1.0\"\nedition = \"2026\"\n",
    );
    populate_all_categories(&cache, &pkg);

    // 1. --dry-run (JSON) reports exact reclaimable bytes and modifies NOTHING
    let out = shiki_with_cache(
        &pkg,
        &cache,
        &["cache", "clean", "--dry-run", "--format", "json"],
    );
    assert_eq!(out.status.code(), Some(0), "stderr: {}", text(&out.stderr));
    let v = parse_json(&out);
    assert_eq!(v["dryRun"], true);
    assert_eq!(v["reclaimedBytes"], 550 + 1632 + 90);
    assert_eq!(v["categories"]["deps"]["selected"], false);
    assert_eq!(v["categories"]["deps"]["preservedBytes"], 700);
    assert!(cache.join("stage2-v1/entry_a").is_file());
    assert!(cache.join("cargo-v1/old/target/dep.rlib").is_file());
    assert!(cache.join("test-v1/0a.json").is_file());
    assert!(cache.join("git/bundles/abc.json").is_file());
    assert!(pkg.join(".shiki/cache/pkg1.json").is_file());

    // 2. --legacy removes ONLY legacy generations
    let out = shiki_with_cache(
        &pkg,
        &cache,
        &["cache", "clean", "--legacy", "--format=json"],
    );
    assert_eq!(out.status.code(), Some(0), "stderr: {}", text(&out.stderr));
    let v = parse_json(&out);
    assert_eq!(v["reclaimedBytes"], 1632);
    assert_eq!(v["categories"]["legacy"]["selected"], true);
    assert_eq!(v["categories"]["build"]["selected"], false);
    assert_eq!(v["categories"]["deps"]["selected"], false);
    assert_eq!(v["categories"]["failedTests"]["selected"], false);
    assert!(!cache.join("cargo-v1").exists());
    assert!(!cache.join("runtime-v1").exists());
    assert!(!cache.join("native-v1").exists());
    assert!(!cache.join("incremental-v0").exists());
    assert!(cache.join("stage2-v1/entry_a").is_file());
    assert!(cache.join("test-v1/0a.json").is_file());
    assert!(cache.join("git/bundles/abc.json").is_file());
    assert!(pkg.join(".shiki/cache/pkg1.json").is_file());

    // 3. --failed-tests removes ONLY failed-test records
    let out = shiki_with_cache(
        &pkg,
        &cache,
        &["cache", "clean", "--failed-tests", "--format=json"],
    );
    assert_eq!(out.status.code(), Some(0), "stderr: {}", text(&out.stderr));
    let v = parse_json(&out);
    assert_eq!(v["reclaimedBytes"], 90);
    assert!(!cache.join("test-v1").exists());
    assert!(cache.join("stage2-v1/entry_a").is_file());
    assert!(cache.join("git/bundles/abc.json").is_file());

    // 4. --build removes build cache + any newly added legacy generations, preserving deps
    write_file(&cache.join("runtime-v1/again.rlib"), &[b'x'; 50]);
    let out = shiki_with_cache(
        &pkg,
        &cache,
        &["cache", "clean", "--build", "--format=json"],
    );
    assert_eq!(out.status.code(), Some(0), "stderr: {}", text(&out.stderr));
    let v = parse_json(&out);
    assert_eq!(v["reclaimedBytes"], 550 + 50);
    assert_eq!(v["categories"]["build"]["selected"], true);
    assert_eq!(v["categories"]["legacy"]["selected"], true);
    assert_eq!(v["categories"]["deps"]["selected"], false);
    assert!(!cache.join("stage2-v1").exists());
    assert!(!cache.join("dev-rt-v1").exists());
    assert!(!cache.join("runtime-locks").exists());
    assert!(!cache.join("runtime-v1").exists());
    assert!(cache.join("git/bundles/abc.json").is_file());
    assert!(pkg.join(".shiki/cache/pkg1.json").is_file());

    // 5. --deps removes ONLY dependency cache (both global & workspace)
    write_file(&cache.join("stage2-v1/keep_me"), b"build");
    let out = shiki_with_cache(&pkg, &cache, &["cache", "clean", "--deps", "--format=json"]);
    assert_eq!(out.status.code(), Some(0), "stderr: {}", text(&out.stderr));
    let v = parse_json(&out);
    assert_eq!(v["reclaimedBytes"], 700);
    assert_eq!(v["categories"]["deps"]["selected"], true);
    assert_eq!(v["categories"]["build"]["selected"], false);
    assert!(!cache.join("git").exists());
    assert!(!pkg.join(".shiki/cache").exists());
    assert!(cache.join("stage2-v1/keep_me").is_file());

    // 6. --all removes EVERYTHING across all 4 categories
    populate_all_categories(&cache, &pkg);
    let out = shiki_with_cache(&pkg, &cache, &["cache", "clean", "--all", "--format=json"]);
    assert_eq!(out.status.code(), Some(0), "stderr: {}", text(&out.stderr));
    let v = parse_json(&out);
    assert_eq!(v["reclaimedBytes"], 550 + 1632 + 700 + 90 + 5);
    assert!(!cache.join("stage2-v1").exists());
    assert!(!cache.join("dev-rt-v1").exists());
    assert!(!cache.join("runtime-locks").exists());
    assert!(!cache.join("cargo-v1").exists());
    assert!(!cache.join("runtime-v1").exists());
    assert!(!cache.join("git").exists());
    assert!(!pkg.join(".shiki/cache").exists());
    assert!(!cache.join("test-v1").exists());
}

fn git_cmd(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .current_dir(dir)
        .env("GIT_AUTHOR_NAME", "Shiki Test")
        .env("GIT_AUTHOR_EMAIL", "test@shiki.invalid")
        .env("GIT_COMMITTER_NAME", "Shiki Test")
        .env("GIT_COMMITTER_EMAIL", "test@shiki.invalid")
        .env("GIT_TERMINAL_PROMPT", "0")
        .args(args)
        .output()
        .expect("git executable available");
    assert!(
        out.status.success(),
        "git {args:?} failed:\n{}",
        text(&out.stderr)
    );
}

#[test]
fn default_clean_preserves_offline_registry_and_git_dependencies() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let cache = root.join("cache");

    // 1. Set up a local registry package `numbers`
    let out = shiki_with_cache(root, &cache, &["new", "numbers", "--lib"]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    let out = shiki_with_cache(root, &cache, &["publish", "numbers", "--registry", "store"]);
    assert!(out.status.success(), "{}", text(&out.stderr));

    // 2. Set up a local bare Git repository `greet`
    let bare = root.join("greet.git");
    let work = root.join("greet-work");
    fs::create_dir_all(&bare).unwrap();
    fs::create_dir_all(&work).unwrap();
    git_cmd(&bare, &["init", "--bare", "-b", "main"]);
    git_cmd(&work, &["init", "-b", "main"]);
    git_cmd(&work, &["remote", "add", "origin", bare.to_str().unwrap()]);
    write_file(
        &work.join("shiki.toml"),
        b"[package]\nname = \"greet\"\nversion = \"1.0.0\"\nedition = \"2026\"\n",
    );
    write_file(
        &work.join("src/lib.shiki"),
        b"pub fn offset() -> Int { 10 }\n",
    );
    git_cmd(&work, &["add", "-A"]);
    git_cmd(&work, &["commit", "-m", "v1.0.0"]);
    git_cmd(&work, &["push", "origin", "main"]);
    git_cmd(&work, &["tag", "-a", "v1.0.0", "-m", "v1.0.0"]);
    git_cmd(&work, &["push", "origin", "v1.0.0"]);
    let git_url = Url::from_file_path(bare.canonicalize().unwrap())
        .unwrap()
        .to_string();

    // 3. Create consumer app depending on BOTH registry + git packages
    let out = shiki_with_cache(root, &cache, &["new", "app"]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    let app = root.join("app");
    let out = shiki_with_cache(
        &app,
        &cache,
        &[
            "add",
            "numbers",
            "--version",
            "^0.1",
            "--registry",
            "../store",
        ],
    );
    assert!(out.status.success(), "{}", text(&out.stderr));
    let out = shiki_with_cache(
        &app,
        &cache,
        &["add", "greet", "--git", &git_url, "--tag", "v1.0.0"],
    );
    assert!(out.status.success(), "{}", text(&out.stderr));
    write_file(
        &app.join("src/main.shiki"),
        b"import numbers\nimport greet\nfn main() effects { Console } {\n  println(numbers.double(16) + greet.offset())\n}\n@test fn fails_once() { assert false }\n",
    );
    let out = shiki_with_cache(&app, &cache, &["lock", "--registry", "../store"]);
    assert!(out.status.success(), "{}", text(&out.stderr));

    // Populate failed-test record via real `shiki test` + build/legacy cache entries
    let failed_test = shiki_with_cache(&app, &cache, &["test", "--offline"]);
    assert_eq!(failed_test.status.code(), Some(1));
    assert!(cache.join("test-v1").is_dir());
    write_file(&cache.join("stage2-v1/cached"), b"incremental-data");
    write_file(&cache.join("dev-rt-v1/key/runtime.o"), b"runtime-obj");
    write_file(&cache.join("cargo-v1/old.rlib"), b"legacy-cargo");
    write_file(&cache.join("runtime-v1/old.rlib"), b"legacy-rt");

    // Remove the original registry and bare git remote so ONLY caches remain!
    fs::remove_dir_all(root.join("store")).unwrap();
    fs::remove_dir_all(&bare).unwrap();

    // 4. Run DEFAULT `shiki cache clean` (must clean build + legacy + failed-tests, preserve deps!)
    let out = shiki_with_cache(&app, &cache, &["cache", "clean"]);
    assert_eq!(out.status.code(), Some(0), "stderr: {}", text(&out.stderr));
    let stdout = text(&out.stdout);
    assert!(stdout.contains("Cleaned build cache:"), "{stdout}");
    assert!(stdout.contains("Cleaned legacy generations:"), "{stdout}");
    assert!(stdout.contains("Cleaned failed-test records:"), "{stdout}");
    assert!(stdout.contains("Preserved dependency cache:"), "{stdout}");

    assert!(!cache.join("stage2-v1").exists());
    assert!(!cache.join("dev-rt-v1").exists());
    assert!(!cache.join("cargo-v1").exists());
    assert!(!cache.join("runtime-v1").exists());
    assert!(!cache.join("test-v1").exists());
    assert!(cache.join("git").is_dir());
    assert!(app.join(".shiki/cache").is_dir());

    // 5. Offline locked check and run MUST STILL SUCCEED after default `shiki cache clean`!
    let check = shiki_with_cache(&app, &cache, &["check", "--offline", "--locked"]);
    assert_eq!(
        check.status.code(),
        Some(0),
        "offline check failed after default clean:\n{}",
        text(&check.stderr)
    );
    let run = shiki_with_cache(&app, &cache, &["run", "--offline", "--locked"]);
    assert_eq!(run.status.code(), Some(0), "{}", text(&run.stderr));
    assert_eq!(text(&run.stdout), "42\n");

    // 6. Now `shiki cache clean --all` removes the dependency caches too (including read-only git objects).
    let clean_all = shiki_with_cache(&app, &cache, &["cache", "clean", "--all"]);
    assert_eq!(
        clean_all.status.code(),
        Some(0),
        "stderr: {}",
        text(&clean_all.stderr)
    );
    assert!(!cache.join("git").exists());
    assert!(!app.join(".shiki/cache").exists());
    // Offline check now fails because dependencies were explicitly purged.
    let check_after_all = shiki_with_cache(&app, &cache, &["check", "--offline", "--locked"]);
    assert_eq!(check_after_all.status.code(), Some(1));
}

#[cfg(unix)]
#[test]
fn cache_info_and_clean_never_follow_symlinks_outside_cache() {
    use std::os::unix::fs::symlink;

    let tmp = tempfile::tempdir().unwrap();
    let cache = tmp.path().join("cache");
    let pkg = tmp.path().join("pkg");
    let victim_dir = tmp.path().join("victim-dir");
    let victim_file = tmp.path().join("victim-file.txt");

    fs::create_dir_all(&cache).unwrap();
    fs::create_dir_all(&pkg).unwrap();
    write_file(
        &pkg.join("shiki.toml"),
        b"[package]\nname = \"pkg\"\nversion = \"0.1.0\"\nedition = \"2026\"\n",
    );
    write_file(&victim_dir.join("secret.txt"), &[b's'; 4096]);
    write_file(&victim_file, &[b'f'; 2048]);

    // Planted symlinked roots (stage2-v1 and cargo-v1) AND symlinked workspace .shiki
    symlink(&victim_dir, cache.join("stage2-v1")).unwrap();
    symlink(&victim_dir, cache.join("cargo-v1")).unwrap();
    symlink(&victim_dir, pkg.join(".shiki")).unwrap();

    // Planted interior symlinks inside a real cache directory (dev-rt-v1)
    write_file(&cache.join("dev-rt-v1/real.o"), &[b'o'; 100]);
    symlink(&victim_dir, cache.join("dev-rt-v1/escape-dir")).unwrap();
    symlink(&victim_file, cache.join("dev-rt-v1/escape-file")).unwrap();

    // `shiki cache info --format json` must NOT count victim bytes
    let info = shiki_with_cache(&pkg, &cache, &["cache", "info", "--format", "json"]);
    assert_eq!(
        info.status.code(),
        Some(0),
        "stderr: {}",
        text(&info.stderr)
    );
    let v = parse_json(&info);
    assert_eq!(v["categories"]["build"]["bytes"], 100);
    assert_eq!(v["categories"]["legacy"]["bytes"], 0);
    assert_eq!(v["categories"]["deps"]["bytes"], 0);

    // `shiki cache clean --all --format json` must clean real.o and leave victim_dir / victim_file untouched!
    let clean = shiki_with_cache(
        &pkg,
        &cache,
        &["cache", "clean", "--all", "--format", "json"],
    );
    assert_eq!(
        clean.status.code(),
        Some(0),
        "stderr: {}",
        text(&clean.stderr)
    );
    let v = parse_json(&clean);
    assert_eq!(v["reclaimedBytes"], 100);
    assert!(v["skippedSymlinks"].as_u64().unwrap() >= 5);
    assert!(!cache.join("dev-rt-v1").exists());
    // Symlink targets outside the cache MUST remain completely intact!
    assert_eq!(fs::read(victim_dir.join("secret.txt")).unwrap().len(), 4096);
    assert_eq!(fs::read(&victim_file).unwrap().len(), 2048);
    // Symlinked roots were refused/skipped rather than followed.
    assert!(
        fs::symlink_metadata(cache.join("stage2-v1"))
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert!(
        fs::symlink_metadata(cache.join("cargo-v1"))
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert!(
        fs::symlink_metadata(pkg.join(".shiki"))
            .unwrap()
            .file_type()
            .is_symlink()
    );
}

#[test]
fn cache_help_and_usage_errors_return_expected_exit_codes() {
    let tmp = tempfile::tempdir().unwrap();
    let cache = tmp.path().join("cache");

    // Help variations all exit 0 and show cache usage
    for args in [
        &["cache", "--help"][..],
        &["cache", "-h"][..],
        &["help", "cache"][..],
        &["cache", "info", "--help"][..],
        &["cache", "clean", "--help"][..],
    ] {
        let out = shiki_with_cache(tmp.path(), &cache, args);
        assert_eq!(out.status.code(), Some(0), "{args:?}: {out:?}");
        let stdout = text(&out.stdout);
        assert!(stdout.contains("shiki cache info"), "{args:?}: {stdout}");
        assert!(stdout.contains("shiki cache clean"), "{args:?}: {stdout}");
    }

    // Invalid subcommands / flags / arguments all exit 2
    for args in [
        &["cache"][..],
        &["cache", "bogus"][..],
        &["cache", "info", "--deps"][..],
        &["cache", "info", "extra"][..],
        &["cache", "info", "--format"][..],
        &["cache", "info", "--format", "yaml"][..],
        &["cache", "info", "--format=yaml"][..],
        &["cache", "info", "--format=json", "--format=json"][..],
        &["cache", "clean", "--bogus"][..],
        &["cache", "clean", "extra"][..],
        &["cache", "clean", "--format", "xml"][..],
        &["cache", "clean", "--deps", "--deps"][..],
    ] {
        let out = shiki_with_cache(tmp.path(), &cache, args);
        assert_eq!(out.status.code(), Some(2), "{args:?}: {out:?}");
        assert!(
            text(&out.stderr).starts_with("error: "),
            "{args:?}: {}",
            text(&out.stderr)
        );
    }
}
