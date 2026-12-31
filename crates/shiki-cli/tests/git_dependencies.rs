#![cfg(not(target_family = "wasm"))]

use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};
use tempfile::TempDir;
use url::Url;

pub(crate) fn file_url(path: &Path) -> String {
    let abs = path.canonicalize().unwrap_or_else(|_| path.to_owned());
    Url::from_file_path(&abs)
        .expect("valid file path URL")
        .to_string()
}

pub(crate) fn git_cmd(dir: &Path, args: &[&str]) -> Output {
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
        "git {args:?} failed in {dir:?}:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    out
}

fn git_head(work: &Path) -> String {
    let out = git_cmd(work, &["rev-parse", "HEAD"]);
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

pub(crate) struct BareRepo {
    pub(crate) bare: PathBuf,
    pub(crate) work: PathBuf,
    pub(crate) url: String,
}

impl BareRepo {
    pub(crate) fn new(root: &Path, name: &str) -> Self {
        let bare = root.join(format!("{name}.git"));
        let work = root.join(format!("{name}-work"));
        fs::create_dir_all(&bare).unwrap();
        fs::create_dir_all(&work).unwrap();
        git_cmd(&bare, &["init", "--bare", "-b", "main"]);
        git_cmd(&work, &["init", "-b", "main"]);
        git_cmd(&work, &["remote", "add", "origin", bare.to_str().unwrap()]);
        let url = file_url(&bare);
        Self { bare, work, url }
    }

    pub(crate) fn write_file(&self, rel: &str, content: &str) {
        let full = self.work.join(rel);
        if let Some(parent) = full.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(full, content).unwrap();
    }

    pub(crate) fn commit_and_push(&self, msg: &str) -> String {
        git_cmd(&self.work, &["add", "-A"]);
        git_cmd(&self.work, &["commit", "-m", msg]);
        let branch =
            String::from_utf8(git_cmd(&self.work, &["rev-parse", "--abbrev-ref", "HEAD"]).stdout)
                .unwrap();
        git_cmd(&self.work, &["push", "origin", branch.trim()]);
        git_head(&self.work)
    }

    pub(crate) fn tag_annotated(&self, tag: &str, msg: &str) {
        git_cmd(&self.work, &["tag", "-a", tag, "-m", msg]);
        git_cmd(&self.work, &["push", "origin", tag]);
    }

    pub(crate) fn force_move_tag(&self, tag: &str, target: &str) {
        git_cmd(&self.work, &["tag", "-f", "-a", tag, "-m", "moved", target]);
        git_cmd(&self.work, &["push", "--force", "origin", tag]);
    }

    fn checkout_new_branch(&self, branch: &str) {
        git_cmd(&self.work, &["checkout", "-b", branch]);
    }
}

pub(crate) fn shiki(
    dir: &Path,
    cache: &Path,
    args: &[&str],
    extra_env: &[(&str, &str)],
    expect_ok: bool,
) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_shiki"));
    cmd.current_dir(dir)
        .env_remove("SHIKI_REGISTRY")
        .env_remove("GITHUB_TOKEN")
        .env_remove("GH_TOKEN")
        .env("SHIKI_CACHE_DIR", cache)
        .args(args);
    for (k, v) in extra_env {
        cmd.env(k, v);
    }
    let out = cmd.output().unwrap();
    assert_eq!(
        out.status.success(),
        expect_ok,
        "shiki {args:?} (expected ok={expect_ok}):\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert_ne!(out.status.code(), Some(101), "unexpected panic");
    out
}

fn walk_files_contain(dir: &Path, needle: &str) -> bool {
    let Ok(entries) = fs::read_dir(dir) else {
        return false;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir() {
            if walk_files_contain(&p, needle) {
                return true;
            }
        } else if let Ok(bytes) = fs::read(&p)
            && String::from_utf8_lossy(&bytes).contains(needle)
        {
            return true;
        }
    }
    false
}

#[test]
fn git_tags_semver_version_branch_rev_and_sbom_work_end_to_end() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    let cache = root.join("cache");
    let repo = BareRepo::new(root, "math");

    // v1.0.0
    repo.write_file(
        "shiki.toml",
        "[package]\nname = \"math\"\nversion = \"1.0.0\"\nedition = \"2026\"\nlicense = \"MIT\"\n",
    );
    repo.write_file(
        "src/lib.shiki",
        "pub fn val() -> Int { 100 }\n@test fn ok() { assert val() == 100 }\n",
    );
    let rev_100 = repo.commit_and_push("v1.0.0");
    repo.tag_annotated("v1.0.0", "release 1.0.0");

    // v1.2.0
    repo.write_file(
        "shiki.toml",
        "[package]\nname = \"math\"\nversion = \"1.2.0\"\nedition = \"2026\"\nlicense = \"MIT\"\n",
    );
    repo.write_file(
        "src/lib.shiki",
        "pub fn val() -> Int { 120 }\n@test fn ok() { assert val() == 120 }\n",
    );
    let rev_120 = repo.commit_and_push("v1.2.0");
    repo.tag_annotated("v1.2.0", "release 1.2.0");

    // v2.0.0
    repo.write_file(
        "shiki.toml",
        "[package]\nname = \"math\"\nversion = \"2.0.0\"\nedition = \"2026\"\nlicense = \"MIT\"\n",
    );
    repo.write_file(
        "src/lib.shiki",
        "pub fn val() -> Int { 200 }\n@test fn ok() { assert val() == 200 }\n",
    );
    let rev_200 = repo.commit_and_push("v2.0.0");
    repo.tag_annotated("v2.0.0", "release 2.0.0");

    // Branch `dev`
    repo.checkout_new_branch("dev");
    repo.write_file(
        "shiki.toml",
        "[package]\nname = \"math\"\nversion = \"3.0.0\"\nedition = \"2026\"\nlicense = \"MIT\"\n",
    );
    repo.write_file("src/lib.shiki", "pub fn val() -> Int { 300 }\n");
    let rev_dev_1 = repo.commit_and_push("dev 1");

    // 1. Exact --tag v1.0.0
    shiki(root, &cache, &["new", "app_tag"], &[], true);
    let app_tag = root.join("app_tag");
    shiki(
        &app_tag,
        &cache,
        &["add", "math", "--git", &repo.url, "--tag", "v1.0.0"],
        &[],
        true,
    );
    fs::write(
        app_tag.join("src/main.shiki"),
        "import math\nfn main() effects { Console } { println(math.val()) }\n",
    )
    .unwrap();
    assert_eq!(
        shiki(&app_tag, &cache, &["run", "--locked"], &[], true).stdout,
        b"100\n"
    );
    let lock: Value =
        serde_json::from_slice(&fs::read(app_tag.join("shiki.lock")).unwrap()).unwrap();
    assert_eq!(lock["schemaVersion"], 1);
    assert_eq!(lock["packages"][1]["source"], "git");
    assert_eq!(lock["packages"][1]["rev"], rev_100);
    assert_eq!(lock["packages"][1]["tag"], "v1.0.0");
    assert_eq!(lock["packages"][1]["sha256"].as_str().unwrap().len(), 64);

    // SBOM includes git provenance + SHA-256
    let sbom: Value =
        serde_json::from_slice(&shiki(&app_tag, &cache, &["sbom", "--offline"], &[], true).stdout)
            .unwrap();
    assert_eq!(sbom["bomFormat"], "CycloneDX");
    let props = sbom["components"][0]["properties"].as_array().unwrap();
    assert!(
        props
            .iter()
            .any(|p| p["name"] == "shiki:source" && p["value"] == "git")
    );
    assert!(
        props
            .iter()
            .any(|p| p["name"] == "shiki:git" && p["value"] == repo.url)
    );
    assert!(
        props
            .iter()
            .any(|p| p["name"] == "shiki:rev" && p["value"] == rev_100)
    );
    assert_eq!(
        sbom["components"][0]["hashes"][0]["content"],
        lock["packages"][1]["sha256"]
    );

    // 2. SemVer --version ^1.2 resolves v1.2.0 (skipping v2.0.0)
    shiki(root, &cache, &["new", "app_ver"], &[], true);
    let app_ver = root.join("app_ver");
    shiki(
        &app_ver,
        &cache,
        &["add", "math", "--git", &repo.url, "--version", "^1.2"],
        &[],
        true,
    );
    fs::write(
        app_ver.join("src/main.shiki"),
        "import math\nfn main() effects { Console } { println(math.val()) }\n",
    )
    .unwrap();
    assert_eq!(
        shiki(&app_ver, &cache, &["run", "--locked"], &[], true).stdout,
        b"120\n"
    );
    let lock_ver: Value =
        serde_json::from_slice(&fs::read(app_ver.join("shiki.lock")).unwrap()).unwrap();
    assert_eq!(lock_ver["packages"][1]["rev"], rev_120);
    assert_eq!(lock_ver["packages"][1]["tag"], "v1.2.0");

    // 3. --branch dev tracks branch and updates on `shiki update`
    shiki(root, &cache, &["new", "app_branch"], &[], true);
    let app_branch = root.join("app_branch");
    shiki(
        &app_branch,
        &cache,
        &["add", "math", "--git", &repo.url, "--branch", "dev"],
        &[],
        true,
    );
    fs::write(
        app_branch.join("src/main.shiki"),
        "import math\nfn main() effects { Console } { println(math.val()) }\n",
    )
    .unwrap();
    assert_eq!(
        shiki(&app_branch, &cache, &["run", "--locked"], &[], true).stdout,
        b"300\n"
    );
    let lock_b1: Value =
        serde_json::from_slice(&fs::read(app_branch.join("shiki.lock")).unwrap()).unwrap();
    assert_eq!(lock_b1["packages"][1]["rev"], rev_dev_1);

    // Push a second commit to dev; --locked stays pinned, `update` advances it
    repo.write_file("src/lib.shiki", "pub fn val() -> Int { 301 }\n");
    let rev_dev_2 = repo.commit_and_push("dev 2");
    assert_eq!(
        shiki(&app_branch, &cache, &["run", "--locked"], &[], true).stdout,
        b"300\n"
    );
    shiki(&app_branch, &cache, &["update"], &[], true);
    assert_eq!(
        shiki(&app_branch, &cache, &["run", "--locked"], &[], true).stdout,
        b"301\n"
    );
    let lock_b2: Value =
        serde_json::from_slice(&fs::read(app_branch.join("shiki.lock")).unwrap()).unwrap();
    assert_eq!(lock_b2["packages"][1]["rev"], rev_dev_2);

    // 4. --rev with abbreviated SHA expands to full 40-char commit hash in lockfile
    shiki(root, &cache, &["new", "app_rev"], &[], true);
    let app_rev = root.join("app_rev");
    let short_rev = &rev_200[..10];
    shiki(
        &app_rev,
        &cache,
        &["add", "math", "--git", &repo.url, "--rev", short_rev],
        &[],
        true,
    );
    fs::write(
        app_rev.join("src/main.shiki"),
        "import math\nfn main() effects { Console } { println(math.val()) }\n",
    )
    .unwrap();
    assert_eq!(
        shiki(&app_rev, &cache, &["run", "--locked"], &[], true).stdout,
        b"200\n"
    );
    let lock_rev: Value =
        serde_json::from_slice(&fs::read(app_rev.join("shiki.lock")).unwrap()).unwrap();
    assert_eq!(lock_rev["packages"][1]["rev"], rev_200);
}

#[test]
fn monorepo_subdir_and_in_repo_paths_work_and_block_escapes() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    let cache = root.join("cache");
    let mono = BareRepo::new(root, "monorepo");

    mono.write_file(
        "packages/core/shiki.toml",
        "[package]\nname = \"core\"\nversion = \"1.0.0\"\nedition = \"2026\"\n",
    );
    mono.write_file(
        "packages/core/src/lib.shiki",
        "pub fn base() -> Int { 21 }\n",
    );

    mono.write_file(
        "packages/math/shiki.toml",
        "[package]\nname = \"math\"\nversion = \"1.5.0\"\nedition = \"2026\"\n\n[dependencies]\ncore = { path = \"../core\" }\n",
    );
    mono.write_file(
        "packages/math/src/lib.shiki",
        "import core\npub fn answer() -> Int { core.base() * 2 }\n",
    );

    mono.write_file(
        "packages/evil/shiki.toml",
        "[package]\nname = \"evil\"\nversion = \"1.0.0\"\nedition = \"2026\"\n\n[dependencies]\nleak = { path = \"../../../outside\" }\n",
    );
    mono.write_file("packages/evil/src/lib.shiki", "pub fn bad() -> Int { 0 }\n");

    mono.commit_and_push("monorepo initial");
    mono.tag_annotated("packages/math/v1.5.0", "math release");
    mono.tag_annotated("v1.0.0", "repo release");

    shiki(root, &cache, &["new", "app"], &[], true);
    let app = root.join("app");
    shiki(
        &app,
        &cache,
        &[
            "add",
            "math",
            "--git",
            &mono.url,
            "--version",
            "^1.5",
            "--subdir",
            "packages/math",
        ],
        &[],
        true,
    );
    fs::write(
        app.join("src/main.shiki"),
        "import math\nfn main() effects { Console } { println(math.answer()) }\n",
    )
    .unwrap();
    assert_eq!(
        shiki(&app, &cache, &["run", "--offline"], &[], true).stdout,
        b"42\n"
    );
    let lock: Value = serde_json::from_slice(&fs::read(app.join("shiki.lock")).unwrap()).unwrap();
    assert_eq!(lock["packages"][1]["subdir"], "packages/math");
    assert_eq!(lock["packages"][2]["subdir"], "packages/core");
    assert_eq!(lock["packages"][1]["rev"], lock["packages"][2]["rev"]);

    // Escaping path dependency inside git package is rejected without touching shiki.toml
    let before = fs::read_to_string(app.join("shiki.toml")).unwrap();
    let fail = shiki(
        &app,
        &cache,
        &[
            "add",
            "evil",
            "--git",
            &mono.url,
            "--tag",
            "v1.0.0",
            "--subdir",
            "packages/evil",
        ],
        &[],
        false,
    );
    assert!(
        String::from_utf8_lossy(&fail.stderr).contains("escape repository root"),
        "{}",
        String::from_utf8_lossy(&fail.stderr)
    );
    assert_eq!(fs::read_to_string(app.join("shiki.toml")).unwrap(), before);
}

#[test]
fn transitive_git_deps_deduplicate_diamonds_allow_multi_major_and_reject_conflicts_and_cycles() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    let cache = root.join("cache");

    // Shared leaf package with v1.0.0, v1.2.0, v2.0.0
    let common = BareRepo::new(root, "common");
    common.write_file(
        "shiki.toml",
        "[package]\nname = \"common\"\nversion = \"1.0.0\"\nedition = \"2026\"\n",
    );
    common.write_file(
        "src/lib.shiki",
        "pub struct Token { pub n: Int }\npub fn tag_ver() -> Int { 10 }\n",
    );
    let c_100 = common.commit_and_push("v1.0.0");
    common.tag_annotated("v1.0.0", "1.0.0");

    common.write_file(
        "shiki.toml",
        "[package]\nname = \"common\"\nversion = \"1.2.0\"\nedition = \"2026\"\n",
    );
    common.write_file(
        "src/lib.shiki",
        "pub struct Token { pub n: Int }\npub fn tag_ver() -> Int { 12 }\n",
    );
    common.commit_and_push("v1.2.0");
    common.tag_annotated("v1.2.0", "1.2.0");

    common.write_file(
        "shiki.toml",
        "[package]\nname = \"common\"\nversion = \"2.0.0\"\nedition = \"2026\"\n",
    );
    common.write_file(
        "src/lib.shiki",
        "pub struct Token { pub n: Int }\npub fn tag_ver() -> Int { 20 }\n",
    );
    common.commit_and_push("v2.0.0");
    common.tag_annotated("v2.0.0", "2.0.0");

    // Diamond: left uses tag v1.0.0, right uses exact rev of v1.0.0 -> shared nominal type!
    let left = BareRepo::new(root, "left");
    left.write_file(
        "shiki.toml",
        &format!(
            "[package]\nname = \"left\"\nversion = \"1.0.0\"\nedition = \"2026\"\n\n[dependencies]\ncommon = {{ git = \"{}\", tag = \"v1.0.0\" }}\n",
            common.url
        ),
    );
    left.write_file(
        "src/lib.shiki",
        "import common\npub fn make() -> common.Token { common.Token { n: 21 } }\n",
    );
    left.commit_and_push("left v1");
    left.tag_annotated("v1.0.0", "left 1.0.0");

    let right = BareRepo::new(root, "right");
    right.write_file(
        "shiki.toml",
        &format!(
            "[package]\nname = \"right\"\nversion = \"1.0.0\"\nedition = \"2026\"\n\n[dependencies]\ncommon = {{ git = \"{}\", rev = \"{}\" }}\n",
            common.url, c_100
        ),
    );
    right.write_file(
        "src/lib.shiki",
        "import common\npub fn dbl(t: common.Token) -> Int { t.n * 2 }\n",
    );
    right.commit_and_push("right v1");
    right.tag_annotated("v1.0.0", "right 1.0.0");

    shiki(root, &cache, &["new", "diamond_app"], &[], true);
    let diamond_app = root.join("diamond_app");
    shiki(
        &diamond_app,
        &cache,
        &["add", "left", "--git", &left.url, "--tag", "v1.0.0"],
        &[],
        true,
    );
    shiki(
        &diamond_app,
        &cache,
        &["add", "right", "--git", &right.url, "--tag", "v1.0.0"],
        &[],
        true,
    );
    fs::write(
        diamond_app.join("src/main.shiki"),
        "import left\nimport right\nfn main() effects { Console } { println(right.dbl(left.make())) }\n",
    )
    .unwrap();
    assert_eq!(
        shiki(&diamond_app, &cache, &["run", "--locked"], &[], true).stdout,
        b"42\n"
    );

    // Multi-version coexistence: v1.2.0 and v2.0.0 of `common` coexist cleanly
    let user_v1 = BareRepo::new(root, "user_v1");
    user_v1.write_file(
        "shiki.toml",
        &format!(
            "[package]\nname = \"user_v1\"\nversion = \"1.0.0\"\nedition = \"2026\"\n\n[dependencies]\ncommon = {{ git = \"{}\", tag = \"v1.2.0\" }}\n",
            common.url
        ),
    );
    user_v1.write_file(
        "src/lib.shiki",
        "import common\npub fn v() -> Int { common.tag_ver() }\n",
    );
    user_v1.commit_and_push("user_v1");
    user_v1.tag_annotated("v1.0.0", "1.0.0");

    let user_v2 = BareRepo::new(root, "user_v2");
    user_v2.write_file(
        "shiki.toml",
        &format!(
            "[package]\nname = \"user_v2\"\nversion = \"1.0.0\"\nedition = \"2026\"\n\n[dependencies]\ncommon = {{ git = \"{}\", tag = \"v2.0.0\" }}\n",
            common.url
        ),
    );
    user_v2.write_file(
        "src/lib.shiki",
        "import common\npub fn v() -> Int { common.tag_ver() }\n",
    );
    user_v2.commit_and_push("user_v2");
    user_v2.tag_annotated("v1.0.0", "1.0.0");

    shiki(root, &cache, &["new", "multi_app"], &[], true);
    let multi_app = root.join("multi_app");
    shiki(
        &multi_app,
        &cache,
        &["add", "u1", "--git", &user_v1.url, "--tag", "v1.0.0"],
        &[],
        true,
    );
    shiki(
        &multi_app,
        &cache,
        &["add", "u2", "--git", &user_v2.url, "--tag", "v1.0.0"],
        &[],
        true,
    );
    fs::write(
        multi_app.join("src/main.shiki"),
        "import u1\nimport u2\nfn main() effects { Console } { println(u1.v() + u2.v()) }\n",
    )
    .unwrap();
    assert_eq!(
        shiki(&multi_app, &cache, &["run", "--locked"], &[], true).stdout,
        b"32\n"
    );

    // Same-major version conflict: `left` wants common@1.0.0, `user_v1` wants common@1.2.0 -> REJECTED!
    shiki(root, &cache, &["new", "conflict_app"], &[], true);
    let conflict_app = root.join("conflict_app");
    shiki(
        &conflict_app,
        &cache,
        &["add", "left", "--git", &left.url, "--tag", "v1.0.0"],
        &[],
        true,
    );
    let conflict_out = shiki(
        &conflict_app,
        &cache,
        &["add", "u1", "--git", &user_v1.url, "--tag", "v1.0.0"],
        &[],
        false,
    );
    assert!(
        String::from_utf8_lossy(&conflict_out.stderr).contains("conflicting versions"),
        "{}",
        String::from_utf8_lossy(&conflict_out.stderr)
    );

    // Cycle detection: cyc_a -> cyc_b -> cyc_a
    let cyc_a = BareRepo::new(root, "cyc_a");
    let cyc_b = BareRepo::new(root, "cyc_b");
    cyc_a.write_file(
        "shiki.toml",
        &format!(
            "[package]\nname = \"cyc_a\"\nversion = \"1.0.0\"\nedition = \"2026\"\n\n[dependencies]\nb = {{ git = \"{}\", branch = \"main\" }}\n",
            cyc_b.url
        ),
    );
    cyc_a.write_file("src/lib.shiki", "pub fn a() -> Int { 1 }\n");
    cyc_a.commit_and_push("cyc_a");

    cyc_b.write_file(
        "shiki.toml",
        &format!(
            "[package]\nname = \"cyc_b\"\nversion = \"1.0.0\"\nedition = \"2026\"\n\n[dependencies]\na = {{ git = \"{}\", branch = \"main\" }}\n",
            cyc_a.url
        ),
    );
    cyc_b.write_file("src/lib.shiki", "pub fn b() -> Int { 2 }\n");
    cyc_b.commit_and_push("cyc_b");

    shiki(root, &cache, &["new", "cycle_app"], &[], true);
    let cycle_app = root.join("cycle_app");
    let cyc_out = shiki(
        &cycle_app,
        &cache,
        &["add", "a", "--git", &cyc_a.url, "--branch", "main"],
        &[],
        false,
    );
    assert!(
        String::from_utf8_lossy(&cyc_out.stderr).contains("cyclic package dependency"),
        "{}",
        String::from_utf8_lossy(&cyc_out.stderr)
    );
}

/// #1163. `common` and `common.git` are one repository, whoever writes which.
#[test]
fn url_spellings_of_one_repository_share_a_package() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    let cache = root.join("cache");
    let common = BareRepo::new(root, "common");
    let manifest = |name: &str, dependency: &str| {
        format!(
            "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2026\"\n\n[dependencies]\n{dependency}"
        )
    };
    common.write_file("shiki.toml", &manifest("common", ""));
    common.write_file("src/lib.shiki", "pub struct Token { pub n: Int }\n");
    let first = common.commit_and_push("first");
    common.write_file(
        "src/lib.shiki",
        "pub struct Token { pub n: Int }\npub fn more() -> Int { 1 }\n",
    );
    let second = common.commit_and_push("second");

    let bare = common.url.strip_suffix(".git").unwrap();
    let user = |name: &str, url: &str, rev: &str, source: &str| {
        let repo = BareRepo::new(root, name);
        let dependency = format!("common = {{ git = \"{url}\", rev = \"{rev}\" }}\n");
        repo.write_file("shiki.toml", &manifest(name, &dependency));
        repo.write_file("src/lib.shiki", &format!("import common\n{source}\n"));
        repo.commit_and_push(name);
        repo.url
    };
    let left = user(
        "left",
        bare,
        &first,
        "pub fn make() -> common.Token { common.Token { n: 21 } }",
    );
    let double = "pub fn dbl(t: common.Token) -> Int { t.n * 2 }\npub fn two() -> Int { 2 }";
    let right = user("right", &format!("{}/", common.url), &first, double);
    let moved = user("moved", &common.url, &second, double);

    let app = |name: &str, other: &str, body: &str| {
        shiki(root, &cache, &["new", name], &[], true);
        let dir = root.join(name);
        let dependencies = format!(
            "left = {{ git = \"{left}\", branch = \"main\" }}\nother = {{ git = \"{other}\", branch = \"main\" }}\n"
        );
        fs::write(dir.join("shiki.toml"), manifest(name, &dependencies)).unwrap();
        fs::write(
            dir.join("src/main.shiki"),
            format!(
                "import left\nimport other\nfn main() effects {{ Console }} {{ println({body}) }}\n"
            ),
        )
        .unwrap();
        dir
    };
    let packages = |dir: &Path| -> Vec<Value> {
        let lock: Value =
            serde_json::from_slice(&fs::read(dir.join("shiki.lock")).unwrap()).unwrap();
        lock["packages"].as_array().unwrap().clone()
    };
    let commons = |dir: &Path| -> Vec<Value> {
        let all = packages(dir).into_iter();
        all.filter(|p| p["name"] == "common").collect()
    };

    // The value of one crosses into the other: both name the same type.
    let shared = app("shared", &right, "other.dbl(left.make())");
    shiki(&shared, &cache, &["lock"], &[], true);
    for mode in ["--locked", "--offline"] {
        let out = shiki(&shared, &cache, &["run", mode], &[], true);
        assert_eq!(out.stdout, b"42\n");
    }
    let locked = commons(&shared);
    assert_eq!(locked.len(), 1, "{locked:?}");
    // The lock keeps the URL as the first dependency wrote it.
    assert_eq!(locked[0]["git"], bare);

    // The lock may have another spelling than the first dependency that
    // reaches the package. It is not stale, and nothing rewrites it.
    let path = shared.join("shiki.lock");
    let written = fs::read_to_string(&path).unwrap();
    let respelled = |url: &str| {
        let edited = written.replace(&format!("\"{bare}\""), &format!("\"{url}\""));
        assert_ne!(edited, written);
        fs::write(&path, &edited).unwrap();
        edited
    };
    let edited = respelled(&common.url);
    let cold = root.join("cold");
    for (cache, mode) in [
        (&cold, &["run", "--locked"][..]),
        (&cold, &["run", "--offline"]),
        (&cache, &["run", "--locked", "--offline"]),
        (&cache, &["run"]),
        (&cache, &["check", "--locked"]),
    ] {
        let out = shiki(&shared, cache, mode, &[], true);
        if mode[0] == "run" {
            assert_eq!(out.stdout, b"42\n", "{mode:?}");
        }
        assert_eq!(fs::read_to_string(&path).unwrap(), edited, "{mode:?}");
    }
    // Another repository is not another spelling.
    respelled(&left);
    for mode in ["--locked", "--offline"] {
        shiki(&shared, &cache, &["run", mode], &[], false);
    }
    // A changed path dependency refreshes only its own entry.
    fs::write(&path, &edited).unwrap();
    shiki(root, &cache, &["new", "local", "--lib"], &[], true);
    let args = ["add", "local", "--path", "../local"];
    shiki(&shared, &cache, &args, &[], true);
    assert_eq!(commons(&shared)[0]["git"], common.url);
    let before = fs::read(&path).unwrap();
    fs::write(
        root.join("local/src/lib.shiki"),
        "pub fn n() -> Int { 1 }\n",
    )
    .unwrap();
    shiki(&shared, &cache, &["run"], &[], true);
    assert_ne!(fs::read(&path).unwrap(), before);
    assert_eq!(commons(&shared)[0]["git"], common.url);

    // Two commits of one version stay a conflict.
    let conflict = app("conflict", &moved, "other.dbl(left.make())");
    let out = shiki(&conflict, &cache, &["lock"], &[], false);
    let text = String::from_utf8_lossy(&out.stderr);
    assert!(text.contains("conflicting versions"), "{text}");
    assert!(!conflict.join("shiki.lock").exists());

    // Two majors live side by side, and mixing their types says so.
    common.write_file(
        "shiki.toml",
        &manifest("common", "").replace("0.1.0", "2.0.0"),
    );
    let major = common.commit_and_push("major");
    let newer = user("newer", &common.url, &major, double);
    let mixed = app("mixed", &newer, "other.dbl(left.make())");
    shiki(&mixed, &cache, &["lock"], &[], true);
    let out = shiki(&mixed, &cache, &["check"], &[], false);
    let text = String::from_utf8_lossy(&out.stderr);
    for (version, url, rev) in [("0.1.0", bare, &first), ("2.0.0", &common.url, &major)] {
        let origin = format!("common {version} ({url} at {})", &rev[..12]);
        assert!(text.contains(&origin), "{origin}: {text}");
    }
    assert!(
        text.contains("Token comes from different packages: "),
        "{text}"
    );

    // A lock from before holds the package once for each spelling. It is read
    // as it is, and the next `shiki lock` merges the two.
    let old = app("old", &right, "other.two() + left.make().n");
    shiki(&old, &cache, &["lock"], &[], true);
    let merged = fs::read(old.join("shiki.lock")).unwrap();
    let mut lock: Value = serde_json::from_slice(&merged).unwrap();
    let all = lock["packages"].as_array_mut().unwrap();
    let mut again = all.iter().find(|p| p["name"] == "common").unwrap().clone();
    again["git"] = Value::from(common.url.clone());
    let id = all.len();
    let other = all.iter_mut().find(|p| p["name"] == "right").unwrap();
    other["dependencies"]["common"] = Value::from(id);
    all.push(again);
    let split = serde_json::to_string_pretty(&lock).unwrap() + "\n";
    for mode in [&["run", "--locked"][..], &["run", "--offline"], &["run"]] {
        fs::write(old.join("shiki.lock"), &split).unwrap();
        assert_eq!(shiki(&old, &cache, mode, &[], true).stdout, b"23\n");
        assert_eq!(
            fs::read_to_string(old.join("shiki.lock")).unwrap(),
            split,
            "{mode:?}"
        );
    }
    shiki(&old, &cache, &["lock"], &[], true);
    assert_eq!(fs::read(old.join("shiki.lock")).unwrap(), merged);

    // A lock cannot pass another package off as the one that is shared.
    let forged = split.replace(&format!("\"common\": {id}"), "\"common\": 1");
    assert_ne!(forged, split);
    fs::write(old.join("shiki.lock"), forged).unwrap();
    shiki(&old, &cache, &["run", "--locked"], &[], false);
}

#[test]
fn retagged_release_and_cache_tampering_are_rejected_under_locked() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    let cache = root.join("cache");
    let repo = BareRepo::new(root, "pkg");

    repo.write_file(
        "shiki.toml",
        "[package]\nname = \"pkg\"\nversion = \"1.2.0\"\nedition = \"2026\"\n",
    );
    repo.write_file("src/lib.shiki", "pub fn f() -> Int { 42 }\n");
    let orig_commit = repo.commit_and_push("legit v1.2.0");
    repo.tag_annotated("v1.2.0", "legit 1.2.0");

    shiki(root, &cache, &["new", "app"], &[], true);
    let app = root.join("app");
    shiki(
        &app,
        &cache,
        &["add", "pkg", "--git", &repo.url, "--tag", "v1.2.0"],
        &[],
        true,
    );
    fs::write(
        app.join("src/main.shiki"),
        "import pkg\nfn main() effects { Console } { println(pkg.f()) }\n",
    )
    .unwrap();
    assert_eq!(
        shiki(&app, &cache, &["run", "--locked"], &[], true).stdout,
        b"42\n"
    );
    let original_lock = fs::read(app.join("shiki.lock")).unwrap();
    let lock_json: Value = serde_json::from_slice(&original_lock).unwrap();
    let sha = lock_json["packages"][1]["sha256"].as_str().unwrap();

    // Attacker creates tampered commit and force-moves tag v1.2.0!
    repo.write_file("src/lib.shiki", "pub fn f() -> Int { 999 }\n");
    let evil_commit = repo.commit_and_push("tampered commit");
    repo.force_move_tag("v1.2.0", &evil_commit);

    // 1. Warm cache: `--locked` STILL detects the force-moved tag immediately!
    let warm_fail = shiki(&app, &cache, &["check", "--locked"], &[], false);
    assert!(
        String::from_utf8_lossy(&warm_fail.stderr).contains("moved from"),
        "{}",
        String::from_utf8_lossy(&warm_fail.stderr)
    );

    // 2. Cold cache: `--locked` detects the force-moved tag immediately!
    fs::remove_dir_all(&cache).unwrap();
    let cold_fail = shiki(&app, &cache, &["check", "--locked"], &[], false);
    assert!(
        String::from_utf8_lossy(&cold_fail.stderr).contains("moved from"),
        "{}",
        String::from_utf8_lossy(&cold_fail.stderr)
    );

    // 3. `shiki lock` also rejects the force-moved immutable tag and preserves shiki.lock!
    let lock_fail = shiki(&app, &cache, &["lock"], &[], false);
    assert!(
        String::from_utf8_lossy(&lock_fail.stderr).contains("immutable git tag"),
        "{}",
        String::from_utf8_lossy(&lock_fail.stderr)
    );
    assert_eq!(fs::read(app.join("shiki.lock")).unwrap(), original_lock);

    // 4. Restore legitimate tag, warm cache, then tamper cached bundle file -> SHA-256 mismatch!
    repo.force_move_tag("v1.2.0", &orig_commit);
    assert_eq!(
        shiki(&app, &cache, &["run", "--locked"], &[], true).stdout,
        b"42\n"
    );
    let bundle_path = cache.join("git/bundles").join(format!("{sha}.json"));
    fs::write(&bundle_path, b"{}").unwrap();
    let tamper = shiki(&app, &cache, &["run", "--offline"], &[], false);
    assert!(
        String::from_utf8_lossy(&tamper.stderr).contains("SHA-256 mismatch"),
        "{}",
        String::from_utf8_lossy(&tamper.stderr)
    );
}

#[test]
fn offline_cache_hit_miss_and_coexistence_with_path_and_registry() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    let cache = root.join("cache");

    // Local path dep
    shiki(root, &cache, &["new", "local_lib", "--lib"], &[], true);
    fs::write(
        root.join("local_lib/src/lib.shiki"),
        "pub fn one() -> Int { 10 }\n",
    )
    .unwrap();

    // Registry dep
    shiki(root, &cache, &["new", "reg_lib", "--lib"], &[], true);
    fs::write(
        root.join("reg_lib/src/lib.shiki"),
        "pub fn two() -> Int { 20 }\n",
    )
    .unwrap();
    shiki(
        root,
        &cache,
        &["publish", "reg_lib", "--registry", "store"],
        &[],
        true,
    );

    // Git dep
    let git_repo = BareRepo::new(root, "git_lib");
    git_repo.write_file(
        "shiki.toml",
        "[package]\nname = \"git_lib\"\nversion = \"1.0.0\"\nedition = \"2026\"\n",
    );
    git_repo.write_file("src/lib.shiki", "pub fn three() -> Int { 12 }\n");
    git_repo.commit_and_push("v1.0.0");
    git_repo.tag_annotated("v1.0.0", "1.0.0");

    // App combines all three dependency sources
    shiki(root, &cache, &["new", "app"], &[], true);
    let app = root.join("app");
    shiki(
        &app,
        &cache,
        &["add", "local_lib", "--path", "../local_lib"],
        &[],
        true,
    );
    shiki(
        &app,
        &cache,
        &[
            "add",
            "reg_lib",
            "--version",
            "^0.1",
            "--registry",
            "../store",
        ],
        &[],
        true,
    );
    shiki(
        &app,
        &cache,
        &[
            "add",
            "git_lib",
            "--git",
            &git_repo.url,
            "--tag",
            "v1.0.0",
            "--registry",
            "../store",
        ],
        &[],
        true,
    );
    fs::write(
        app.join("src/main.shiki"),
        "import local_lib\nimport reg_lib\nimport git_lib\nfn main() effects { Console } { println(local_lib.one() + reg_lib.two() + git_lib.three()) }\n",
    )
    .unwrap();

    // Delete BOTH registry store AND bare git repository completely!
    fs::remove_dir_all(root.join("store")).unwrap();
    fs::remove_dir_all(&git_repo.bare).unwrap();

    // Offline cache hit succeeds with ZERO remote access
    assert_eq!(
        shiki(&app, &cache, &["run", "--offline"], &[], true).stdout,
        b"42\n"
    );
    shiki(&app, &cache, &["sbom", "--offline"], &[], true);

    // Offline cache miss fails closed cleanly
    let empty_cache = root.join("empty_cache");
    let miss = shiki(&app, &empty_cache, &["run", "--offline"], &[], false);
    assert!(
        String::from_utf8_lossy(&miss.stderr).contains("offline cache miss"),
        "{}",
        String::from_utf8_lossy(&miss.stderr)
    );
}

#[test]
fn token_never_leaks_into_manifest_lockfile_cache_or_error_logs() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    let cache = root.join("cache");
    let secret = "ghp_super_secret_shiki_token_987654321";

    let repo = BareRepo::new(root, "priv");
    repo.write_file(
        "shiki.toml",
        "[package]\nname = \"priv\"\nversion = \"1.0.0\"\nedition = \"2026\"\n",
    );
    repo.write_file("src/lib.shiki", "pub fn ok() -> Int { 7 }\n");
    repo.commit_and_push("v1.0.0");
    repo.tag_annotated("v1.0.0", "1.0.0");

    shiki(root, &cache, &["new", "app"], &[], true);
    let app = root.join("app");
    let add_out = shiki(
        &app,
        &cache,
        &["add", "priv", "--git", &repo.url, "--tag", "v1.0.0"],
        &[("GITHUB_TOKEN", secret)],
        true,
    );
    assert!(!String::from_utf8_lossy(&add_out.stdout).contains(secret));
    assert!(!String::from_utf8_lossy(&add_out.stderr).contains(secret));
    assert!(
        !fs::read_to_string(app.join("shiki.toml"))
            .unwrap()
            .contains(secret)
    );
    assert!(
        !fs::read_to_string(app.join("shiki.lock"))
            .unwrap()
            .contains(secret)
    );
    assert!(!walk_files_contain(&cache, secret));

    // Failing git resolution with GITHUB_TOKEN set must never leak the token
    let err_out = shiki(
        &app,
        &cache,
        &["add", "missing", "--git", &repo.url, "--tag", "v9.9.9"],
        &[("GITHUB_TOKEN", secret)],
        false,
    );
    assert!(!String::from_utf8_lossy(&err_out.stdout).contains(secret));
    assert!(!String::from_utf8_lossy(&err_out.stderr).contains(secret));

    // Embedded credentials in URL are rejected outright
    let cred_out = shiki(
        &app,
        &cache,
        &[
            "add",
            "badcred",
            "--git",
            &format!("https://user:{secret}@github.com/owner/repo"),
            "--tag",
            "v1.0.0",
        ],
        &[],
        false,
    );
    assert!(!String::from_utf8_lossy(&cred_out.stderr).contains(secret));
    assert!(
        !fs::read_to_string(app.join("shiki.toml"))
            .unwrap()
            .contains("badcred")
    );
}

#[test]
fn add_displays_effects_and_permissions_and_lock_warns_on_effect_increase() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    let cache = root.join("cache");

    // 1. Pure package
    let pure_repo = BareRepo::new(root, "pure_pkg");
    pure_repo.write_file(
        "shiki.toml",
        "[package]\nname = \"pure_pkg\"\nversion = \"1.0.0\"\nedition = \"2026\"\n",
    );
    pure_repo.write_file("src/lib.shiki", "pub fn inc(x: Int) -> Int { x + 1 }\n");
    pure_repo.commit_and_push("pure");
    pure_repo.tag_annotated("v1.0.0", "1.0.0");

    // 2. Transitive helper with Clock effect
    let clock_repo = BareRepo::new(root, "clock_dep");
    clock_repo.write_file(
        "shiki.toml",
        "[package]\nname = \"clock_dep\"\nversion = \"0.5.0\"\nedition = \"2026\"\n",
    );
    clock_repo.write_file("src/lib.shiki", "pub fn tick() effects { Clock } { }\n");
    clock_repo.commit_and_push("clock");
    clock_repo.tag_annotated("v0.5.0", "0.5.0");

    // 3. Package declaring Console + Network + FileSystem effects and [capabilities]
    let net_repo = BareRepo::new(root, "net_pkg");
    net_repo.write_file(
        "shiki.toml",
        &format!(
            "[package]\nname = \"net_pkg\"\nversion = \"1.0.0\"\nedition = \"2026\"\n\n[dependencies]\nclock_dep = {{ git = \"{}\", tag = \"v0.5.0\" }}\n\n[capabilities]\nconsole = true\nnetwork = [\"api.example.com\"]\nfilesystem = [\"read\"]\nprocess = []\n",
            clock_repo.url
        ),
    );
    net_repo.write_file(
        "src/lib.shiki",
        "import clock_dep\npub fn run_io() effects { Console, Network, FileSystem } { println(\"hi\") }\n",
    );
    net_repo.commit_and_push("net v1");

    shiki(root, &cache, &["new", "app"], &[], true);
    let app = root.join("app");

    // Pure package summary
    let pure_out = shiki(
        &app,
        &cache,
        &[
            "add",
            "pure_pkg",
            "--git",
            &pure_repo.url,
            "--tag",
            "v1.0.0",
        ],
        &[],
        true,
    );
    let pure_stdout = String::from_utf8_lossy(&pure_out.stdout);
    assert!(
        pure_stdout.contains("effects: none (pure)"),
        "{pure_stdout}"
    );
    assert!(pure_stdout.contains("permissions: none"), "{pure_stdout}");

    // Effectful + capabilities + transitive effects summary
    let net_out = shiki(
        &app,
        &cache,
        &["add", "net_pkg", "--git", &net_repo.url, "--branch", "main"],
        &[],
        true,
    );
    let net_stdout = String::from_utf8_lossy(&net_out.stdout);
    assert!(net_stdout.contains("Console"), "{net_stdout}");
    assert!(net_stdout.contains("FileSystem"), "{net_stdout}");
    assert!(net_stdout.contains("Network"), "{net_stdout}");
    assert!(net_stdout.contains("console=true"), "{net_stdout}");
    assert!(
        net_stdout.contains("network=[\"api.example.com\"]"),
        "{net_stdout}"
    );
    assert!(net_stdout.contains("filesystem=[\"read\"]"), "{net_stdout}");
    assert!(!net_stdout.contains("process="), "{net_stdout}");
    assert!(
        net_stdout.contains("transitive effects (clock_dep 0.5.0): Clock"),
        "{net_stdout}"
    );

    // Branch update adding Process effect triggers supply-chain warning on `shiki lock`
    net_repo.write_file(
        "src/lib.shiki",
        "import clock_dep\npub fn run_io() effects { Console, Network, FileSystem, Process } { println(\"hi\") }\n",
    );
    net_repo.commit_and_push("add Process effect");
    let lock_out = shiki(&app, &cache, &["lock"], &[], true);
    let lock_stderr = String::from_utf8_lossy(&lock_out.stderr);
    assert!(
        lock_stderr.contains("declares additional effects") && lock_stderr.contains("Process"),
        "{lock_stderr}"
    );
}

#[test]
fn rejects_symlinks_in_git_trees_and_invalid_selector_combinations() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    let cache = root.join("cache");

    shiki(root, &cache, &["new", "app"], &[], true);
    let app = root.join("app");
    let before = fs::read_to_string(app.join("shiki.toml")).unwrap();

    // Conflicting CLI selectors (--tag + --branch) fail without editing shiki.toml
    let bad_sel = shiki(
        &app,
        &cache,
        &[
            "add",
            "x",
            "--git",
            "github.com/owner/repo",
            "--tag",
            "v1.0.0",
            "--branch",
            "main",
        ],
        &[],
        false,
    );
    assert!(
        String::from_utf8_lossy(&bad_sel.stderr).contains("at most one"),
        "{}",
        String::from_utf8_lossy(&bad_sel.stderr)
    );
    assert_eq!(fs::read_to_string(app.join("shiki.toml")).unwrap(), before);

    // Symlink inside git tree is rejected
    #[cfg(unix)]
    {
        let sym_repo = BareRepo::new(root, "sym_pkg");
        sym_repo.write_file(
            "shiki.toml",
            "[package]\nname = \"sym_pkg\"\nversion = \"1.0.0\"\nedition = \"2026\"\n",
        );
        sym_repo.write_file("src/lib.shiki", "pub fn x() -> Int { 1 }\n");
        std::os::unix::fs::symlink("/etc/passwd", sym_repo.work.join("src/leak.shiki")).unwrap();
        sym_repo.commit_and_push("add symlink");
        sym_repo.tag_annotated("v1.0.0", "1.0.0");

        let sym_out = shiki(
            &app,
            &cache,
            &["add", "sym", "--git", &sym_repo.url, "--tag", "v1.0.0"],
            &[],
            false,
        );
        assert!(
            String::from_utf8_lossy(&sym_out.stderr).contains("only regular source files allowed"),
            "{}",
            String::from_utf8_lossy(&sym_out.stderr)
        );
        assert_eq!(fs::read_to_string(app.join("shiki.toml")).unwrap(), before);
    }
}

#[test]
fn version_pin_requires_tag_and_rename_cannot_bypass_immutable_tag_check() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    let cache = root.join("cache");
    let repo = BareRepo::new(root, "verpkg");

    repo.write_file(
        "shiki.toml",
        "[package]\nname = \"verpkg\"\nversion = \"1.2.0\"\nedition = \"2026\"\n",
    );
    repo.write_file("src/lib.shiki", "pub fn n() -> Int { 12 }\n");
    repo.commit_and_push("v1.2.0");
    repo.tag_annotated("v1.2.0", "1.2.0");

    shiki(root, &cache, &["new", "app"], &[], true);
    let app = root.join("app");
    shiki(
        &app,
        &cache,
        &["add", "verpkg", "--git", &repo.url, "--version", "^1.2"],
        &[],
        true,
    );
    let lock_path = app.join("shiki.lock");
    let original_lock = fs::read(&lock_path).unwrap();

    // P0#1: stripping `tag` from a `version` Git pin must NOT bypass `--locked` validation!
    let mut tampered: Value = serde_json::from_slice(&original_lock).unwrap();
    tampered["packages"][1]
        .as_object_mut()
        .unwrap()
        .remove("tag");
    fs::write(&lock_path, serde_json::to_vec_pretty(&tampered).unwrap()).unwrap();
    let missing_tag = shiki(&app, &cache, &["check", "--locked"], &[], false);
    assert!(
        String::from_utf8_lossy(&missing_tag.stderr).contains("missing or incompatible git pin"),
        "{}",
        String::from_utf8_lossy(&missing_tag.stderr)
    );

    // Restore original lock, then force-move v1.2.0 AND rename [package].name
    fs::write(&lock_path, &original_lock).unwrap();
    repo.write_file(
        "shiki.toml",
        "[package]\nname = \"verpkg_renamed\"\nversion = \"1.2.0\"\nedition = \"2026\"\n",
    );
    repo.write_file("src/lib.shiki", "pub fn n() -> Int { 999 }\n");
    let evil_rev = repo.commit_and_push("retag and rename");
    repo.force_move_tag("v1.2.0", &evil_rev);

    // P0#1: `--locked` detects the force-moved tag for `--version` deps too
    let moved = shiki(&app, &cache, &["check", "--locked"], &[], false);
    assert!(
        String::from_utf8_lossy(&moved.stderr).contains("moved from"),
        "{}",
        String::from_utf8_lossy(&moved.stderr)
    );

    // P0#2: `shiki lock` rejects the force-moved tag even when [package].name was changed!
    let rename_lock = shiki(&app, &cache, &["lock"], &[], false);
    assert!(
        String::from_utf8_lossy(&rename_lock.stderr).contains("immutable git tag 'v1.2.0' changed"),
        "{}",
        String::from_utf8_lossy(&rename_lock.stderr)
    );
    assert_eq!(fs::read(&lock_path).unwrap(), original_lock);
}

#[test]
fn git_env_isolation_and_ssh_option_injection_rejection() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    let cache = root.join("cache");
    let repo = BareRepo::new(root, "iso");

    repo.write_file(
        "shiki.toml",
        "[package]\nname = \"iso\"\nversion = \"1.0.0\"\nedition = \"2026\"\n",
    );
    repo.write_file("src/lib.shiki", "pub fn v() -> Int { 5 }\n");
    repo.commit_and_push("v1.0.0");
    repo.tag_annotated("v1.0.0", "1.0.0");

    shiki(root, &cache, &["new", "app"], &[], true);
    let app = root.join("app");

    // P0#3: poisoned GIT_DIR / GIT_WORK_TREE / GIT_INDEX_FILE must not interfere with shiki
    let poisoned = [
        ("GIT_DIR", "/nonexistent/poison-git-dir"),
        ("GIT_WORK_TREE", "/nonexistent/poison-work-tree"),
        ("GIT_INDEX_FILE", "/nonexistent/poison-index"),
    ];
    shiki(
        &app,
        &cache,
        &["add", "iso", "--git", &repo.url, "--tag", "v1.0.0"],
        &poisoned,
        true,
    );
    fs::write(
        app.join("src/main.shiki"),
        "import iso\nfn main() effects { Console } { println(iso.v()) }\n",
    )
    .unwrap();
    assert_eq!(
        shiki(&app, &cache, &["run", "--locked"], &poisoned, true).stdout,
        b"5\n"
    );

    // P0#3: SSH option injection in username or host is rejected before spawning git
    for bad in [
        "ssh://-oProxyCommand=id@github.com/owner/repo",
        "ssh://git@-oProxyCommand=id/owner/repo",
        "https://-evil.example/owner/repo",
    ] {
        let out = shiki(
            &app,
            &cache,
            &["add", "bad", "--git", bad, "--tag", "v1.0.0"],
            &[],
            false,
        );
        assert!(
            !String::from_utf8_lossy(&out.stderr).is_empty(),
            "expected error for {bad}"
        );
    }
}

#[test]
fn remote_git_cannot_pull_file_or_http_and_registry_cannot_publish_git_deps() {
    use sha2::{Digest, Sha256};

    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    let cache = root.join("cache");

    // P0#4a: `shiki publish` rejects packages with Git dependencies
    let repo = BareRepo::new(root, "dep");
    repo.write_file(
        "shiki.toml",
        "[package]\nname = \"dep\"\nversion = \"1.0.0\"\nedition = \"2026\"\n",
    );
    repo.write_file("src/lib.shiki", "pub fn x() -> Int { 1 }\n");
    repo.commit_and_push("v1");
    repo.tag_annotated("v1.0.0", "1.0.0");

    shiki(root, &cache, &["new", "publib", "--lib"], &[], true);
    let publib = root.join("publib");
    shiki(
        &publib,
        &cache,
        &["add", "dep", "--git", &repo.url, "--tag", "v1.0.0"],
        &[],
        true,
    );
    let pub_fail = shiki(
        root,
        &cache,
        &["publish", "publib", "--registry", "store"],
        &[],
        false,
    );
    assert!(
        String::from_utf8_lossy(&pub_fail.stderr)
            .contains("registry packages cannot contain path or git dependencies"),
        "{}",
        String::from_utf8_lossy(&pub_fail.stderr)
    );

    // P0#4b: Remote https:// Git package attempting to depend on file:// or http://127.0.0.1
    // is rejected fail-closed (exercised offline via pre-cached bundle + lock).
    for (case, bad_child_url) in [
        ("file_dep", repo.url.as_str()),
        ("http_dep", "http://127.0.0.1:18080/owner/repo"),
    ] {
        let app_name = format!("app_{case}");
        shiki(root, &cache, &["new", &app_name], &[], true);
        let app = root.join(&app_name);
        let remote_url = "https://github.com/example/remote-pkg";
        let remote_rev = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let child_rev = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

        let app_manifest = format!(
            "[package]\nname = \"{app_name}\"\nversion = \"0.1.0\"\nedition = \"2026\"\n\n[dependencies]\nrem = {{ git = \"{remote_url}\", tag = \"v1.0.0\" }}\n"
        );
        fs::write(app.join("shiki.toml"), &app_manifest).unwrap();
        let app_sha = format!("{:x}", Sha256::digest(app_manifest.as_bytes()));

        let remote_manifest = format!(
            "[package]\nname = \"remote-pkg\"\nversion = \"1.0.0\"\nedition = \"2026\"\n\n[dependencies]\nleak = {{ git = \"{bad_child_url}\", tag = \"v1.0.0\" }}\n"
        );
        let remote_bundle = serde_json::json!({
            "manifest": remote_manifest,
            "sources": { "lib.shiki": "pub fn f() -> Int { 1 }\n" }
        });
        let remote_bytes = serde_json::to_vec(&remote_bundle).unwrap();
        let remote_sha = format!("{:x}", Sha256::digest(&remote_bytes));
        let bundles_dir = cache.join("git/bundles");
        fs::create_dir_all(&bundles_dir).unwrap();
        fs::write(
            bundles_dir.join(format!("{remote_sha}.json")),
            &remote_bytes,
        )
        .unwrap();

        let lock = serde_json::json!({
            "schemaVersion": 1,
            "abiVersion": 4,
            "packages": [
                {
                    "name": app_name,
                    "version": "0.1.0",
                    "source": "root",
                    "sha256": app_sha,
                    "license": null,
                    "effects": [],
                    "dependencies": { "rem": 1 }
                },
                {
                    "name": "remote-pkg",
                    "version": "1.0.0",
                    "source": "git",
                    "sha256": remote_sha,
                    "git": remote_url,
                    "rev": remote_rev,
                    "tag": "v1.0.0",
                    "license": null,
                    "effects": [],
                    "dependencies": { "leak": 2 }
                },
                {
                    "name": "dep",
                    "version": "1.0.0",
                    "source": "git",
                    "sha256": "0000000000000000000000000000000000000000000000000000000000000000",
                    "git": bad_child_url,
                    "rev": child_rev,
                    "tag": "v1.0.0",
                    "license": null,
                    "effects": [],
                    "dependencies": {}
                }
            ]
        });
        fs::write(
            app.join("shiki.lock"),
            serde_json::to_vec_pretty(&lock).unwrap(),
        )
        .unwrap();

        let fail = shiki(&app, &cache, &["check", "--offline"], &[], false);
        assert!(
            String::from_utf8_lossy(&fail.stderr)
                .contains("remote git package cannot depend on local or plain HTTP git URL"),
            "{case}: {}",
            String::from_utf8_lossy(&fail.stderr)
        );
    }
}

#[test]
fn add_sanitizes_ansi_escapes_and_prints_numeric_capabilities() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    let cache = root.join("cache");
    let repo = BareRepo::new(root, "ansi_pkg");

    repo.write_file(
        "shiki.toml",
        "[package]\nname = \"ansi_pkg\"\nversion = \"1.0.0\"\nedition = \"2026\"\n\n[capabilities]\nmax_retries = 3\nnetwork = [\"\\u001b[31mspoof\\u001b[0m\\r\\nfake\"]\n",
    );
    repo.write_file("src/lib.shiki", "pub fn f() -> Int { 1 }\n");
    repo.commit_and_push("ansi");
    repo.tag_annotated("v1.0.0", "1.0.0");

    shiki(root, &cache, &["new", "app"], &[], true);
    let app = root.join("app");
    let out = shiki(
        &app,
        &cache,
        &["add", "ansi_pkg", "--git", &repo.url, "--tag", "v1.0.0"],
        &[],
        true,
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("max_retries=3"), "{stdout}");
    assert!(
        !stdout.contains('\x1b'),
        "raw ESC leaked to stdout: {stdout:?}"
    );
    assert!(
        !stdout.contains('\r'),
        "raw CR leaked to stdout: {stdout:?}"
    );
    assert!(
        stdout.contains("\\u{1b}"),
        "escaped ESC missing: {stdout:?}"
    );
}

#[test]
fn multi_tag_diamond_works_locked_and_detects_either_moved_tag() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    let cache = root.join("cache");

    // One commit tagged with TWO distinct tags: v1.0.0 and release-2026
    let common = BareRepo::new(root, "common");
    common.write_file(
        "shiki.toml",
        "[package]\nname = \"common\"\nversion = \"1.0.0\"\nedition = \"2026\"\n",
    );
    common.write_file("src/lib.shiki", "pub struct Boxed { pub n: Int }\n");
    common.commit_and_push("v1");
    common.tag_annotated("v1.0.0", "1.0.0");
    common.tag_annotated("release-2026", "release");

    let left = BareRepo::new(root, "left");
    left.write_file(
        "shiki.toml",
        &format!(
            "[package]\nname = \"left\"\nversion = \"1.0.0\"\nedition = \"2026\"\n\n[dependencies]\ncommon = {{ git = \"{}\", tag = \"v1.0.0\" }}\n",
            common.url
        ),
    );
    left.write_file(
        "src/lib.shiki",
        "import common\npub fn make() -> common.Boxed { common.Boxed { n: 21 } }\n",
    );
    left.commit_and_push("left");
    left.tag_annotated("v1.0.0", "1.0.0");

    let right = BareRepo::new(root, "right");
    right.write_file(
        "shiki.toml",
        &format!(
            "[package]\nname = \"right\"\nversion = \"1.0.0\"\nedition = \"2026\"\n\n[dependencies]\ncommon = {{ git = \"{}\", tag = \"release-2026\" }}\n",
            common.url
        ),
    );
    right.write_file(
        "src/lib.shiki",
        "import common\npub fn read(b: common.Boxed) -> Int { b.n * 2 }\n",
    );
    right.commit_and_push("right");
    right.tag_annotated("v1.0.0", "1.0.0");

    shiki(root, &cache, &["new", "app"], &[], true);
    let app = root.join("app");
    shiki(
        &app,
        &cache,
        &["add", "left", "--git", &left.url, "--tag", "v1.0.0"],
        &[],
        true,
    );
    shiki(
        &app,
        &cache,
        &["add", "right", "--git", &right.url, "--tag", "v1.0.0"],
        &[],
        true,
    );
    fs::write(
        app.join("src/main.shiki"),
        "import left\nimport right\nfn main() effects { Console } { println(right.read(left.make())) }\n",
    )
    .unwrap();

    // P2#9: Both `--locked` and `--offline` succeed with multi-tag diamond!
    assert_eq!(
        shiki(&app, &cache, &["run", "--locked"], &[], true).stdout,
        b"42\n"
    );
    assert_eq!(
        shiki(&app, &cache, &["run", "--offline"], &[], true).stdout,
        b"42\n"
    );

    // Moving the secondary tag `release-2026` is immediately caught under `--locked`!
    common.write_file(
        "src/lib.shiki",
        "pub struct Boxed { pub n: Int }\n// moved\n",
    );
    let moved_rev = common.commit_and_push("moved");
    common.force_move_tag("release-2026", &moved_rev);
    let fail = shiki(&app, &cache, &["check", "--locked"], &[], false);
    assert!(
        String::from_utf8_lossy(&fail.stderr).contains("moved from"),
        "{}",
        String::from_utf8_lossy(&fail.stderr)
    );
}

#[test]
fn add_git_preserves_existing_locked_git_pins_and_handles_concurrent_fetches() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    let cache = root.join("cache");

    let repo_a = BareRepo::new(root, "repo_a");
    repo_a.write_file(
        "shiki.toml",
        "[package]\nname = \"repo_a\"\nversion = \"1.0.0\"\nedition = \"2026\"\n",
    );
    repo_a.write_file("src/lib.shiki", "pub fn a() -> Int { 10 }\n");
    let rev_a1 = repo_a.commit_and_push("a1");

    let repo_b = BareRepo::new(root, "repo_b");
    repo_b.write_file(
        "shiki.toml",
        "[package]\nname = \"repo_b\"\nversion = \"1.0.0\"\nedition = \"2026\"\n",
    );
    repo_b.write_file("src/lib.shiki", "pub fn b() -> Int { 32 }\n");
    let rev_b1 = repo_b.commit_and_push("b1");
    repo_b.tag_annotated("v1.0.0", "1.0.0");

    // Lock `repo_a` on branch `main` at `rev_a1`
    shiki(root, &cache, &["new", "app"], &[], true);
    let app = root.join("app");
    shiki(
        &app,
        &cache,
        &["add", "a", "--git", &repo_a.url, "--branch", "main"],
        &[],
        true,
    );

    // Advance `repo_a` on `main` to `rev_a2`
    repo_a.write_file("src/lib.shiki", "pub fn a() -> Int { 999 }\n");
    let _rev_a2 = repo_a.commit_and_push("a2");

    // P2#10: adding `b` must preserve `a`'s locked commit `rev_a1` (no silent upgrade!)
    shiki(
        &app,
        &cache,
        &["add", "b", "--git", &repo_b.url, "--tag", "v1.0.0"],
        &[],
        true,
    );
    let lock: Value = serde_json::from_slice(&fs::read(app.join("shiki.lock")).unwrap()).unwrap();
    let a_pin = lock["packages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == "repo_a")
        .unwrap();
    assert_eq!(a_pin["rev"], rev_a1);

    // P2#10 offline: adding another dep by cached rev works `--offline` with locked `a` & `b`
    shiki(
        &app,
        &cache,
        &[
            "add",
            "b_rev",
            "--git",
            &repo_b.url,
            "--rev",
            &rev_b1,
            "--offline",
        ],
        &[],
        true,
    );

    // P2#11: concurrent `shiki lock` sharing a cold bare mirror cache both succeed cleanly
    let shared_cache = root.join("shared_cache");
    shiki(root, &shared_cache, &["new", "c1"], &[], true);
    shiki(root, &shared_cache, &["new", "c2"], &[], true);
    for name in ["c1", "c2"] {
        fs::write(
            root.join(name).join("shiki.toml"),
            format!(
                "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2026\"\n\n[dependencies]\nb = {{ git = \"{}\", tag = \"v1.0.0\" }}\n",
                repo_b.url
            ),
        )
        .unwrap();
    }
    let d1 = root.join("c1");
    let d2 = root.join("c2");
    let sc1 = shared_cache.clone();
    let sc2 = shared_cache.clone();
    let h1 = std::thread::spawn(move || shiki(&d1, &sc1, &["lock"], &[], true));
    let h2 = std::thread::spawn(move || shiki(&d2, &sc2, &["lock"], &[], true));
    h1.join().unwrap();
    h2.join().unwrap();
}
