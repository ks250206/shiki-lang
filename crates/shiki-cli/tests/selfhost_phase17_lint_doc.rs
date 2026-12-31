//! Phase 17.1e end-to-end regression suite for Stage 2 `shiki lint` and
//! `shiki doc` (ADR 0407, #733):
//! - Single Stage 2-backed distribution CLI runs `shiki fmt --check`,
//!   `shiki lint` (all rules `W001`–`W012`, `--fix`, `// shiki-allow`,
//!   `[lint]` severity), and `shiki doc` (Markdown & JSON) cleanly on a
//!   Phase 17 library package (`affine struct ... invariant`, `local` borrow,
//!   `const N: Nat`, generic traits, `dyn Generic[Int]`, `pub effect`,
//!   `pub import`, `f"..."`, array spread).
//! - Explicit negative regression tests proving `shiki lint --fix` refuses
//!   to corrupt synthetic/macro-expanded/transformed spans while safely
//!   fixing exact authored spans in the same file.
//! - Stage 0-only fail-closed `SHK-B002` enforcement on Phase 17 packages for
//!   both `shiki lint` and `shiki doc`.
//! - Edition 2026 backward compatibility and workspace `--workspace` coverage.
#![cfg(not(target_family = "wasm"))]

use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

fn stage2_bin() -> Option<Option<PathBuf>> {
    let found = if cfg!(shiki_embedded_stage2) {
        Some(None)
    } else {
        std::env::var_os("SHIKI_TEST_STAGE2")
            .or_else(|| std::env::var_os("SHIKI_STAGE2_BIN"))
            .map(|s| Some(fs::canonicalize(s).expect("Stage 2 binary path")))
    };
    if found.is_none() && std::env::var_os("SHIKI_REQUIRE_STAGE2_TESTS").is_some() {
        panic!("SHIKI_REQUIRE_STAGE2_TESTS is set but no Stage 2 binary is configured");
    }
    found
}

fn shiki_cmd(dir: &Path, stage2: Option<&Path>) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_shiki"));
    cmd.current_dir(dir)
        .env("SHIKI_CACHE_DIR", dir.join("cache"));
    for name in [
        "SHIKI_NO_CACHE",
        "SHIKI_FRONTEND",
        "SHIKI_PIPELINE",
        "SHIKI_PIPELINE_TRACE",
        "SHIKI_STAGE2_BIN",
        "SHIKI_TEST_EMITTER",
        "SHIKI_STAGE2_HANDOFF",
        "SHIKI_STAGE2_OFFLINE",
        "SHIKI_STAGE2_REGISTRY",
        "SHIKI_TEST_FORCE_LEGACY_FALLBACK",
        "SHIKI_REGISTRY",
    ] {
        cmd.env_remove(name);
    }
    if let Some(bin) = stage2 {
        cmd.env("SHIKI_STAGE2_BIN", bin);
    }
    cmd
}

fn run_stage2(dir: &Path, stage: &Option<PathBuf>, args: &[&str]) -> Output {
    shiki_cmd(dir, stage.as_deref())
        .args(args)
        .output()
        .unwrap()
}

fn run_stage0(dir: &Path, args: &[&str]) -> Output {
    let mut cmd = shiki_cmd(dir, None);
    cmd.env("SHIKI_FRONTEND", "stage0").args(args);
    cmd.output().unwrap()
}

fn write_pkg(root: &Path, manifest: &str, files: &[(&str, &str)]) {
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(root.join("shiki.toml"), manifest).unwrap();
    for (rel, body) in files {
        let dest = root.join("src").join(rel);
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(dest, body).unwrap();
    }
}

const PHASE17_SESSION_MOD: &str = r#"module session

/// An affine session with a checked invariant.
pub affine struct Session {
  pub id: Int,
  secret: Int,
  invariant id > 0,
}

/// Borrow a session without moving it.
pub fn peek(local s: Session) -> Int
  ensures result > 0
{
  s.id
}

/// Close and consume a session.
pub fn close(s: Session) -> Int {
  s.id + s.secret
}
"#;

const PHASE17_TRAITS_MOD: &str = r#"module traits

/// Base generic trait.
pub trait Base[T] {
  fn base(self: Self, v: T) -> T
}

/// Generic display trait.
pub trait Show[T] {
  fn show(self: Self) -> T
}

/// Boxed integer implementing Base[Int] and Show[Int].
pub struct Boxed {
  pub n: Int,
}

impl Base[Int] for Boxed {
  fn base(self: Self, v: Int) -> Int {
    self.n + v
  }
}

impl Show[Int] for Boxed {
  fn show(self: Self) -> Int {
    self.n
  }
}

/// Format a boxed value with string interpolation and array spread.
pub fn render_boxed(b: Boxed) -> String effects { Console } {
  let items = [1, ..[2, 3]]
  let label = f"val={b.base(items.len())}:{b.show()}"
  println(label)
  label
}
"#;

const PHASE17_LIB_MOD: &str = r#"module lib

pub import session.{Session}
pub import traits.{Show}
import traits.{Boxed, render_boxed}

/// Audit logging effect.
pub effect Audit(tag: String) -> Unit

/// Return the vector unchanged.
pub fn vec_id[const N: Nat](v: Vector[Int, N]) -> Vector[Int, N] {
  v
}

/// Render and log via Console.
pub fn render(n: Int) -> String effects { Console } {
  render_boxed(Boxed { n })
}
"#;

#[test]
fn phase17_library_package_end_to_end_fmt_lint_and_doc() {
    let Some(stage) = stage2_bin() else {
        eprintln!("skipping Stage 2 Phase 17 lint/doc e2e test (no Stage 2 binary)");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let pkg = dir.path().join("p17lib");
    write_pkg(
        &pkg,
        "[package]\nname = \"p17lib\"\nversion = \"0.1.0\"\nedition = \"2026\"\n",
        &[
            ("lib.shiki", PHASE17_LIB_MOD),
            ("session.shiki", PHASE17_SESSION_MOD),
            ("traits.shiki", PHASE17_TRAITS_MOD),
        ],
    );

    // Canonicalize formatting first so `fmt --check` and `lint` agree across formatter versions.
    let fmt_write = run_stage2(&pkg, &stage, &["fmt", "."]);
    assert!(
        fmt_write.status.success(),
        "shiki fmt failed:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&fmt_write.stdout),
        String::from_utf8_lossy(&fmt_write.stderr)
    );

    // 1. `shiki fmt --check` passes cleanly on Phase 17 library package.
    let fmt_check = run_stage2(&pkg, &stage, &["fmt", "--check", "."]);
    assert!(
        fmt_check.status.success(),
        "shiki fmt --check failed:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&fmt_check.stdout),
        String::from_utf8_lossy(&fmt_check.stderr)
    );

    // 2. `shiki lint` passes cleanly with 0 warnings (no SHK-B001 rejection).
    let lint_out = run_stage2(&pkg, &stage, &["lint", "--format", "json", "."]);
    assert!(
        lint_out.status.success(),
        "shiki lint failed:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&lint_out.stdout),
        String::from_utf8_lossy(&lint_out.stderr)
    );
    let lint_json: Value = serde_json::from_slice(&lint_out.stdout).unwrap();
    let files = lint_json["files"].as_array().unwrap();
    assert_eq!(files.len(), 3, "{lint_json}");
    for f in files {
        assert_eq!(
            f["diagnostics"].as_array().unwrap().len(),
            0,
            "unexpected lint diagnostics in {f}"
        );
    }

    // 3. `shiki doc --format json` extracts Phase 17 public items, invariants, contracts, effects, traits, and re-exports.
    let doc_json_out = run_stage2(&pkg, &stage, &["doc", "--format", "json", "."]);
    assert!(
        doc_json_out.status.success(),
        "shiki doc --format json failed:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&doc_json_out.stdout),
        String::from_utf8_lossy(&doc_json_out.stderr)
    );
    let doc_json: Value = serde_json::from_slice(&doc_json_out.stdout).unwrap();
    assert_eq!(doc_json["schemaVersion"], 1);

    let types = doc_json["types"].as_array().unwrap();
    let session_ty = types
        .iter()
        .find(|t| t["name"] == "session.Session")
        .unwrap_or_else(|| panic!("missing session.Session in {doc_json}"));
    assert_eq!(session_ty["kind"], "struct");
    assert_eq!(
        session_ty["documentation"],
        "An affine session with a checked invariant."
    );
    assert!(
        session_ty["signature"]
            .as_str()
            .unwrap()
            .contains("/* private fields */"),
        "{session_ty}"
    );
    assert!(
        !session_ty["signature"].as_str().unwrap().contains("secret"),
        "private field leaked into doc signature: {session_ty}"
    );
    assert_eq!(
        session_ty["invariants"],
        serde_json::json!(["id > 0"]),
        "{session_ty}"
    );

    let show_ty = types
        .iter()
        .find(|t| t["name"] == "traits.Show")
        .unwrap_or_else(|| panic!("missing traits.Show generic trait in {doc_json}"));
    assert_eq!(show_ty["kind"], "trait");
    assert_eq!(show_ty["documentation"], "Generic display trait.");

    let audit_ty = types
        .iter()
        .find(|t| t["name"] == "lib.Audit")
        .unwrap_or_else(|| panic!("missing lib.Audit effect in {doc_json}"));
    assert_eq!(audit_ty["kind"], "effect");

    let funcs = doc_json["functions"].as_array().unwrap();
    let peek_fn = funcs
        .iter()
        .find(|f| f["name"] == "session.peek")
        .unwrap_or_else(|| panic!("missing session.peek in {doc_json}"));
    assert_eq!(peek_fn["status"], "typed");
    assert_eq!(peek_fn["ensures"], serde_json::json!(["result > 0"]));
    assert!(
        peek_fn["signature"]
            .as_str()
            .unwrap()
            .contains("local s: Session"),
        "{peek_fn}"
    );

    let vec_id_fn = funcs
        .iter()
        .find(|f| f["name"] == "lib.vec_id")
        .unwrap_or_else(|| panic!("missing lib.vec_id in {doc_json}"));
    assert!(
        vec_id_fn["signature"]
            .as_str()
            .unwrap()
            .contains("const N: Nat"),
        "{vec_id_fn}"
    );

    let render_fn = funcs
        .iter()
        .find(|f| f["name"] == "lib.render")
        .unwrap_or_else(|| panic!("missing lib.render in {doc_json}"));
    assert_eq!(render_fn["effects"], serde_json::json!(["Console"]));

    let reexports = doc_json["reexports"].as_array().unwrap();
    assert!(
        reexports
            .iter()
            .any(|r| r["name"] == "lib.Session" && r["declaredIn"] == "session"),
        "expected lib.Session re-export: {reexports:?}"
    );
    assert!(
        reexports
            .iter()
            .any(|r| r["name"] == "lib.Show" && r["declaredIn"] == "traits"),
        "expected lib.Show re-export: {reexports:?}"
    );

    // 4. `shiki doc` Markdown output covers modules, invariants, contracts, traits, effects, and re-exports.
    let doc_md_out = run_stage2(&pkg, &stage, &["doc", "."]);
    assert!(
        doc_md_out.status.success(),
        "shiki doc Markdown failed:\nstderr={}",
        String::from_utf8_lossy(&doc_md_out.stderr)
    );
    let md = String::from_utf8(doc_md_out.stdout).unwrap();
    for needle in [
        "# Shiki API",
        "# Module `lib`",
        "# Module `session`",
        "# Module `traits`",
        "## `session.Session`",
        "Invariant  `id > 0`",
        "## `session.peek`",
        "Status  `typed`",
        "## `traits.Show`",
        "## `lib.vec_id`",
        "## `lib.Audit`",
        "Re-exported from `session`.",
    ] {
        assert!(md.contains(needle), "missing {needle:?} in Markdown:\n{md}");
    }
    assert!(
        !md.contains("secret: Int"),
        "private field leaked into Markdown:\n{md}"
    );

    // 5. Generic supertrait + `dyn Generic[Int]` also passes Stage 2 `shiki lint` and `shiki doc`.
    let dyn_file = dir.path().join("dyn_generic.shiki");
    fs::write(
        &dyn_file,
        "/// Base generic trait.\npub trait Base[T] {\n  fn base(self: Self, v: T) -> T\n}\n\n/// Generic subtrait.\npub trait Show[T]: Base[T] {\n  fn show(self: Self) -> T\n}\n\npub struct Boxed {\n  pub n: Int,\n}\n\nimpl Base[Int] for Boxed {\n  fn base(self: Self, v: Int) -> Int {\n    self.n + v\n  }\n}\n\nimpl Show[Int] for Boxed {\n  fn show(self: Self) -> Int {\n    self.n\n  }\n}\n\npub fn use_dyn(s: dyn Show[Int]) -> Int {\n  let b: dyn Base[Int] = s\n  b.base(1)\n}\n",
    )
    .unwrap();
    let dyn_lint = run_stage2(dir.path(), &stage, &["lint", dyn_file.to_str().unwrap()]);
    assert!(
        dyn_lint.status.success(),
        "shiki lint failed on dyn Generic[Int]:\n{}",
        String::from_utf8_lossy(&dyn_lint.stderr)
    );
    let dyn_doc = run_stage2(
        dir.path(),
        &stage,
        &["doc", "--format", "json", dyn_file.to_str().unwrap()],
    );
    assert!(
        dyn_doc.status.success(),
        "shiki doc failed on dyn Generic[Int]:\n{}",
        String::from_utf8_lossy(&dyn_doc.stderr)
    );
    let dyn_doc_json: Value = serde_json::from_slice(&dyn_doc.stdout).unwrap();
    let dyn_types = dyn_doc_json["types"].as_array().unwrap();
    assert!(
        dyn_types
            .iter()
            .any(|t| t["name"] == "Show" && t["kind"] == "trait"),
        "expected Show trait in dyn Generic[Int] doc: {dyn_doc_json}"
    );
    let use_dyn_fn = dyn_doc_json["functions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["name"] == "use_dyn")
        .unwrap();
    assert!(
        use_dyn_fn["type"]
            .as_str()
            .unwrap()
            .contains("dyn Show[Int]")
            && !use_dyn_fn["type"]
                .as_str()
                .unwrap()
                .contains("ShikiObjectInstance"),
        "expected restored dyn Show[Int] type in doc JSON: {use_dyn_fn}"
    );
}

#[test]
fn stage2_lint_all_rules_suppression_config_and_valid_fix() {
    let Some(stage) = stage2_bin() else {
        eprintln!("skipping Stage 2 lint rules test (no Stage 2 binary)");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let pkg = dir.path().join("rules_pkg");
    write_pkg(
        &pkg,
        "[package]\nname = \"rules_pkg\"\nversion = \"0.1.0\"\nedition = \"2026\"\n\n[lint]\nSHK-W002 = \"allow\"\nunused_mut = \"warn\"\nunused_result = \"deny\"\n",
        &[(
            "main.shiki",
            r#"import std.math

affine struct Handle {
  id: Int,
  invariant id > 0,
}

fn dead_private() -> Int {
  1
}

fn make_res(n: Int) -> Result[Int, String] {
  Ok(n)
}

// shiki-allow SHK-W001 kept for ABI stability
pub fn allowed_param(local h: Handle, kept: Int) -> Int {
  h.id
}

pub fn check_rules(x: Int, unused_p: Int) -> Int {
  let unused_v = 10
  let mut never_mut = 20
  let _ = never_mut
  let msg = f"x={x}"
  let _ = msg
  make_res(1)
  // shiki-allow SHK-W011 intentionally discarded
  make_res(2)
  return x
  let dead = 3
  dead
}

pub fn match_u8(v: U8) -> Int {
  match v {
    0..=255 => 1,
    _ => 2,
  }
}

pub fn bad_groups(xs: Array[(Int, Int)]) -> Map[Int, Array[(Int, Int)]] {
  xs.iter().group_by_key(fn(p: (Int, Int)) { p.0 }).iter().to_map()
}

fn main() {
  let _ = check_rules(1, 2)
  let _ = match_u8(1)
  let _ = bad_groups([(1, 2)])
}
// shiki-allow SHK-W003
"#,
        )],
    );

    let out = run_stage2(&pkg, &stage, &["lint", "--format", "json", "."]);
    assert!(
        !out.status.success(),
        "expected lint failure on unsuppressed warnings"
    );
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    let file_rep = &report["files"][0];
    let diags = file_rep["diagnostics"].as_array().unwrap();
    let codes: Vec<&str> = diags.iter().map(|d| d["code"].as_str().unwrap()).collect();
    for expected in [
        "SHK-W001", "SHK-W003", "SHK-W004", "SHK-W005", "SHK-W006", "SHK-W007", "SHK-W008",
        "SHK-W009", "SHK-W010", "SHK-W011",
    ] {
        assert!(
            codes.contains(&expected),
            "expected {expected} in Stage 2 lint diagnostics, got: {report}"
        );
    }
    // Check [lint] severities: SHK-W004 -> warning, SHK-W011 -> error
    assert!(
        diags
            .iter()
            .any(|d| d["code"] == "SHK-W004" && d["severity"] == "warning"),
        "{diags:?}"
    );
    assert!(
        diags
            .iter()
            .any(|d| d["code"] == "SHK-W011" && d["severity"] == "error"),
        "{diags:?}"
    );
    // Check `// shiki-allow` suppressions (both function-anchored SHK-W001 and statement SHK-W011)
    let supp = file_rep["suppressed"].as_array().unwrap();
    assert!(
        supp.iter()
            .any(|s| s["code"] == "SHK-W001" && s["reason"] == "kept for ABI stability"),
        "expected suppressed SHK-W001 via anchor: {supp:?}"
    );
    assert!(
        supp.iter()
            .any(|s| s["code"] == "SHK-W011" && s["reason"] == "intentionally discarded"),
        "expected suppressed SHK-W011: {supp:?}"
    );

    // Valid `--fix` on a Phase 17 file with exact authored spans + multibyte UTF-8 + `dyn Show[Int]`.
    let fix_pkg = dir.path().join("fix_pkg");
    write_pkg(
        &fix_pkg,
        "[package]\nname = \"fix_pkg\"\nversion = \"0.1.0\"\nedition = \"2026\"\n",
        &[(
            "main.shiki",
            "// 日本語コメント ✨\nimport std.math\n\ntrait Show[T] {\n  fn show(self: Self) -> T\n}\n\nstruct Boxed { n: Int }\n\nimpl Show[Int] for Boxed {\n  fn show(self: Self) -> Int { self.n }\n}\n\nfn work() -> Result[Int, String] {\n  Ok(1)\n}\n\npub fn run(s: dyn Show[Int], unused_p: Int) -> Int {\n  let unused_v = 1\n  let mut never = s.show()\n  work()\n  never\n}\n\nfn main() {\n  let _ = run(Boxed { n: 7 }, 0)\n}\n",
        )],
    );
    let fix_out = run_stage2(&fix_pkg, &stage, &["lint", "--fix", "."]);
    assert!(
        fix_out.status.success(),
        "shiki lint --fix failed on valid Phase 17 exact spans:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&fix_out.stdout),
        String::from_utf8_lossy(&fix_out.stderr)
    );
    let fixed = fs::read_to_string(fix_pkg.join("src/main.shiki")).unwrap();
    assert!(!fixed.contains("import std.math"), "{fixed}");
    assert!(fixed.contains("_unused_p: Int"), "{fixed}");
    assert!(fixed.contains("let _unused_v = 1"), "{fixed}");
    assert!(!fixed.contains("let mut never"), "{fixed}");
    assert!(fixed.contains("let _ = work()"), "{fixed}");
    assert!(fixed.contains("日本語コメント ✨"), "{fixed}");
    assert!(fixed.contains("dyn Show[Int]"), "{fixed}");
    let recheck = run_stage2(&fix_pkg, &stage, &["lint", "."]);
    assert!(
        recheck.status.success(),
        "re-lint after --fix failed:\n{}",
        String::from_utf8_lossy(&recheck.stderr)
    );
}

#[test]
fn lint_fix_refuses_to_corrupt_synthetic_and_transformed_spans_while_fixing_exact_spans() {
    let Some(stage) = stage2_bin() else {
        eprintln!("skipping Stage 2 --fix safety refusal test (no Stage 2 binary)");
        return;
    };
    let dir = tempfile::tempdir().unwrap();

    // Case 1: Real Stage 2 transformed span from specialized generic supertrait
    // default method (`trait Show[T]: Base[T]` specialized for `dyn Show[Int]`).
    // `fallible()` inside the specialized trait default method produces a
    // `spanOrigin: "transformed"` SHK-W011 warning; `--fix` MUST refuse to
    // rewrite/corrupt it and leave the file byte-for-byte intact while emitting
    // a clear refusal note!
    let only_transformed = dir.path().join("only_transformed.shiki");
    let only_transformed_src = r#"fn fallible() -> Result[Int, String] {
  Ok(1)
}

trait Base[T] {
  fn base(self: Self, v: T) -> T
}

trait Show[T]: Base[T] {
  fn show(self: Self, v: T) -> T {
    fallible()
    v
  }
}

struct Boxed {}

impl Base[Int] for Boxed {
  fn base(self: Self, v: Int) -> Int {
    v
  }
}

impl Show[Int] for Boxed {}

fn main() {
  let d: dyn Show[Int] = Boxed {}
  let _ = d.show(7)
}
"#;
    fs::write(&only_transformed, only_transformed_src).unwrap();
    let fix_only = run_stage2(
        dir.path(),
        &stage,
        &["lint", "--fix", only_transformed.to_str().unwrap()],
    );
    assert!(
        !fix_only.status.success(),
        "expected lint --fix to fail because unfixable transformed SHK-W011 remains"
    );
    assert_eq!(
        fs::read_to_string(&only_transformed).unwrap(),
        only_transformed_src,
        "shiki lint --fix MUST NOT corrupt or alter a file with only transformed-span warnings"
    );
    let only_stderr = String::from_utf8_lossy(&fix_only.stderr);
    assert!(
        only_stderr.contains("SHK-W011")
            && only_stderr.contains("lint-fix-skipped")
            && only_stderr.contains("transformed"),
        "expected explicit transformed-span refusal note on stderr, got:\n{only_stderr}"
    );

    // Case 2: Mixed file with an unused import on line 1 (deleted by `--fix`,
    // shifting every subsequent line up!) + a transformed generic-trait
    // SHK-W011 + an exact authored SHK-W003 (`let unused_exact = 99`).
    // `--fix` MUST safely fix the import & `_unused_exact`, refuse the
    // transformed SHK-W011, and report `skippedFixes` with the EXACT post-fix
    // line and column (P2-1)!
    let dep_mod = dir.path().join("unused_dep.shiki");
    fs::write(
        &dep_mod,
        "module unused_dep\npub fn helper() -> Int { 1 }\n",
    )
    .unwrap();
    let mixed = dir.path().join("mixed_spans.shiki");
    let mixed_src = r#"import unused_dep

fn fallible() -> Result[Int, String] {
  Ok(1)
}

trait Base[T] {
  fn base(self: Self, v: T) -> T
}

trait Show[T]: Base[T] {
  fn show(self: Self, v: T) -> T {
    fallible()
    v
  }
}

struct Boxed {}

impl Base[Int] for Boxed {
  fn base(self: Self, v: Int) -> Int {
    v
  }
}

impl Show[Int] for Boxed {}

fn main() {
  let unused_exact = 99
  let d: dyn Show[Int] = Boxed {}
  let _ = d.show(7)
}
"#;
    fs::write(&mixed, mixed_src).unwrap();
    let fix_mixed = run_stage2(
        dir.path(),
        &stage,
        &["lint", "--fix", "--format", "json", mixed.to_str().unwrap()],
    );
    assert!(
        !fix_mixed.status.success(),
        "expected non-zero exit while transformed SHK-W011 remains unfixed"
    );
    let after_mixed = fs::read_to_string(&mixed).unwrap();
    assert!(
        !after_mixed.contains("import unused_dep"),
        "exact unused import should have been removed:\n{after_mixed}"
    );
    assert!(
        after_mixed.contains("let _unused_exact = 99"),
        "exact authored SHK-W003 should have been safely fixed:\n{after_mixed}"
    );
    assert!(
        after_mixed.contains("    fallible()\n"),
        "transformed trait default body must NOT be rewritten:\n{after_mixed}"
    );
    let mixed_json: Value = serde_json::from_slice(&fix_mixed.stdout).unwrap();
    let skipped = mixed_json["skippedFixes"]
        .as_array()
        .unwrap_or_else(|| panic!("expected skippedFixes in JSON report: {mixed_json}"));
    let sf = skipped
        .iter()
        .find(|s| {
            s["code"] == "SHK-W011" && s["reason"].as_str().unwrap_or("").contains("transformed")
        })
        .unwrap_or_else(|| {
            panic!("expected SHK-W011 transformed refusal in skippedFixes: {mixed_json}")
        });
    let diag = mixed_json["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["code"] == "SHK-W011")
        .unwrap_or_else(|| panic!("expected SHK-W011 diagnostic in JSON report: {mixed_json}"));
    // P2-1: Exact post-fix line & column must match the rewritten file and diagnostic!
    let expected_line = after_mixed
        .lines()
        .enumerate()
        .find_map(|(idx, line)| (line.trim() == "fallible()").then_some(idx + 1))
        .unwrap();
    let expected_col = after_mixed
        .lines()
        .nth(expected_line - 1)
        .unwrap()
        .find("fallible()")
        .unwrap()
        + 1;
    assert_eq!(
        sf["line"].as_u64().unwrap() as usize,
        expected_line,
        "skippedFixes line must reflect post-fix file:\n{after_mixed}\njson={mixed_json}"
    );
    assert_eq!(
        sf["column"].as_u64().unwrap() as usize,
        expected_col,
        "skippedFixes column must reflect post-fix file:\n{after_mixed}\njson={mixed_json}"
    );
    assert_eq!(sf["line"], diag["line"]);
    assert_eq!(sf["column"], diag["column"]);
    let check_after = run_stage2(dir.path(), &stage, &["check", mixed.to_str().unwrap()]);
    assert!(
        check_after.status.success(),
        "file became invalid after lint --fix:\n{}",
        String::from_utf8_lossy(&check_after.stderr)
    );

    // Case 2b (P2-2): One fix that breaks Stage 2 re-analysis (renaming an
    // unused parameter of a function called with named arguments) must NOT
    // cancel an unrelated safe fix (`let unused_local = 42`), and must be
    // reported in `skippedFixes` with exact line/column.
    let partial_file = dir.path().join("partial_fix.shiki");
    let partial_src = r#"fn greet(name: String, unused_arg: Int) -> String {
  name
}

pub fn run() -> String {
  let unused_local = 42
  greet(name: "hi", unused_arg: 1)
}
"#;
    fs::write(&partial_file, partial_src).unwrap();
    let fix_partial = run_stage2(
        dir.path(),
        &stage,
        &[
            "lint",
            "--fix",
            "--format",
            "json",
            partial_file.to_str().unwrap(),
        ],
    );
    assert!(
        !fix_partial.status.success(),
        "expected non-zero exit while unfixable SHK-W001 remains"
    );
    let after_partial = fs::read_to_string(&partial_file).unwrap();
    assert!(
        after_partial.contains("let _unused_local = 42"),
        "unrelated safe fix must still be applied when another fix fails re-analysis:\n{after_partial}"
    );
    assert!(
        after_partial.contains("unused_arg: Int"),
        "unsafe rename must be skipped:\n{after_partial}"
    );
    let partial_json: Value = serde_json::from_slice(&fix_partial.stdout).unwrap();
    let p_skipped = partial_json["skippedFixes"].as_array().unwrap_or_else(|| {
        panic!("expected skippedFixes for failing re-analysis fix: {partial_json}")
    });
    let p_sf = p_skipped
        .iter()
        .find(|s| {
            s["code"] == "SHK-W001"
                && s["reason"]
                    .as_str()
                    .unwrap_or("")
                    .contains("re-analysis failed")
        })
        .unwrap_or_else(|| {
            panic!("expected SHK-W001 re-analysis refusal in skippedFixes: {partial_json}")
        });
    assert_eq!(p_sf["line"], 1);
    assert_eq!(
        p_sf["column"].as_u64().unwrap() as usize,
        after_partial
            .lines()
            .next()
            .unwrap()
            .find("unused_arg")
            .unwrap()
            + 1
    );
    let check_partial = run_stage2(
        dir.path(),
        &stage,
        &["check", partial_file.to_str().unwrap()],
    );
    assert!(
        check_partial.status.success(),
        "partial fix produced invalid file:\n{}",
        String::from_utf8_lossy(&check_partial.stderr)
    );

    // Case 3: Synthetic/macro-expanded span refusal end-to-end via CLI:
    // Verify that even if Stage 2 emits a `spanOrigin: "synthetic"` fix
    // pointing inside `let x = wrap!(42)` (which would corrupt it into
    // `let x = let _ = wrap!(42)`), `shiki lint --fix` refuses it without
    // modifying the file and reports `skippedFixes`!
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let synth_dir = dir.path().join("synth_guard");
        fs::create_dir_all(&synth_dir).unwrap();
        let synth_file = synth_dir.join("macro_case.shiki");
        let synth_src = "fn main() {\n  let x = wrap!(42)\n  let _ = x\n}\n";
        fs::write(&synth_file, synth_src).unwrap();
        let wrap_start = synth_src.find("wrap!(42)").unwrap();
        let wrap_end = wrap_start + "wrap!(42)".len();
        let mock_resp = serde_json::json!({
            "schemaVersion": 1,
            "documentVersion": 0,
            "graphGeneration": 0,
            "files": [{"file": 0, "key": "@", "path": synth_file.display().to_string()}],
            "diagnostics": [{
                "code": "SHK-W011",
                "severity": "warning",
                "message": "discarded Result from macro expansion",
                "span": {"file": 0, "start": wrap_start, "end": wrap_end},
                "spanOrigin": "synthetic",
                "related": [],
                "suggestedFixes": [{
                    "title": "Bind discarded Result with 'let _ = ...'",
                    "edits": [{
                        "span": {"file": 0, "start": wrap_start, "end": wrap_start},
                        "replacement": "let _ = "
                    }]
                }]
            }],
            "symbols": [],
            "types": [],
            "references": []
        })
        .to_string();
        let mock_payload = synth_dir.join("mock_resp.json");
        fs::write(&mock_payload, &mock_resp).unwrap();
        let mock_bin = synth_dir.join("mock_stage2.sh");
        let script = format!(
            "#!/bin/sh\nif [ \"$1\" = \"analysis\" ]; then\n  cp '{}' \"${{SHIKI_STAGE2_HANDOFF}}.diagnostics\"\n  exit 0\nfi\nif [ \"$1\" = \"format-host\" ]; then\n  cp '{}' \"${{SHIKI_STAGE2_HANDOFF}}.diagnostics\"\n  exit 0\nfi\nexit 1\n",
            mock_payload.display(),
            synth_file.display()
        );
        fs::write(&mock_bin, script).unwrap();
        fs::set_permissions(&mock_bin, fs::Permissions::from_mode(0o755)).unwrap();
        let out = shiki_cmd(&synth_dir, Some(&mock_bin))
            .args(["lint", "--fix", "--format", "json", "macro_case.shiki"])
            .output()
            .unwrap();
        assert!(!out.status.success());
        assert_eq!(
            fs::read_to_string(&synth_file).unwrap(),
            synth_src,
            "shiki lint --fix MUST refuse synthetic-span edit without corrupting `let x = wrap!(42)`"
        );
        let rep: Value = serde_json::from_slice(&out.stdout).unwrap();
        let skipped = rep["skippedFixes"].as_array().unwrap();
        assert!(
            skipped.iter().any(|s| {
                s["code"] == "SHK-W011" && s["reason"].as_str().unwrap_or("").contains("synthetic")
            }),
            "expected synthetic refusal in skippedFixes: {rep}"
        );
    }
}

#[test]
fn stage0_only_fails_closed_with_shk_b002_on_phase17_lint_and_doc() {
    let dir = tempfile::tempdir().unwrap();
    let pkg = dir.path().join("p17_stage0");
    write_pkg(
        &pkg,
        "[package]\nname = \"p17_stage0\"\nversion = \"0.1.0\"\nedition = \"2026\"\n",
        &[
            ("lib.shiki", PHASE17_LIB_MOD),
            ("session.shiki", PHASE17_SESSION_MOD),
            ("traits.shiki", PHASE17_TRAITS_MOD),
        ],
    );

    for args in [
        &["lint", "."][..],
        &["lint", "--format", "json", "."][..],
        &["doc", "."][..],
        &["doc", "--format", "json", "."][..],
    ] {
        let out = run_stage0(&pkg, args);
        assert!(
            !out.status.success(),
            "Stage 0-only `{args:?}` unexpectedly succeeded on Phase 17 package"
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("SHK-B002") && stderr.contains("distributed Shiki CLI"),
            "Stage 0-only `{args:?}` must fail closed with SHK-B002, got:\n{stderr}"
        );
    }

    // Standalone `linear` declaration also fails closed with SHK-B002 on Stage 0-only lint & doc.
    let linear_file = dir.path().join("linear_demo.shiki");
    fs::write(&linear_file, "pub linear struct Ticket { id: Int }\n").unwrap();
    for cmd in ["lint", "doc"] {
        let out = run_stage0(dir.path(), &[cmd, linear_file.to_str().unwrap()]);
        assert!(!out.status.success());
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("SHK-B002"),
            "Stage 0-only `{cmd}` on linear struct must emit SHK-B002, got:\n{stderr}"
        );
    }
}

#[test]
fn stage2_edition2026_compat_and_workspace_lint_doc() {
    let Some(stage) = stage2_bin() else {
        eprintln!("skipping Stage 2 Edition 2026 / workspace lint+doc test (no Stage 2 binary)");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("ws");
    fs::create_dir_all(&ws).unwrap();
    fs::write(
        ws.join("shiki.toml"),
        "[workspace]\nmembers = [\"ed2026\", \"p17\"]\n",
    )
    .unwrap();
    write_pkg(
        &ws.join("ed2026"),
        "[package]\nname = \"ed2026\"\nversion = \"0.1.0\"\nedition = \"2026\"\n",
        &[(
            "lib.shiki",
            "/// A point.\npub struct Point {\n  pub x: Int,\n  y: Int,\n}\n\n/// Shape enum.\npub enum Shape {\n  /// A rectangle.\n  Rect { w: Int, h: Int },\n  Empty,\n}\n\n/// Constant limit.\npub const LIMIT: Int = 10\n\n/// Add two numbers.\npub fn add(a: Int, b: Int) -> Int\n  requires a >= 0\n  ensures result >= b\n{\n  a + b\n}\n",
        )],
    );
    write_pkg(
        &ws.join("p17"),
        "[package]\nname = \"p17\"\nversion = \"0.1.0\"\nedition = \"2026\"\n",
        &[("lib.shiki", PHASE17_SESSION_MOD)],
    );

    // Format workspace members first.
    let fmt_out = run_stage2(&ws, &stage, &["fmt", "--workspace"]);
    assert!(
        fmt_out.status.success(),
        "workspace fmt failed: {}",
        String::from_utf8_lossy(&fmt_out.stderr)
    );

    // `shiki lint --workspace --format json` succeeds across both Edition 2026 and Phase 17 members.
    let ws_lint = run_stage2(&ws, &stage, &["lint", "--workspace", "--format", "json"]);
    assert!(
        ws_lint.status.success(),
        "workspace lint failed:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&ws_lint.stdout),
        String::from_utf8_lossy(&ws_lint.stderr)
    );
    let ws_lint_json: Value = serde_json::from_slice(&ws_lint.stdout).unwrap();
    assert_eq!(ws_lint_json["status"], "ok");
    assert_eq!(ws_lint_json["members"].as_array().unwrap().len(), 2);

    // `shiki doc --workspace --format json` succeeds across both Edition 2026 and Phase 17 members.
    let ws_doc = run_stage2(&ws, &stage, &["doc", "--workspace", "--format", "json"]);
    assert!(
        ws_doc.status.success(),
        "workspace doc failed:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&ws_doc.stdout),
        String::from_utf8_lossy(&ws_doc.stderr)
    );
    let ws_doc_json: Value = serde_json::from_slice(&ws_doc.stdout).unwrap();
    assert_eq!(ws_doc_json["status"], "ok");
    let types = ws_doc_json["types"].as_array().unwrap();
    assert!(
        types.iter().any(|t| t["name"] == "Point"
            && t["signature"]
                .as_str()
                .unwrap()
                .contains("/* private fields */")),
        "missing Edition 2026 Point: {ws_doc_json}"
    );
    assert!(
        types
            .iter()
            .any(|t| t["name"] == "Shape.Rect" && t["kind"] == "variant"),
        "missing Edition 2026 Shape.Rect variant: {ws_doc_json}"
    );
    assert!(
        types
            .iter()
            .any(|t| t["name"] == "Session" && t["invariants"] == serde_json::json!(["id > 0"])),
        "missing Phase 17 Session with invariant: {ws_doc_json}"
    );
    let consts = ws_doc_json["constants"].as_array().unwrap();
    assert!(consts.iter().any(|c| c["name"] == "LIMIT"), "{ws_doc_json}");

    // Bundled standard library `shiki doc std.plot.export` works on Stage 2 and hides private submodules.
    let std_doc = run_stage2(dir.path(), &stage, &["doc", "std.plot.export"]);
    assert!(
        std_doc.status.success(),
        "shiki doc std.plot.export failed:\n{}",
        String::from_utf8_lossy(&std_doc.stderr)
    );
    let priv_doc = run_stage2(
        dir.path(),
        &stage,
        &["doc", "std.plot.export.regular", "--format=json"],
    );
    assert!(!priv_doc.status.success());
    assert!(String::from_utf8_lossy(&priv_doc.stderr).contains("SHK-I001"));
}

#[test]
fn stage2_proof_kernel_enforcement_in_lint_and_doc() {
    let Some(stage) = stage2_bin() else {
        eprintln!("skipping Stage 2 proof kernel lint/doc test (no Stage 2 binary)");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let circular = root.join("tests/compile-fail/proof_circular.shiki");
    let invalid = root.join("tests/compile-fail/proof_invalid.shiki");

    // P0-1: `proof_circular.shiki` and `proof_invalid.shiki` must fail closed
    // with `SHK-K001` on BOTH `shiki doc` and `shiki lint`.
    for fixture in [&circular, &invalid] {
        for cmd in ["lint", "doc"] {
            let out = run_stage2(dir.path(), &stage, &[cmd, fixture.to_str().unwrap()]);
            assert!(
                !out.status.success(),
                "Stage 2 `shiki {cmd}` unexpectedly succeeded on {}",
                fixture.display()
            );
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert!(
                stderr.contains("SHK-K001"),
                "Stage 2 `shiki {cmd}` on {} must fail closed with SHK-K001, got:\n{stderr}",
                fixture.display()
            );
        }
    }

    // P0-1: A theorem referencing an axiom declared LATER in the file must also
    // fail closed with `SHK-K001` on both `lint` and `doc`.
    let forward = dir.path().join("forward_axiom.shiki");
    fs::write(
        &forward,
        "theorem uses_later: 1 == 0 by { symm; exact later }\naxiom later: 0 == 1\n",
    )
    .unwrap();
    for cmd in ["lint", "doc"] {
        let out = run_stage2(dir.path(), &stage, &[cmd, forward.to_str().unwrap()]);
        assert!(!out.status.success());
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("SHK-K001"),
            "Stage 2 `shiki {cmd}` on forward axiom must emit SHK-K001, got:\n{stderr}"
        );
    }

    // Valid proofs + Phase 17 syntax (`affine struct ... invariant`) replay
    // through the host kernel and report accurate `kernel_checked` / `assumed`.
    let valid_p17 = dir.path().join("p17_proofs.shiki");
    fs::write(
        &valid_p17,
        "pub affine struct Token {\n  pub id: Int,\n  invariant id > 0,\n}\n\naxiom base_ax: 0 == 1\n\ntheorem checked_rfl(x: Nat): x == x by { rfl }\n\ntheorem uses_base: 1 == 0 by { symm; exact base_ax }\n",
    )
    .unwrap();
    let fmt_p17 = run_stage2(dir.path(), &stage, &["fmt", valid_p17.to_str().unwrap()]);
    assert!(
        fmt_p17.status.success(),
        "fmt p17_proofs.shiki failed:\n{}",
        String::from_utf8_lossy(&fmt_p17.stderr)
    );
    let lint_ok = run_stage2(dir.path(), &stage, &["lint", valid_p17.to_str().unwrap()]);
    assert!(
        lint_ok.status.success(),
        "valid Phase 17 + proofs lint failed:\n{}",
        String::from_utf8_lossy(&lint_ok.stderr)
    );
    let doc_ok = run_stage2(
        dir.path(),
        &stage,
        &["doc", "--format=json", valid_p17.to_str().unwrap()],
    );
    assert!(
        doc_ok.status.success(),
        "valid Phase 17 + proofs doc failed:\n{}",
        String::from_utf8_lossy(&doc_ok.stderr)
    );
    let doc_json: Value = serde_json::from_slice(&doc_ok.stdout).unwrap();
    let theorems = doc_json["theorems"].as_array().unwrap();
    assert!(
        theorems.iter().any(|t| {
            t["name"] == "checked_rfl"
                && t["status"] == "kernel_checked"
                && t["axioms"] == serde_json::json!([])
        }),
        "expected kernel_checked checked_rfl: {doc_json}"
    );
    assert!(
        theorems.iter().any(|t| {
            t["name"] == "uses_base"
                && t["status"] == "assumed"
                && t["axioms"] == serde_json::json!(["base_ax"])
        }),
        "expected assumed uses_base referencing base_ax: {doc_json}"
    );
}

#[test]
fn stage2_hidden_prelude_paired_imports_and_reexported_effects() {
    let Some(stage) = stage2_bin() else {
        eprintln!("skipping Stage 2 prelude/import/effect regression test (no Stage 2 binary)");
        return;
    };
    let dir = tempfile::tempdir().unwrap();

    // P1-2: Programs using built-in `Bytes`/`ByteBuf` and `BroadcastRecv`
    // cleanly pass `shiki lint` and `shiki doc` without hidden-module leaks or
    // bogus `SHK-W005` warnings.
    let octets_file = dir.path().join("octets_use.shiki");
    fs::write(
        &octets_file,
        "/// Identity over built-in Bytes.\npub fn same(b: Bytes) -> Bytes {\n  b\n}\n\n/// Allocate an empty ByteBuf.\npub fn make_buf() -> ByteBuf {\n  ByteBuf.with_capacity(4)\n}\n",
    )
    .unwrap();
    let lint_oct = run_stage2(dir.path(), &stage, &["lint", octets_file.to_str().unwrap()]);
    assert!(
        lint_oct.status.success(),
        "Stage 2 lint failed on Bytes/ByteBuf:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&lint_oct.stdout),
        String::from_utf8_lossy(&lint_oct.stderr)
    );
    let doc_oct = run_stage2(
        dir.path(),
        &stage,
        &["doc", "--format=json", octets_file.to_str().unwrap()],
    );
    assert!(
        doc_oct.status.success(),
        "Stage 2 doc failed on Bytes/ByteBuf:\n{}",
        String::from_utf8_lossy(&doc_oct.stderr)
    );
    let doc_oct_json: Value = serde_json::from_slice(&doc_oct.stdout).unwrap();
    let oct_fns = doc_oct_json["functions"].as_array().unwrap();
    assert_eq!(
        oct_fns.len(),
        2,
        "hidden std.octets must not leak into docs: {doc_oct_json}"
    );
    assert!(oct_fns.iter().any(|f| f["name"] == "same"));
    assert!(oct_fns.iter().any(|f| f["name"] == "make_buf"));

    let events_file = dir.path().join("events_use.shiki");
    fs::write(
        &events_file,
        "/// Inspect a BroadcastRecv event.\npub fn tag(ev: BroadcastRecv[Int]) -> Int {\n  match ev {\n    Item(n) => n,\n    Lagged(k) => k,\n    Closed => 0,\n  }\n}\n",
    )
    .unwrap();
    let lint_ev = run_stage2(dir.path(), &stage, &["lint", events_file.to_str().unwrap()]);
    assert!(
        lint_ev.status.success(),
        "Stage 2 lint failed on BroadcastRecv:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&lint_ev.stdout),
        String::from_utf8_lossy(&lint_ev.stderr)
    );
    let doc_ev = run_stage2(
        dir.path(),
        &stage,
        &["doc", "--format=json", events_file.to_str().unwrap()],
    );
    assert!(
        doc_ev.status.success(),
        "Stage 2 doc failed on BroadcastRecv:\n{}",
        String::from_utf8_lossy(&doc_ev.stderr)
    );
    let doc_ev_json: Value = serde_json::from_slice(&doc_ev.stdout).unwrap();
    assert_eq!(
        doc_ev_json["functions"].as_array().unwrap().len(),
        1,
        "hidden std.sync_events must not leak into docs: {doc_ev_json}"
    );
    assert_eq!(doc_ev_json["types"].as_array().unwrap().len(), 0);

    // P2-3: Unused whole-module `import dep` paired with used `import dep.{one}`
    // MUST still emit `SHK-W005` for `import dep`, and `--fix` removes only
    // `import dep`.
    let paired_dir = dir.path().join("paired_imports");
    fs::create_dir_all(&paired_dir).unwrap();
    fs::write(
        paired_dir.join("dep.shiki"),
        "module dep\npub fn one() -> Int {\n  1\n}\n",
    )
    .unwrap();
    let paired_main = paired_dir.join("main.shiki");
    fs::write(
        &paired_main,
        "import dep\nimport dep.{one}\n\npub fn main() -> Int {\n  one()\n}\n",
    )
    .unwrap();
    let paired_lint = run_stage2(
        &paired_dir,
        &stage,
        &["lint", "--format", "json", "main.shiki"],
    );
    assert!(!paired_lint.status.success());
    let paired_json: Value = serde_json::from_slice(&paired_lint.stdout).unwrap();
    let paired_diags = paired_json["diagnostics"].as_array().unwrap();
    assert!(
        paired_diags
            .iter()
            .any(|d| d["code"] == "SHK-W005" && d["message"] == "unused import dep"),
        "expected SHK-W005 for unused whole-module `import dep`: {paired_json}"
    );
    assert!(
        !paired_diags
            .iter()
            .any(|d| d["message"] == "unused import dep.one"),
        "used selective import `dep.one` must not be flagged: {paired_json}"
    );
    let paired_fix = run_stage2(&paired_dir, &stage, &["lint", "--fix", "main.shiki"]);
    assert!(
        paired_fix.status.success(),
        "paired import fix failed:\n{}",
        String::from_utf8_lossy(&paired_fix.stderr)
    );
    let paired_after = fs::read_to_string(&paired_main).unwrap();
    assert!(paired_after.contains("import dep.{one}"));
    assert!(!paired_after.contains("import dep\n"));

    // P2-4: Re-exported effects (`pub import audit.{Audit}`) appear in
    // `shiki doc` JSON and Markdown.
    let eff_dir = dir.path().join("reexport_effect");
    fs::create_dir_all(&eff_dir).unwrap();
    fs::write(
        eff_dir.join("audit.shiki"),
        "module audit\n/// Audit log effect.\npub effect Audit(msg: String) -> Unit\n",
    )
    .unwrap();
    fs::write(
        eff_dir.join("facade.shiki"),
        "module facade\npub import audit.{Audit}\n",
    )
    .unwrap();
    let eff_doc = run_stage2(&eff_dir, &stage, &["doc", "--format=json", "facade.shiki"]);
    assert!(
        eff_doc.status.success(),
        "Stage 2 doc on re-exported effect failed:\n{}",
        String::from_utf8_lossy(&eff_doc.stderr)
    );
    let eff_json: Value = serde_json::from_slice(&eff_doc.stdout).unwrap();
    let reexports = eff_json["reexports"].as_array().unwrap();
    assert!(
        reexports.iter().any(|r| {
            r["name"] == "Audit"
                && r["from"] == "audit"
                && r["declaredIn"] == "audit"
                && r["signature"]
                    .as_str()
                    .unwrap_or("")
                    .contains("pub effect Audit")
                && r["documentation"] == "Audit log effect."
        }),
        "missing re-exported effect Audit in shiki doc JSON: {eff_json}"
    );
}

#[test]
fn stage2_doc_succeeds_for_every_public_std_module() {
    use std::collections::{BTreeMap, BTreeSet};

    let Some(stage) = stage2_bin() else {
        eprintln!("skipping Stage 2 all-public-std doc test (no Stage 2 binary)");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let public_mods: Vec<&str> = shiki_interpreter::all_standard_modules()
        .map(|(name, _)| name)
        .filter(|name| !name.starts_with("std.plot.export."))
        .collect();
    assert!(
        public_mods.len() > 100,
        "expected full stdlib catalog, found {}",
        public_mods.len()
    );

    let canonical_surface = |module: &str| {
        let mut src = shiki_interpreter::standard_module(module)
            .unwrap()
            .to_owned();
        if let Some(ext) = shiki_interpreter::standard_extension(module) {
            src.push_str(ext);
        }
        let p = shiki_syntax::parse(&src).unwrap_or_else(|e| panic!("parse {module}: {e:?}"));
        let mut types: BTreeMap<String, String> = BTreeMap::new();
        let mut consts: BTreeSet<String> = BTreeSet::new();
        let mut fns: BTreeSet<String> = BTreeSet::new();
        let mut reexports: BTreeSet<String> = BTreeSet::new();

        let public_types: BTreeSet<&str> = p
            .structs
            .iter()
            .filter(|s| s.name.public && !s.name.text.contains('@'))
            .map(|s| s.name.text.as_str())
            .chain(
                p.enums
                    .iter()
                    .filter(|e| e.name.public)
                    .map(|e| e.name.text.as_str()),
            )
            .collect();

        for s in &p.structs {
            if s.name.span.is_synthetic() {
                continue;
            }
            if let Some((owner, tag)) = s.name.text.split_once('@') {
                if public_types.contains(owner) {
                    types.insert(format!("{owner}.{tag}"), "variant".to_owned());
                }
            } else if s.name.public {
                types.insert(s.name.text.clone(), "struct".to_owned());
            }
        }
        for e in &p.enums {
            if e.name.public && !e.name.span.is_synthetic() {
                types.insert(e.name.text.clone(), "enum".to_owned());
            }
        }
        for t in p.declared_traits() {
            if t.name.public && !t.name.span.is_synthetic() {
                types.insert(t.name.text.clone(), "trait".to_owned());
            }
        }
        for a in &p.aliases {
            if a.name.public && !a.name.span.is_synthetic() {
                types.insert(a.name.text.clone(), "type".to_owned());
            }
        }
        for op in &p.operations {
            if op.name.public && !op.name.span.is_synthetic() {
                types.insert(op.name.text.clone(), "effect".to_owned());
            }
        }
        for c in &p.consts {
            if c.name.public && !c.name.span.is_synthetic() {
                consts.insert(c.name.text.clone());
            }
        }
        let all_fns = p
            .functions
            .iter()
            .filter(|f| !f.name.text.contains("@default$"))
            .map(|f| (None, f))
            .chain(
                p.impls
                    .iter()
                    .filter(|i| !i.derived)
                    .flat_map(|i| i.methods.iter().map(move |f| (Some(i.target.span), f))),
            )
            .filter(|(_, f)| {
                !f.test
                    && f.name.span.file == 0
                    && !f.name.span.is_synthetic()
                    && f.name.span.start < f.name.span.end
                    && f.body.span.start >= f.name.span.end
            });
        for (owner, f) in all_fns {
            let unqualified = f.name.text.rsplit("::").next().unwrap_or(&f.name.text);
            let assoc_owner = unqualified.split_once('@').map(|(o, _)| o);
            let is_pub = match owner {
                None if assoc_owner.is_some() => {
                    f.name.public && assoc_owner.is_some_and(|o| public_types.contains(o))
                }
                None => f.name.public,
                Some(target) => {
                    public_types.contains(&src[target.start..target.end])
                        && (f.name.public
                            || p.impls.iter().any(|i| {
                                i.interface.is_some()
                                    && i.methods.iter().any(|m| m.name.span == f.name.span)
                            }))
                }
            };
            if !is_pub {
                continue;
            }
            let short = &src[f.name.span.start..f.name.span.end];
            let name = match (owner, assoc_owner) {
                (Some(target), _) => format!("{}.{short}", &src[target.start..target.end]),
                (None, Some(o)) => format!("{o}.{short}"),
                (None, None) => short.to_owned(),
            };
            if f.name.text.starts_with("@const#") || f.name.text.contains("@@const#") {
                consts.insert(name);
            } else {
                fns.insert(name);
            }
        }
        for imp in &p.imports {
            for n in &imp.names {
                if n.public {
                    reexports.insert(n.text.clone());
                }
            }
        }
        (types, consts, fns, reexports)
    };

    let mut failures = Vec::new();
    for module in &public_mods {
        let out = run_stage2(dir.path(), &stage, &["doc", "--format=json", module]);
        if !out.status.success() {
            failures.push(format!(
                "{module}: exit={:?} stderr={}",
                out.status.code(),
                String::from_utf8_lossy(&out.stderr).trim()
            ));
            continue;
        }
        let parsed: Result<Value, _> = serde_json::from_slice(&out.stdout);
        let Ok(json) = parsed else {
            failures.push(format!("{module}: invalid JSON stdout"));
            continue;
        };
        if json["schemaVersion"] != 1 {
            failures.push(format!(
                "{module}: unexpected schemaVersion {}",
                json["schemaVersion"]
            ));
        }

        let (exp_types, exp_consts, exp_fns, exp_reexports) = canonical_surface(module);
        let got_types: BTreeMap<String, String> = json["types"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| {
                (
                    t["name"].as_str().unwrap().to_owned(),
                    t["kind"].as_str().unwrap().to_owned(),
                )
            })
            .collect();
        let got_consts: BTreeSet<String> = json["constants"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["name"].as_str().unwrap().to_owned())
            .collect();
        let got_fns: BTreeSet<String> = json["functions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| f["name"].as_str().unwrap().to_owned())
            .collect();
        let got_reexports: BTreeSet<String> = json["reexports"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["name"].as_str().unwrap().to_owned())
            .collect();

        if got_types != exp_types {
            failures.push(format!(
                "{module}: types mismatch\n  expected={exp_types:?}\n  got={got_types:?}"
            ));
        }
        if got_consts != exp_consts {
            failures.push(format!(
                "{module}: constants mismatch\n  expected={exp_consts:?}\n  got={got_consts:?}"
            ));
        }
        if got_fns != exp_fns {
            let missing: Vec<_> = exp_fns.difference(&got_fns).collect();
            let extra: Vec<_> = got_fns.difference(&exp_fns).collect();
            failures.push(format!(
                "{module}: functions mismatch\n  missing={missing:?}\n  extra={extra:?}"
            ));
        }
        if got_reexports != exp_reexports {
            failures.push(format!(
                "{module}: reexports mismatch\n  expected={exp_reexports:?}\n  got={got_reexports:?}"
            ));
        }

        // Explicitly verify `std.bytes` exposes `Bytes`/`ByteBuf` as structs
        // and all 33+ public methods (excluding `std.octets`'s extra
        // `Bytes.from_utf8` spelling).
        if *module == "std.bytes" {
            if got_types.get("Bytes").map(String::as_str) != Some("struct")
                || got_types.get("ByteBuf").map(String::as_str) != Some("struct")
            {
                failures.push(format!(
                    "std.bytes must document Bytes/ByteBuf as struct, got: {got_types:?}"
                ));
            }
            let byte_methods = got_fns
                .iter()
                .filter(|n| n.starts_with("Bytes.") || n.starts_with("ByteBuf."))
                .count();
            if byte_methods < 33 {
                failures.push(format!(
                    "std.bytes expected >= 33 Bytes/ByteBuf methods, got {byte_methods}"
                ));
            }
            if !got_fns.contains("Bytes.from_text")
                || !got_fns.contains("Bytes.len")
                || !got_fns.contains("ByteBuf.with_capacity")
                || got_fns.contains("Bytes.from_utf8")
            {
                failures.push(format!(
                    "std.bytes Bytes/ByteBuf method set wrong: {got_fns:?}"
                ));
            }
        }
    }
    assert!(
        failures.is_empty(),
        "Stage 2 `shiki doc` failed on {} public std.* module(s):\n{}",
        failures.len(),
        failures.join("\n")
    );
}

fn manifest(name: &str, dependencies: &str) -> String {
    let package =
        format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2026\"\n");
    if dependencies.is_empty() {
        package
    } else {
        format!("{package}\n[dependencies]\n{dependencies}")
    }
}

/// Run a command that must succeed, and return its standard output.
fn succeed(out: Output, what: &str) -> String {
    assert!(
        out.status.success(),
        "{what} failed:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

fn names(list: &Value) -> Vec<&str> {
    let items = list.as_array().unwrap().iter();
    items.map(|x| x["name"].as_str().unwrap()).collect()
}

/// #909. A file of a dependency has one name inside its package (`journal`)
/// and another outside it (`a.journal`). Either can come first.
#[test]
fn stage2_lint_and_doc_resolve_dependency_submodules_in_any_import_order() {
    let Some(stage) = stage2_bin() else {
        eprintln!("skipping Stage 2 dependency submodule test (no Stage 2 binary)");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write_pkg(
        &root.join("a"),
        &manifest("a", ""),
        &[
            // The unused binding would be a warning in a linted file.
            (
                "journal.shiki",
                "pub fn one() -> Int {\n  let idle = 2\n  1\n}\n",
            ),
            (
                "plate.shiki",
                "import journal as j\n\npub fn two() -> Int {\n  j.one() + 1\n}\n",
            ),
            ("lib.shiki", "pub import plate.{two}\n"),
        ],
    );
    let three = "pub fn three() -> Int {\n  let dead = 1\n  p.two() + k.one()\n}\n";
    let mut docs = Vec::new();
    for imports in [
        "import a.plate as p\nimport a.journal as k\n",
        "import a.journal as k\nimport a.plate as p\n",
    ] {
        write_pkg(
            &root.join("b"),
            &manifest("b", "a = { path = \"../a\" }\n"),
            &[
                (
                    "lib.shiki",
                    "import x.plot as q\n\npub import a.{two}\npub import a.journal.{one}\n\npub fn five() -> Int {\n  q.three()\n}\n",
                ),
                ("x/plot.shiki", &format!("{imports}\n{three}")),
            ],
        );
        succeed(run_stage2(root, &stage, &["check", "b"]), "check");

        // The only finding is the unused binding of `b`, once.
        for out in [
            run_stage2(root, &stage, &["lint", "b", "--format", "json"]),
            run_stage0(root, &["lint", "b", "--format", "json"]),
        ] {
            assert_eq!(out.status.code(), Some(1), "{imports}: {out:?}");
            let report: Value = serde_json::from_slice(&out.stdout).unwrap();
            let found: Vec<_> = report["files"]
                .as_array()
                .unwrap()
                .iter()
                .flat_map(|f| f["diagnostics"].as_array().unwrap())
                .map(|d| (d["code"].as_str().unwrap(), d["message"].as_str().unwrap()))
                .collect();
            assert_eq!(found.len(), 1, "{imports}: {report}");
            assert!(found[0].1.contains("dead"), "{imports}: {report}");
        }

        let json = succeed(
            run_stage2(root, &stage, &["doc", "b", "--format", "json"]),
            "doc",
        );
        let doc: Value = serde_json::from_str(&json).unwrap();
        assert_eq!(names(&doc["functions"]), ["lib.five", "x.plot.three"]);
        assert_eq!(names(&doc["reexports"]), ["lib.two", "lib.one"]);
        let homes: Vec<_> = doc["reexports"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| {
                (
                    r["from"].as_str().unwrap(),
                    r["declaredIn"].as_str().unwrap(),
                )
            })
            .collect();
        assert_eq!(homes, [("a", "a.plate"), ("a.journal", "a.journal")]);
        let seed = succeed(run_stage0(root, &["doc", "b", "--format", "json"]), "doc");
        let seed: Value = serde_json::from_str(&seed).unwrap();
        assert_eq!(doc["functions"], seed["functions"]);
        assert_eq!(names(&doc["reexports"]), names(&seed["reexports"]));

        let text = succeed(run_stage2(root, &stage, &["doc", "b"]), "doc");
        for title in ["lib.two", "lib.one", "lib.five", "x.plot.three"] {
            let heading = format!("## `{title}`");
            assert_eq!(text.matches(&heading).count(), 1, "{heading}: {text}");
        }
        docs.push((json, text));
    }
    assert_eq!(
        docs[0], docs[1],
        "the import order must not change the docs"
    );

    // A module that is missing in the dependency is still an error, even if
    // the root package has one with that name.
    fs::write(
        root.join("b/src/util.shiki"),
        "pub fn n() -> Int {\n  1\n}\n",
    )
    .unwrap();
    fs::write(
        root.join("a/src/plate.shiki"),
        "import util\n\npub fn two() -> Int {\n  util.n()\n}\n",
    )
    .unwrap();
    for command in ["lint", "doc"] {
        let out = run_stage2(root, &stage, &[command, "b/src/x/plot.shiki"]);
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(1), "{command}: {err}");
        assert!(
            err.contains("plate.shiki:1:8: error[SHK-I002]: cannot import 'util': not found"),
            "{command}: {err}"
        );
    }
}

/// Nested, transitive, renamed and repeated dependencies, whose modules share
/// names with each other and with the root package (#909).
#[test]
fn stage2_lint_and_doc_keep_the_modules_of_each_package_apart() {
    let Some(stage) = stage2_bin() else {
        eprintln!("skipping Stage 2 package identity test (no Stage 2 binary)");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write_pkg(
        &root.join("base"),
        &manifest("base", ""),
        &[
            (
                "lib.shiki",
                "pub import sub.deep.leaf.{leaf}\npub import util.{Count}\n",
            ),
            ("util.shiki", "pub struct Count {\n  pub n: Int,\n}\n"),
            ("sub/peer.shiki", "pub fn peer() -> Int {\n  10\n}\n"),
            (
                "sub/deep/leaf.shiki",
                "module sub.deep.leaf\n\nimport sub.peer\nimport util as u\n\npub fn leaf() -> u.Count {\n  u.Count { n: peer.peer() }\n}\n",
            ),
        ],
    );
    write_pkg(
        &root.join("text"),
        &manifest("text", ""),
        &[(
            "lib.shiki",
            "/// Only `mid` depends on this package.\npub struct Deep {\n  pub v: Int,\n}\n\npub fn make() -> Result[Deep, Int] {\n  Ok(Deep { v: 100 })\n}\n",
        )],
    );
    // Another package under the same alias `util`.
    write_pkg(
        &root.join("number"),
        &manifest("number", ""),
        &[("lib.shiki", "pub fn make() -> Int {\n  1000\n}\n")],
    );
    write_pkg(
        &root.join("side"),
        &manifest("side", "util = { path = \"../number\" }\n"),
        &[(
            "lib.shiki",
            "import util\n\npub fn side() -> Int {\n  util.make()\n}\n",
        )],
    );
    write_pkg(
        &root.join("mid"),
        &manifest(
            "mid",
            "below = { path = \"../base\" }\nutil = { path = \"../text\" }\n",
        ),
        &[(
            "lib.shiki",
            "import below\nimport below.sub.peer\nimport util\n\npub import util.{Deep}\n\npub fn total() -> Int {\n  below.leaf().n + peer.peer()\n}\n\npub fn deep() -> Result[Deep, Int] {\n  util.make()\n}\n",
        )],
    );
    let main = "import util\nimport sub.peer\nimport first.lib as f\nimport first.sub.peer as p\nimport mid\nimport second.sub.deep.leaf as l\nimport side\n\npub import first.lib.{leaf}\npub import mid.{Deep, total}\n\npub fn deep() -> Result[Deep, Int] {\n  mid.deep()\n}\n\npub fn all() -> Int {\n  f.leaf().n + p.peer() + l.leaf().n + mid.total() + side.side() + peer.peer().byte_len() + util.name().byte_len()\n}\n";
    write_pkg(
        &root.join("app"),
        &manifest(
            "app",
            "first = { path = \"../base\" }\nmid = { path = \"../mid\" }\nsecond = { path = \"../base\" }\nside = { path = \"../side\" }\n",
        ),
        &[
            ("main.shiki", main),
            // The names of two modules of `base`, with other types.
            (
                "sub/peer.shiki",
                "pub fn peer() -> String {\n  \"app\"\n}\n",
            ),
            ("util.shiki", "pub fn name() -> String {\n  \"app\"\n}\n"),
        ],
    );
    succeed(run_stage2(root, &stage, &["check", "app"]), "check");
    for out in [
        run_stage2(root, &stage, &["lint", "app"]),
        run_stage0(root, &["lint", "app"]),
    ] {
        assert_eq!(succeed(out, "lint"), "");
    }
    let json = succeed(
        run_stage2(root, &stage, &["doc", "app", "--format", "json"]),
        "doc",
    );
    let doc: Value = serde_json::from_str(&json).unwrap();
    assert_eq!(
        names(&doc["functions"]),
        ["main.deep", "main.all", "sub.peer.peer", "util.name"]
    );
    assert_eq!(
        names(&doc["reexports"]),
        ["main.leaf", "main.Deep", "main.total"]
    );
    let homes: Vec<_> = doc["reexports"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["declaredIn"].as_str().unwrap())
        .collect();
    assert_eq!(homes, ["second.sub.deep.leaf", "util", "mid"]);
    // No output has the resolver's `#id` for a package that `app` cannot name.
    assert!(!json.contains('#'), "{json}");
    assert!(json.contains("Result[util."), "{json}");

    // The message of a warning has the same names.
    fs::write(
        root.join("app/src/main.shiki"),
        "import mid\n\npub fn run() -> Int {\n  mid.deep()\n  1\n}\n",
    )
    .unwrap();
    let out = run_stage2(root, &stage, &["lint", "app/src/main.shiki"]);
    let err = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{err}");
    assert_eq!(err.matches("[SHK-").count(), 1, "{err}");
    assert!(!err.contains('#'), "{err}");
}

/// A module below the directory `lib` of a transitive dependency keeps that
/// part of its name. Only the module `lib` itself goes by the bare alias.
#[test]
fn stage2_lint_and_doc_keep_a_nested_lib_directory_of_a_transitive_dependency() {
    let Some(stage) = stage2_bin() else {
        eprintln!("skipping Stage 2 nested lib test (no Stage 2 binary)");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let count = |name: &str| {
        format!(
            "pub struct Count {{\n  pub n: Int,\n}}\n\npub fn {name}() -> Count {{\n  Count {{ n: 1 }}\n}}\n"
        )
    };
    write_pkg(
        &root.join("a"),
        &manifest("a", ""),
        &[
            ("lib.shiki", &count("top")),
            ("sub.shiki", &count("outer")),
            ("lib/sub.shiki", &count("inner")),
            ("lib/more/deep.shiki", &count("deep")),
            // Not a module of the type `Count`, even if case is ignored.
            ("lib/count.shiki", &count("other")),
        ],
    );
    write_pkg(
        &root.join("b"),
        &manifest("b", "dep = { path = \"../a\" }\n"),
        &[(
            "lib.shiki",
            "pub import dep.{top}\npub import dep.lib.more.deep.{deep}\npub import dep.lib.sub.{Count, inner}\npub import dep.sub.{outer}\n",
        )],
    );
    let package = |name: &str, source: &str| {
        write_pkg(
            &root.join(name),
            &manifest(name, "b = { path = \"../b\" }\n"),
            &[("lib.shiki", source)],
        );
    };
    package(
        "c",
        "import b.{deep, inner, outer, top}\n\npub import b.{Count}\n\npub fn one() -> Result[Count, Int] {\n  Ok(inner())\n}\n\npub fn two() -> Count {\n  let n = outer().n + deep().n + top().n\n  Count { n }\n}\n",
    );
    let json = succeed(
        run_stage2(root, &stage, &["doc", "c", "--format", "json"]),
        "doc",
    );
    let doc: Value = serde_json::from_str(&json).unwrap();
    assert_eq!(doc["reexports"][0]["from"], "b");
    assert_eq!(doc["reexports"][0]["declaredIn"], "dep.lib.sub");
    assert_eq!(
        doc["functions"][0]["type"],
        "fn() -> Result[dep.lib.sub.Count, Int]"
    );
    assert_eq!(doc["functions"][1]["type"], "fn() -> dep.lib.sub.Count");
    let text = succeed(run_stage2(root, &stage, &["doc", "c"]), "doc");
    assert!(text.contains("declared in `dep.lib.sub`."), "{text}");

    for (function, found) in [
        ("outer", "dep.sub.Count"),
        ("deep", "dep.lib.more.deep.Count"),
        ("top", "dep.Count"),
    ] {
        package(
            "c",
            &format!(
                "import b.{{Count, {function}}}\n\npub fn bad() -> Count {{\n  {function}()\n}}\n"
            ),
        );
        let expected = format!("expected dep.lib.sub.Count, found {found}\n");
        for command in ["lint", "doc"] {
            for out in [
                run_stage2(root, &stage, &[command, "c"]),
                run_stage0(root, &[command, "c"]),
            ] {
                let err = String::from_utf8_lossy(&out.stderr);
                assert_eq!(out.status.code(), Some(1), "{command}: {err}");
                assert!(err.contains(&expected), "{command} {function}: {err}");
            }
        }
    }
}

/// One analysis serves every module that it contains (ADR 0465). The result
/// for a module must be the one that its own analysis gives.
#[test]
fn stage2_package_lint_and_doc_equal_the_results_of_each_module() {
    let Some(stage) = stage2_bin() else {
        eprintln!("skipping (no Stage 2 binary)");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let pkg = dir.path();
    write_pkg(
        pkg,
        "[package]\nname = \"views\"\nversion = \"0.1.0\"\n",
        &[
            (
                "lib.shiki",
                "module views\npub import base.{Point, origin}\nimport shapes\n/// Count.\npub fn count(p: Point, spare: Int) -> Int { shapes.area(p) }\n",
            ),
            (
                "base.shiki",
                "module base\n/// 日本語の点。\npub struct Point { pub x: Int, y: Int }\n/// Zero.\npub fn origin() -> Point { Point { x: 0, y: 0 } }\npub fn y(p: Point) -> Int { let unused = 1\n  p.y }\nfn dead() -> Int { 1 }\n@test fn zero() { assert origin().x == 0 }\n",
            ),
            (
                "shapes.shiki",
                "module shapes\nimport base\nimport base.{Point, origin}\nfn fallible() -> Result[Int, String] { Ok(1) }\n/// Area.\npub fn area(p: Point) -> Int {\n  let mut n = p.x\n  fallible()\n  n * base.y(p)\n}\n",
            ),
            // No other module imports this one.
            (
                "alone.shiki",
                "module alone\npub fn one(n: Int) -> Int { 1 }\n",
            ),
        ],
    );
    fs::create_dir_all(pkg.join("tests")).unwrap();
    fs::write(
        pkg.join("tests/all.shiki"),
        "import views.base\n@test fn zero() { let extra = 1\n  assert base.y(base.origin()) == 0 }\n",
    )
    .unwrap();

    let json = |args: &[&str]| -> Value {
        let out = run_stage2(pkg, &stage, args);
        serde_json::from_slice(&out.stdout).unwrap_or_else(|e| panic!("{args:?}: {e}: {out:?}"))
    };
    let whole = json(&["lint", "--format=json", "."]);
    let files = whole["files"].as_array().unwrap();
    assert_eq!(files.len(), 5, "{whole}");
    let mut codes = Vec::new();
    for file in files {
        let path = file["path"].as_str().unwrap();
        assert_eq!(*file, json(&["lint", "--format=json", path]), "{path}");
        codes.extend(
            file["diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .map(|d| d["code"].as_str().unwrap().to_owned()),
        );
    }
    for code in [
        "SHK-W001", "SHK-W003", "SHK-W004", "SHK-W005", "SHK-W006", "SHK-W011",
    ] {
        assert!(codes.iter().any(|c| c == code), "{code}: {codes:?}");
    }

    let docs = json(&["doc", "--format=json", "."]);
    for name in ["lib", "base", "shapes", "alone"] {
        let path = format!("src/{name}.shiki");
        let own = json(&["doc", "--format=json", &path]);
        for kind in ["functions", "types", "constants", "reexports"] {
            for item in own[kind].as_array().unwrap() {
                let found = docs[kind].as_array().unwrap().iter().any(|d| {
                    // The documentation of several modules qualifies the names.
                    item.as_object().unwrap().iter().all(|(key, value)| {
                        if key == "name" {
                            d[key] == format!("{name}.{}", value.as_str().unwrap())
                        } else {
                            d.get(key) == Some(value)
                        }
                    })
                });
                assert!(found, "{path} {kind}: {item}\n{docs}");
            }
        }
    }

    // A fix changes a module that a later one imports: its result is stale.
    run_stage2(pkg, &stage, &["lint", "--fix", "."]);
    let fixed = json(&["lint", "--format=json", "."]);
    for file in fixed["files"].as_array().unwrap() {
        let path = file["path"].as_str().unwrap();
        assert_eq!(*file, json(&["lint", "--format=json", path]), "{path}");
        assert!(
            file["diagnostics"].as_array().unwrap().iter().all(|d| {
                !["SHK-W001", "SHK-W003", "SHK-W004", "SHK-W005", "SHK-W011"]
                    .contains(&d["code"].as_str().unwrap())
            }),
            "{file}"
        );
    }

    // An error stays with the modules that see it.
    fs::write(
        pkg.join("src/shapes.shiki"),
        "module shapes\nimport base.{Point}\npub fn area(p: Point) -> Int { p.x + true }\n",
    )
    .unwrap();
    let broken = json(&["lint", "--format=json", "."]);
    for file in broken["files"].as_array().unwrap() {
        let failed =
            file["diagnostics"].as_array().unwrap().iter().any(|d| {
                d["severity"] == "error" && d["code"].as_str().unwrap().starts_with("SHK-T")
            });
        let path = file["path"].as_str().unwrap();
        let sees = path.ends_with("shapes.shiki") || path.ends_with("lib.shiki");
        assert_eq!(failed, sees, "{file}");
    }
}

/// A module that only checks because of another module that it does not
/// import, or only when it is not the entry, keeps its own error (ADR 0465).
#[test]
fn stage2_package_lint_and_doc_keep_the_errors_of_a_module_on_its_own() {
    let Some(stage) = stage2_bin() else {
        eprintln!("skipping (no Stage 2 binary)");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let pkg = dir.path();
    write_pkg(
        pkg,
        "[package]\nname = \"alone\"\nversion = \"0.1.0\"\n",
        &[
            ("lib.shiki", "pub fn one() -> Int { 1 }\n"),
            (
                "asks.shiki",
                "effect Ask { fn ask() -> Int }\nfn main() effects { Ask } { let _ = Ask.ask() }\n",
            ),
            (
                "inherent.shiki",
                "pub struct S { pub n: Int }\npub fn f(s: S) -> Int { s.extra() }\n",
            ),
            (
                "extends.shiki",
                "import inherent.{S}\nimpl S { pub fn extra(self: Self) -> Int { self.n } }\npub fn g(s: S) -> Int { s.extra() }\n",
            ),
            (
                "shown.shiki",
                "pub struct P { pub n: Int }\npub fn h(p: P) -> Int { p.size() }\n",
            ),
            (
                "sized.shiki",
                "import shown.{P}\ntrait Sized2 { fn size(self: Self) -> Int }\nimpl Sized2 for P { fn size(self: Self) -> Int { self.n } }\npub fn k(p: P) -> Int { p.size() }\n",
            ),
        ],
    );
    for command in ["lint", "doc"] {
        let whole = run_stage2(pkg, &stage, &[command, "."]);
        assert_eq!(whole.status.code(), Some(1), "{command}: {whole:?}");
        let whole = String::from_utf8_lossy(&whole.stderr).into_owned()
            + &String::from_utf8_lossy(&whole.stdout);
        for name in ["asks", "inherent", "extends", "shown", "sized", "lib"] {
            let own = run_stage2(pkg, &stage, &[command, &format!("src/{name}.shiki")]);
            let failed = ["asks", "inherent", "shown"].contains(&name);
            let error = String::from_utf8_lossy(&own.stderr);
            assert_eq!(
                error.contains("error["),
                failed,
                "{command} {name}: {error}"
            );
            for line in error.lines().filter(|l| l.contains("error[")) {
                let message = line.split_once("error[").unwrap().1;
                assert!(
                    whole.contains(message),
                    "{command} {name}: {message}\n{whole}"
                );
            }
        }
    }
}

/// Runs `shiki lint` on Stage 0, and on Stage 2 if a compiler is configured.
fn lint_on_both(dir: &Path, args: &[&str]) -> Vec<(&'static str, Output)> {
    let args = [&["lint"], args].concat();
    let mut runs = vec![("stage0", run_stage0(dir, &args))];
    if let Some(stage) = stage2_bin() {
        runs.push(("stage2", run_stage2(dir, &stage, &args)));
    }
    runs
}

const SLEEPS: &str = "const WAIT: Int = 20000

async fn poll(n: Int) effects { Async, Clock } {
  let _ = await Task.sleep(10000)
  let _ = await Task.sleep(10001)
  let _ = await Task.sleep(n)
  let _ = await Task.sleep(WAIT)
  let _ = await Task.sleep(15 * 1000)
  // shiki-allow SHK-W012 the caller polls again
  let _ = await Task.sleep(30000)
  let _r = await Task.sleep(20000)
  match await Task.sleep(20000) { Ok(_) => (), Err(_) => () }
}

async fn main() -> Result[Unit, String] effects { Async, Clock } {
  for _ in 0..<3 { let _ = await Task.sleep(20000) }
  await Task.sleep(20000)?
  await poll(1)
  Ok(())
}
";

/// SHK-W012: `let _ =` hides that a sleep failed (#1106). A constant above
/// the default limit fails on every run, so the message says so.
#[test]
fn lint_reports_a_discarded_sleep_on_both_front_ends() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    fs::write(dir.join("sleeps.shiki"), SLEEPS).unwrap();
    for (stage, out) in lint_on_both(dir, &["sleeps.shiki", "--format", "json"]) {
        assert_eq!(out.status.code(), Some(1), "{stage}: {out:?}");
        let json: Value = serde_json::from_slice(&out.stdout)
            .or_else(|_| serde_json::from_slice(&out.stderr))
            .unwrap_or_else(|e| panic!("{stage}: {e}: {out:?}"));
        let found: Vec<(u64, Option<&str>)> = json["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|d| d["code"] != "SHK-W002")
            .map(|d| {
                assert_eq!(d["code"], "SHK-W012", "{stage}: {json}");
                let message = d["message"].as_str().unwrap();
                assert!(message.contains("use `?` or `match`"), "{stage}: {message}");
                assert_eq!(
                    message.contains("without waiting unless the policy raises timeout_ms"),
                    message.contains(" ms is above the default limit"),
                );
                let ms = message
                    .split_once("This sleep of ")
                    .map(|(_, rest)| rest.split(' ').next().unwrap());
                (d["line"].as_u64().unwrap(), ms)
            })
            .collect();
        assert_eq!(
            found,
            [
                (4, None),
                (5, Some("10001")),
                (6, None),
                (7, Some("20000")),
                (8, Some("15000")),
                (16, Some("20000")),
            ],
            "{stage}"
        );
        let suppressed = json["suppressed"].as_array().unwrap();
        assert_eq!(suppressed.len(), 1, "{stage}: {json}");
        assert_eq!(suppressed[0]["code"], "SHK-W012");
        assert_eq!(suppressed[0]["reason"], "the caller polls again");
    }
}

const POSTFIX_SLEEPS: &str = "struct N { n: Int }

impl N {
  async fn go(self: Self) -> Result[N, String] effects { Async, Clock } {
    let _ = Task.sleep(20000).await
    Task.sleep(5).await
    let _s = Task.sleep(5).await
    Ok(self)
  }
}

async fn make(n: Int) -> Result[N, String] effects { Async } { Ok(N { n }) }

async fn main() -> Result[Unit, String] effects { Async, Clock } {
  let _a = await (await make(1)?).go()?
  let _b = make(1).await?.go().await?
  Ok(())
}
";

/// SHK-W012 and SHK-W013 in one file. The postfix `.await` (#1109) discards a
/// sleep like the prefix form. Only Stage 2 has SHK-W013.
#[test]
fn a_postfix_sleep_and_a_nested_await_are_reported_together() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    fs::write(dir.join("sleeps.shiki"), POSTFIX_SLEEPS).unwrap();
    for (stage, out) in lint_on_both(dir, &["sleeps.shiki", "--format", "json"]) {
        assert_eq!(out.status.code(), Some(1), "{stage}: {out:?}");
        let json: Value = serde_json::from_slice(&out.stdout)
            .or_else(|_| serde_json::from_slice(&out.stderr))
            .unwrap_or_else(|e| panic!("{stage}: {e}: {out:?}"));
        let mut found: Vec<(u64, &str)> = json["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .map(|d| (d["line"].as_u64().unwrap(), d["code"].as_str().unwrap()))
            .collect();
        found.sort_unstable();
        let mut expected = vec![(5, "SHK-W012"), (6, "SHK-W012")];
        if stage != "stage0" {
            expected.push((15, "SHK-W013"));
        }
        assert_eq!(found, expected, "{stage}: {json}");
    }
}

const BARE_SLEEPS: &str = "const WAIT: Int = 30000

trait Napper {
  async fn doze(self: Self) -> Int effects { Async, Clock } {
    await Task.sleep(20001)
    let _ = await Task.sleep(20002)
    1
  }
}

struct Cat {}

impl Napper for Cat {}

impl Cat {
  async fn nap(self: Self) -> Int effects { Async, Clock } {
    await Task.sleep(20003)
    1
  }
}

async fn same[T](x: T) -> T effects { Async, Clock } {
  await Task.sleep(20004)
  x
}

async fn main() effects { Async, Clock } {
  await Task.sleep(20000)
  await Task.sleep(5)
  await Task.sleep(WAIT)
  // shiki-allow SHK-W012 the next poll retries
  await Task.sleep(20005)
  let g = async fn() -> Int effects { Async, Clock } {
    await Task.sleep(20006)
    1
  }
  let _a = await same(1)
  let _b = await same(\"s\")
  let _c = await Cat {}.nap()
  let _d = await Cat {}.doze()
  let _e = await g()
}

@test async fn waits() effects { Async, Clock } {
  await Task.sleep(20007)
  assert true
}
";

/// A sleep that is a statement of its own is the same mistake (#1106). It is
/// never SHK-W011: the fix of that warning writes the `let _ =` that SHK-W012
/// rejects, and allowing it would hide the sleep on one front end only.
#[test]
fn a_bare_sleep_is_a_discarded_sleep_on_both_front_ends() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    let file = dir.join("bare.shiki");
    fs::write(&file, BARE_SLEEPS).unwrap();
    let mut seen = vec![];
    for (stage, out) in lint_on_both(dir, &["bare.shiki", "--format", "json"]) {
        assert_eq!(out.status.code(), Some(1), "{stage}: {out:?}");
        let json: Value = serde_json::from_slice(&out.stdout)
            .or_else(|_| serde_json::from_slice(&out.stderr))
            .unwrap_or_else(|e| panic!("{stage}: {e}: {out:?}"));
        let found: Vec<Value> = json["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|d| d["code"] != "SHK-W002")
            .map(|d| serde_json::json!([d["code"], d["span"], d["message"]]))
            .collect();
        assert!(found.iter().all(|d| d[0] == "SHK-W012"), "{stage}: {json}");
        let notes: Vec<Option<&str>> = found
            .iter()
            .map(|d| {
                let message = d[2].as_str().unwrap();
                let (_, rest) = message.split_once("This sleep of ")?;
                assert!(rest.contains("raises timeout_ms"), "{stage}: {message}");
                rest.split(' ').next()
            })
            .collect();
        let expected = [
            "20001", "20002", "20003", "20004", "20000", "", "30000", "20006", "20007",
        ];
        assert_eq!(
            notes,
            expected.map(|ms| Some(ms).filter(|ms| !ms.is_empty())),
            "{stage}"
        );
        let suppressed = json["suppressed"].as_array().unwrap();
        assert_eq!(suppressed.len(), 1, "{stage}: {json}");
        assert_eq!(suppressed[0]["code"], "SHK-W012", "{stage}");
        seen.push(found);
    }
    assert!(seen.windows(2).all(|w| w[0] == w[1]), "{seen:#?}");

    // There is no safe fix, so `--fix` leaves each statement as it is.
    for (stage, out) in lint_on_both(dir, &["bare.shiki", "--fix"]) {
        assert_eq!(out.status.code(), Some(1), "{stage}: {out:?}");
        let text = fs::read_to_string(&file).unwrap();
        assert_eq!(text.matches("let _ = ").count(), 1, "{stage}: {text}");
        assert!(text.contains("\n  await Task.sleep(20000)\n"), "{stage}");
        let log = String::from_utf8_lossy(&out.stderr);
        assert!(!log.contains("SHK-W011"), "{stage}: {log}");
    }

    // SHK-W011 does not cover the statement, by either way to allow it.
    let body = "pub async fn f() effects { Async, Clock } {\n  await Task.sleep(20000)\n  ()\n}\n";
    for (rules, code, shown) in [
        ("SHK-W011 = \"allow\"", 1, true),
        ("unused_result = \"allow\"\nSHK-W012 = \"warn\"", 0, true),
        ("discarded_sleep = \"allow\"", 0, false),
    ] {
        let manifest = format!(
            "[package]\nname = \"naps\"\nversion = \"0.1.0\"\n\n[lint]\nSHK-W002 = \"allow\"\n{rules}\n"
        );
        write_pkg(dir, &manifest, &[("lib.shiki", body)]);
        for (stage, out) in lint_on_both(dir, &["."]) {
            let log = String::from_utf8_lossy(&out.stderr);
            assert_eq!(out.status.code(), Some(code), "{stage} {rules}: {log}");
            assert_eq!(log.contains("SHK-W012"), shown, "{stage} {rules}: {log}");
            assert!(!log.contains("SHK-W011"), "{stage} {rules}: {log}");
        }
    }
}

/// `[lint]` takes the code or the name, and neither front end accepts a task
/// that nothing awaits.
#[test]
fn a_discarded_sleep_has_a_configurable_severity() {
    let dir = tempfile::tempdir().unwrap();
    let pkg = dir.path();
    let body = "pub async fn f() effects { Async, Clock } { let _ = await Task.sleep(20000) }\n";
    for (rule, code, text) in [
        ("discarded_sleep = \"allow\"", 0, None),
        ("discarded_sleep = \"warn\"", 0, Some("warning[SHK-W012]")),
        ("SHK-W012 = \"deny\"", 1, Some("error[SHK-W012]")),
    ] {
        let manifest = format!(
            "[package]\nname = \"naps\"\nversion = \"0.1.0\"\n\n[lint]\nSHK-W002 = \"allow\"\n{rule}\n"
        );
        write_pkg(pkg, &manifest, &[("lib.shiki", body)]);
        for (stage, out) in lint_on_both(pkg, &["."]) {
            let log = String::from_utf8_lossy(&out.stderr);
            assert_eq!(out.status.code(), Some(code), "{stage} {rule}: {log}");
            assert_eq!(log.contains("SHK-W012"), text.is_some(), "{stage}: {log}");
            assert!(log.contains(text.unwrap_or("")), "{stage} {rule}: {log}");
        }
    }
    fs::write(
        pkg.join("task.shiki"),
        "async fn main() effects { Async, Clock } { let _ = Task.sleep(20000) }\n",
    )
    .unwrap();
    for (stage, out) in lint_on_both(pkg, &["task.shiki"]) {
        let log = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(1), "{stage}: {log}");
        assert!(log.contains("error[SHK-E002]"), "{stage}: {log}");
    }
}

/// A package lint checks each module as an entry. An error in a module that
/// others import comes back from each of those checks (#1107).
#[test]
fn lint_reports_an_error_of_a_shared_module_once() {
    let dir = tempfile::tempdir().unwrap();
    let pkg = dir.path();
    write_pkg(
        pkg,
        "[package]\nname = \"dup\"\nversion = \"0.1.0\"\n",
        &[
            ("lib.shiki", "pub import w.{f}\n"),
            ("w.shiki", "const a_b: Int = 1\npub fn f() -> Int { a_b }\n"),
        ],
    );
    let single = lint_on_both(pkg, &["src/w.shiki"]);
    for (i, (stage, out)) in lint_on_both(pkg, &["."]).into_iter().enumerate() {
        assert_eq!(out.status.code(), Some(1), "{stage}: {out:?}");
        let errors = |out: &Output| -> Vec<String> {
            String::from_utf8_lossy(&out.stderr)
                .lines()
                .filter(|l| l.contains("error["))
                .map(|l| l.split_once("w.shiki").unwrap().1.to_owned())
                .collect()
        };
        let found = errors(&out);
        assert_eq!(found.len(), 1, "{stage}: {out:?}");
        assert_eq!(found, errors(&single[i].1), "{stage}");
    }
    for (stage, out) in lint_on_both(pkg, &[".", "--format", "json"]) {
        assert_eq!(out.status.code(), Some(1), "{stage}: {out:?}");
        let text = String::from_utf8_lossy(&out.stdout) + String::from_utf8_lossy(&out.stderr);
        assert_eq!(text.matches("w.shiki").count(), 1, "{stage}: {text}");
    }
    // One message at one place of two modules is still two errors. `lint`
    // stops at the first error of each module.
    write_pkg(
        pkg,
        "[package]\nname = \"dup\"\nversion = \"0.1.0\"\n",
        &[
            ("lib.shiki", "pub import w.{f}\npub import v.{g}\n"),
            ("v.shiki", "pub fn g() -> Int { true }\n"),
            ("w.shiki", "pub fn f() -> Int { true }\n"),
        ],
    );
    for (stage, out) in lint_on_both(pkg, &["."]) {
        let log = String::from_utf8_lossy(&out.stderr).into_owned();
        assert_eq!(out.status.code(), Some(1), "{stage}: {log}");
        for place in ["v.shiki:1:19: error", "w.shiki:1:19: error"] {
            assert_eq!(log.matches(place).count(), 1, "{stage} {place}: {log}");
        }
        assert_eq!(log.matches("error[").count(), 2, "{stage}: {log}");
    }
}
