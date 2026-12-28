//! Phase 17.1d regression and parity tests (ADR 0390, #732):
//! - Stage 1 versioned non-executing `module-info` query API (`schemaVersion: 1`)
//!   and `Bundle::effects` migration (path, git, registry, `lock`, `publish`,
//!   `sbom`, `add --path`, `--locked --offline`).
//! - Exact backward compatibility with `shiki_syntax::module_info` (including
//!   multiline `effects`, doubly-nested functions, and `@describe` blocks) and
//!   existing Edition 2026 `shiki.lock` files.
//! - Non-executing guarantee (`comptime { 1 / 0 }` and invoked failing macro
//!   never executed).
//! - Strict fail-closed response validation, empty-request rejection, CLI exit
//!   codes, and strict JSON stdout/stderr hygiene.
//! - Stage 2 versioned `analysis` query API (`schemaVersion: 1`) with echoed
//!   `documentVersion` / `graphGeneration`, request-vs-import file index
//!   mapping, `diagnostics` (`related` + `suggestedFixes`), clean `symbols`
//!   (no synthetic leaks, full `Method` range), `types` (restored `dyn Trait[...]`
//!   names), `references`, and exact original-source UTF-8 byte spans through
//!   `dyn Generic[Int]` specialization, macros, and `@derive`.
#![cfg(not(target_family = "wasm"))]

use serde_json::{Value, json};
use shiki_compiler::stage2_query::{
    self, AnalysisModuleInput, AnalysisRequest, AnalysisResponse, ModuleInfoResponse,
    QUERY_SCHEMA_VERSION, QueryError,
};
use std::{
    collections::BTreeSet,
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
};

fn stage2_bin() -> Option<Option<PathBuf>> {
    if cfg!(shiki_embedded_stage2) {
        Some(None)
    } else {
        std::env::var_os("SHIKI_TEST_STAGE2")
            .or_else(|| std::env::var_os("SHIKI_STAGE2_BIN"))
            .map(|s| Some(fs::canonicalize(s).expect("Stage 2 binary path")))
    }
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

fn run_raw_query_cli(dir: &Path, stage: &Option<PathBuf>, cmd: &str, payload: &str) -> Output {
    let mut child = shiki_cmd(dir, stage.as_deref())
        .arg(cmd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(payload.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

fn query_module_info_via_cli(
    dir: &Path,
    stage: &Option<PathBuf>,
    modules: &[(&str, &str)],
) -> String {
    let payload = json!({
        "schemaVersion": QUERY_SCHEMA_VERSION,
        "modules": modules.iter().map(|(path, source)| json!({
            "path": path,
            "source": source,
        })).collect::<Vec<_>>(),
    })
    .to_string();
    let out = run_raw_query_cli(dir, stage, "module-info", &payload);
    assert!(
        out.status.success(),
        "shiki module-info failed: stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        out.stderr.is_empty(),
        "shiki module-info polluted stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8(out.stdout).unwrap();
    let _: Value = serde_json::from_str(&stdout)
        .unwrap_or_else(|e| panic!("stdout is not clean JSON: {e}\n{stdout}"));
    stdout
}

fn query_analysis_via_cli(
    dir: &Path,
    stage: &Option<PathBuf>,
    request: &AnalysisRequest,
) -> AnalysisResponse {
    let payload = json!({
        "schemaVersion": QUERY_SCHEMA_VERSION,
        "documentVersion": request.document_version,
        "graphGeneration": request.graph_generation,
        "modules": request.modules.iter().map(|m| json!({
            "key": m.key,
            "path": m.path,
            "source": m.source,
        })).collect::<Vec<_>>(),
    })
    .to_string();
    let out = run_raw_query_cli(dir, stage, "analysis", &payload);
    assert!(
        out.status.success(),
        "shiki analysis failed: stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        out.stderr.is_empty(),
        "shiki analysis polluted stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8(out.stdout).unwrap();
    stage2_query::parse_analysis_response(
        &stdout,
        request.document_version,
        request.graph_generation,
    )
    .unwrap_or_else(|e| panic!("invalid analysis response: {e}\nraw={stdout}"))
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

fn git_cmd(dir: &Path, args: &[&str]) -> Output {
    let out = Command::new("git")
        .current_dir(dir)
        .args(args)
        .env("GIT_AUTHOR_NAME", "Shiki Test")
        .env("GIT_AUTHOR_EMAIL", "test@shiki.local")
        .env("GIT_COMMITTER_NAME", "Shiki Test")
        .env("GIT_COMMITTER_EMAIL", "test@shiki.local")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {:?} failed:\nstdout={}\nstderr={}",
        args,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    out
}

const EDITION_2026_LIB: &str = r#"module lib

pub struct Config {
  pub host: String,
}

pub fn announce(msg: String) effects { Console } {
  println(msg)
}

fn read_secret() effects { Environment } {
  ()
}
"#;

const PHASE17_LIB: &str = r#"module lib

pub trait Base[T] {
  fn base(self: Self, v: T) -> T
}

pub trait Show[T]: Base[T] {
  fn show(self: Self) -> T
}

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

pub fn vec_id[const N: Nat](v: Vector[Int, N]) -> Vector[Int, N] {
  v
}

pub fn render_and_log(n: Int) -> String effects { Console, Network } {
  let d: dyn Show[Int] = Boxed { n }
  let b: dyn Base[Int] = d
  let items = [1, ..[2, 3]]
  let label = f"val={b.base(items.len())}"
  println(label)
  label
}
"#;

#[test]
fn query_response_parsers_fail_closed_on_bad_schema_or_invariants() {
    let mk_mod = |path: &str, effects: &[&str]| {
        json!({
            "path": path,
            "moduleName": null,
            "publicTypes": [],
            "publicValues": [],
            "publicMacros": [],
            "types": [],
            "values": [],
            "macros": [],
            "declaredEffects": effects,
        })
    };

    // 1. Unsupported schemaVersion
    let bad_schema = json!({
        "schemaVersion": 99,
        "ok": true,
        "modules": [mk_mod("lib.shiki", &[])],
        "declaredEffects": [],
        "error": null,
    })
    .to_string();
    assert!(matches!(
        stage2_query::parse_module_info_response_for(&bad_schema, &["lib.shiki"]),
        Err(QueryError::Transport(_))
    ));

    // 2. Empty `modules: []` with `ok: true` MUST be rejected (never silently treated as pure!)
    let empty_ok =
        r#"{"schemaVersion":1,"ok":true,"modules":[],"declaredEffects":[],"error":null}"#;
    assert!(matches!(
        stage2_query::parse_module_info_response(empty_ok),
        Err(QueryError::Transport(_))
    ));
    assert!(matches!(
        stage2_query::parse_module_info_response_for(empty_ok, &["lib.shiki"]),
        Err(QueryError::Transport(_))
    ));

    // 3. Missing requested module
    let missing_mod = json!({
        "schemaVersion": 1,
        "ok": true,
        "modules": [mk_mod("a.shiki", &["Console"])],
        "declaredEffects": ["Console"],
        "error": null,
    })
    .to_string();
    assert!(matches!(
        stage2_query::parse_module_info_response_for(&missing_mod, &["a.shiki", "b.shiki"]),
        Err(QueryError::Transport(_))
    ));

    // 4. Extra unrequested module
    let extra_mod = json!({
        "schemaVersion": 1,
        "ok": true,
        "modules": [mk_mod("a.shiki", &[]), mk_mod("b.shiki", &[])],
        "declaredEffects": [],
        "error": null,
    })
    .to_string();
    assert!(matches!(
        stage2_query::parse_module_info_response_for(&extra_mod, &["a.shiki"]),
        Err(QueryError::Transport(_))
    ));

    // 5. Duplicate module entry
    let dup_mod = json!({
        "schemaVersion": 1,
        "ok": true,
        "modules": [mk_mod("a.shiki", &[]), mk_mod("a.shiki", &[])],
        "declaredEffects": [],
        "error": null,
    })
    .to_string();
    assert!(matches!(
        stage2_query::parse_module_info_response_for(&dup_mod, &["a.shiki", "b.shiki"]),
        Err(QueryError::Transport(_))
    ));

    // 6. Mismatched top-level `declaredEffects` union (dropped effect / unsorted / extra)
    let dropped_eff = json!({
        "schemaVersion": 1,
        "ok": true,
        "modules": [mk_mod("a.shiki", &["Network"]), mk_mod("b.shiki", &["Console"])],
        "declaredEffects": ["Console"],
        "error": null,
    })
    .to_string();
    assert!(matches!(
        stage2_query::parse_module_info_response_for(&dropped_eff, &["a.shiki", "b.shiki"]),
        Err(QueryError::Transport(_))
    ));
    let unsorted_eff = json!({
        "schemaVersion": 1,
        "ok": true,
        "modules": [mk_mod("a.shiki", &["Network"]), mk_mod("b.shiki", &["Console"])],
        "declaredEffects": ["Network", "Console"],
        "error": null,
    })
    .to_string();
    assert!(matches!(
        stage2_query::parse_module_info_response_for(&unsorted_eff, &["a.shiki", "b.shiki"]),
        Err(QueryError::Transport(_))
    ));

    // 7. `ok`/`error` mismatch
    let ok_with_err = json!({
        "schemaVersion": 1,
        "ok": true,
        "modules": [mk_mod("lib.shiki", &[])],
        "declaredEffects": [],
        "error": {"path": "lib.shiki", "code": "SHK-P001", "message": "oops", "span": {"start": 0, "end": 1}},
    })
    .to_string();
    assert!(matches!(
        stage2_query::parse_module_info_response_for(&ok_with_err, &["lib.shiki"]),
        Err(QueryError::Transport(_))
    ));
    let fail_without_err =
        r#"{"schemaVersion":1,"ok":false,"modules":[],"declaredEffects":[],"error":null}"#;
    assert!(matches!(
        stage2_query::parse_module_info_response(fail_without_err),
        Err(QueryError::Transport(_))
    ));

    // 8. Proper `ok: false` diagnostic payload
    let failed = r#"{"schemaVersion":1,"ok":false,"modules":[],"declaredEffects":[],"error":{"path":"lib.shiki","code":"SHK-P001","message":"expected '}'","span":{"start":3,"end":4}}}"#;
    assert!(matches!(
        stage2_query::parse_module_info_response(failed),
        Err(QueryError::Diagnostic { path, code, .. }) if path == "lib.shiki" && code == "SHK-P001"
    ));

    // 9. Analysis version mismatch, negative version, and empty files list
    let bad_analysis_ver = r#"{"schemaVersion":1,"documentVersion":2,"graphGeneration":9,"files":[{"file":0,"key":"@","path":"a.shiki"}],"diagnostics":[],"symbols":[],"types":[],"references":[]}"#;
    assert!(matches!(
        stage2_query::parse_analysis_response(bad_analysis_ver, 1, 9),
        Err(QueryError::Transport(_))
    ));
    let neg_analysis_ver = r#"{"schemaVersion":1,"documentVersion":-1,"graphGeneration":0,"files":[{"file":0,"key":"@","path":"a.shiki"}],"diagnostics":[],"symbols":[],"types":[],"references":[]}"#;
    assert!(matches!(
        stage2_query::parse_analysis_response(neg_analysis_ver, -1, 0),
        Err(QueryError::Transport(_))
    ));
    let empty_files_analysis = r#"{"schemaVersion":1,"documentVersion":1,"graphGeneration":1,"files":[],"diagnostics":[{"code":"SHK-B001","severity":"error","message":"empty","span":null,"related":[],"suggestedFixes":[]}],"symbols":[],"types":[],"references":[]}"#;
    assert!(matches!(
        stage2_query::parse_analysis_response(empty_files_analysis, 1, 1),
        Err(QueryError::Transport(_))
    ));

    // 10. Empty requests rejected before invoking Stage 2
    assert!(matches!(
        stage2_query::query_module_info(&[], &[]),
        Err(QueryError::Transport(_))
    ));
    assert!(matches!(
        stage2_query::query_analysis(&AnalysisRequest {
            document_version: 0,
            graph_generation: 0,
            modules: vec![],
        }),
        Err(QueryError::Transport(_))
    ));
}

#[test]
fn edition_2026_module_info_matches_shiki_syntax_exactly() {
    let Some(stage) = stage2_bin() else {
        eprintln!("skipping Stage 2 module-info parity test (no Stage 2 binary)");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let std_keys = [
        "std.io",
        "std.fs",
        "std.http",
        "std.path",
        "std.bytes",
        "std.csv",
        "std.time",
        "std.crypto",
        "std.url",
        "std.retry",
    ];
    let mut owned: Vec<(String, String)> = Vec::new();
    for key in std_keys {
        if let Some(src) = shiki_interpreter::standard_module(key) {
            owned.push((format!("{key}.shiki"), src.to_owned()));
        }
    }
    owned.push(("edlib.shiki".into(), EDITION_2026_LIB.to_owned()));
    owned.push((
        "async_and_custom.shiki".into(),
        r#"module mix
pub effect Record(v: Int) -> Unit
pub struct Meter { pub count: Int }
impl Meter {
  pub fn log(self: Self) effects { Console, Record } {
    println(self.count)
  }
}
pub async fn fetch() -> Int effects { Async, Network } { 1 }
"#
        .into(),
    ));
    // P1 Finding 1a: multiline `effects\n{ ... }`
    owned.push((
        "multiline_effects.shiki".into(),
        "module ml\npub fn log() effects\n{ Console }\n{\n  println(\"hello\")\n}\n".into(),
    ));
    // P1 Finding 1b: doubly-nested (and 3-deep) functions with effects
    owned.push((
        "doubly_nested.shiki".into(),
        "module dn\npub fn outer() {\n  fn middle() {\n    fn inner() effects { Network } {\n      fn deep() effects { Clock } {}\n      deep()\n    }\n    inner()\n  }\n  middle()\n}\n".into(),
    ));
    // P1 Finding 1c: `@describe("group") { ... }` (including nested `@describe`)
    owned.push((
        "describe_group.shiki".into(),
        r#"module dg
@describe("outer") {
  @test fn logs_stuff() effects { Console } {
    println("hi")
  }
  @describe("inner") {
    @test fn reads_fs() effects { FileSystem } {
      ()
    }
  }
}
"#
        .into(),
    ));
    // Round 2 P1 #1: function type at EOF with no trailing newline (`row()` bounds check)
    owned.push(("fn_type_eof.shiki".into(), "type F = fn(Int) -> Int".into()));

    let refs: Vec<(&str, &str)> = owned
        .iter()
        .map(|(p, s)| (p.as_str(), s.as_str()))
        .collect();
    let req_paths: Vec<&str> = refs.iter().map(|(p, _)| *p).collect();

    let raw = query_module_info_via_cli(dir.path(), &stage, &refs);
    let resp: ModuleInfoResponse =
        stage2_query::parse_module_info_response_for(&raw, &req_paths).unwrap();
    assert_eq!(resp.schema_version, QUERY_SCHEMA_VERSION);
    assert!(resp.ok);
    assert_eq!(resp.modules.len(), refs.len());

    // Verify specific edge-case extracted effects directly too.
    let effects_of = |path: &str| -> Vec<String> {
        resp.modules
            .iter()
            .find(|m| m.path == path)
            .unwrap()
            .declared_effects
            .clone()
    };
    assert_eq!(effects_of("multiline_effects.shiki"), vec!["Console"]);
    assert_eq!(effects_of("doubly_nested.shiki"), vec!["Clock", "Network"]);
    assert_eq!(
        effects_of("describe_group.shiki"),
        vec!["Console", "FileSystem"]
    );

    if let Some(bin) = &stage {
        let direct = stage2_query::query_module_info_with_binary(bin, &refs, &[]).unwrap();
        assert_eq!(direct, resp);
    }

    let mut expected_all = BTreeSet::new();
    for ((path, src), got) in refs.iter().zip(&resp.modules) {
        assert_eq!(got.path, *path);
        let legacy = shiki_syntax::module_info(src)
            .unwrap_or_else(|d| panic!("legacy module_info failed on {path}: {}", d.message));
        let legacy_effects: BTreeSet<String> = legacy.effects.into_iter().collect();
        let got_effects: BTreeSet<String> = got.declared_effects.iter().cloned().collect();
        assert_eq!(
            got_effects, legacy_effects,
            "declared effects mismatch for {path}"
        );
        expected_all.extend(legacy_effects);
    }
    let got_all: BTreeSet<String> = resp.declared_effects.into_iter().collect();
    assert_eq!(got_all, expected_all);
}

#[test]
fn module_info_never_executes_user_comptime_or_invoked_macro_code() {
    let Some(stage) = stage2_bin() else {
        eprintln!("skipping Stage 2 non-executing module-info test (no Stage 2 binary)");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let trap_lib = r#"module safe_meta

pub macro boom(x: Int) -> Int {
  let _ = 1 / 0
  x
}

pub fn call_boom() -> Int effects { Network } {
  boom!(42)
}

pub fn trigger() -> Int effects { FileSystem } {
  comptime { 1 / 0 }
}
"#;
    let raw = query_module_info_via_cli(dir.path(), &stage, &[("lib.shiki", trap_lib)]);
    let resp = stage2_query::parse_module_info_response_for(&raw, &["lib.shiki"]).unwrap();
    assert!(resp.ok);
    assert_eq!(resp.declared_effects, vec!["FileSystem", "Network"]);
    assert!(
        resp.modules[0]
            .public_values
            .iter()
            .any(|v| v.name == "call_boom" && v.kind == "function")
    );
    assert!(
        resp.modules[0]
            .public_values
            .iter()
            .any(|v| v.name == "trigger" && v.kind == "function")
    );
    assert!(
        resp.modules[0]
            .public_macros
            .iter()
            .any(|m| m.name == "boom" && m.kind == "macro")
    );
}

#[test]
fn existing_edition_2026_lock_stays_100_percent_valid_under_locked_offline() {
    let dir = tempfile::tempdir().unwrap();
    let lib_dir = dir.path().join("edlib");
    let app_dir = dir.path().join("app");
    write_pkg(
        &lib_dir,
        "[package]\nname = \"edlib\"\nversion = \"0.1.0\"\nedition = \"2026\"\n",
        &[("lib.shiki", EDITION_2026_LIB)],
    );
    write_pkg(
        &app_dir,
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2026\"\n\n[dependencies]\nedlib = { path = \"../edlib\" }\n",
        &[(
            "main.shiki",
            "import edlib\nfn main() effects { Console } {\n  edlib.announce(\"ok\")\n}\n",
        )],
    );

    let lock_s0 = run_stage0(&app_dir, &["lock"]);
    assert!(
        lock_s0.status.success(),
        "Stage 0 lock failed: {}",
        String::from_utf8_lossy(&lock_s0.stderr)
    );
    let original_lock = fs::read_to_string(app_dir.join("shiki.lock")).unwrap();
    let lock_json: Value = serde_json::from_str(&original_lock).unwrap();
    assert_eq!(
        lock_json["packages"][1]["effects"],
        json!(["Console", "Environment"])
    );

    let check_s0 = run_stage0(&app_dir, &["check", "--locked", "--offline"]);
    assert!(
        check_s0.status.success(),
        "Stage 0 check --locked --offline failed: {}",
        String::from_utf8_lossy(&check_s0.stderr)
    );

    if let Some(stage) = stage2_bin() {
        let check_s2 = run_stage2(&app_dir, &stage, &["check", "--locked", "--offline"]);
        assert!(
            check_s2.status.success(),
            "Stage 2 check --locked --offline failed: {}",
            String::from_utf8_lossy(&check_s2.stderr)
        );
        let sbom_s2 = run_stage2(&app_dir, &stage, &["sbom", "--locked", "--offline"]);
        assert!(
            sbom_s2.status.success(),
            "Stage 2 sbom --locked --offline failed: {}",
            String::from_utf8_lossy(&sbom_s2.stderr)
        );
        let lock_s2 = run_stage2(&app_dir, &stage, &["lock"]);
        assert!(
            lock_s2.status.success(),
            "Stage 2 relock failed: {}",
            String::from_utf8_lossy(&lock_s2.stderr)
        );
        let relocked = fs::read_to_string(app_dir.join("shiki.lock")).unwrap();
        assert_eq!(
            relocked, original_lock,
            "Stage 2 relock must be byte-identical to Edition 2026 shiki.lock"
        );
    }
}

#[test]
fn phase17_library_path_registry_git_lock_publish_sbom_locked_offline() {
    let Some(stage) = stage2_bin() else {
        eprintln!("skipping Stage 2 Phase 17 package lifecycle test (no Stage 2 binary)");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let lib_dir = dir.path().join("p17lib");
    let registry_dir = dir.path().join("registry");
    let manifest = "[package]\nname = \"p17lib\"\nversion = \"0.1.0\"\nedition = \"2026\"\n";
    write_pkg(&lib_dir, manifest, &[("lib.shiki", PHASE17_LIB)]);

    let const_n_src = "module const_n\npub fn vec_len[const N: Nat](v: Vector[Int, N]) -> Int effects { Clock } { let _ = v; N }\n";
    let raw = query_module_info_via_cli(
        dir.path(),
        &stage,
        &[("lib.shiki", PHASE17_LIB), ("const_n.shiki", const_n_src)],
    );
    let info = stage2_query::parse_module_info_response_for(&raw, &["lib.shiki", "const_n.shiki"])
        .unwrap();
    assert_eq!(info.declared_effects, vec!["Clock", "Console", "Network"]);
    let pub_type_names: BTreeSet<&str> = info.modules[0]
        .public_types
        .iter()
        .map(|s| s.name.as_str())
        .collect();
    assert!(pub_type_names.contains("Base"));
    assert!(pub_type_names.contains("Show"));
    assert!(pub_type_names.contains("Boxed"));
    assert!(
        !pub_type_names
            .iter()
            .any(|n| n.starts_with("ShikiObjectInstance"))
    );

    // A) Path dependency: lock, sbom --locked --offline, check --locked --offline
    let path_app = dir.path().join("path_app");
    write_pkg(
        &path_app,
        "[package]\nname = \"path_app\"\nversion = \"0.1.0\"\nedition = \"2026\"\n\n[dependencies]\np17lib = { path = \"../p17lib\" }\n",
        &[(
            "main.shiki",
            "import p17lib\nfn main() effects { Console, Network } {\n  let _ = p17lib.render_and_log(10)\n}\n",
        )],
    );
    let out = run_stage2(&path_app, &stage, &["lock"]);
    assert!(
        out.status.success(),
        "path lock failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let lock: Value =
        serde_json::from_str(&fs::read_to_string(path_app.join("shiki.lock")).unwrap()).unwrap();
    assert_eq!(
        lock["packages"][1]["effects"],
        json!(["Console", "Network"])
    );
    let sbom = run_stage2(&path_app, &stage, &["sbom", "--locked", "--offline"]);
    assert!(
        sbom.status.success(),
        "path sbom failed: {}",
        String::from_utf8_lossy(&sbom.stderr)
    );
    let sbom_json: Value = serde_json::from_slice(&sbom.stdout).unwrap();
    let props = sbom_json["components"][0]["properties"].as_array().unwrap();
    assert!(
        props
            .iter()
            .any(|p| { p["name"] == "shiki:declaredEffects" && p["value"] == "Console,Network" })
    );
    let check_locked = run_stage2(&path_app, &stage, &["check", "--locked", "--offline"]);
    assert!(
        check_locked.status.success(),
        "path check --locked --offline failed: {}",
        String::from_utf8_lossy(&check_locked.stderr)
    );

    // B) Registry dependency: publish, lock --registry, sbom & check --locked --offline (both Standalone AND Embedded Stage 2!)
    let reg_str = registry_dir.to_str().unwrap();
    let pub_out = run_stage2(&lib_dir, &stage, &["publish", "--registry", reg_str]);
    assert!(
        pub_out.status.success(),
        "registry publish failed: {}",
        String::from_utf8_lossy(&pub_out.stderr)
    );
    let reg_app = dir.path().join("reg_app");
    write_pkg(
        &reg_app,
        "[package]\nname = \"reg_app\"\nversion = \"0.1.0\"\nedition = \"2026\"\n\n[dependencies]\np17lib = \"^0.1\"\n",
        &[(
            "main.shiki",
            "import p17lib\nfn main() effects { Console, Network } {\n  let _ = p17lib.render_and_log(5)\n}\n",
        )],
    );
    let reg_lock = run_stage2(&reg_app, &stage, &["lock", "--registry", reg_str]);
    assert!(
        reg_lock.status.success(),
        "registry lock failed: {}",
        String::from_utf8_lossy(&reg_lock.stderr)
    );
    let reg_lock_json: Value =
        serde_json::from_str(&fs::read_to_string(reg_app.join("shiki.lock")).unwrap()).unwrap();
    assert_eq!(
        reg_lock_json["packages"][1]["effects"],
        json!(["Console", "Network"])
    );
    let reg_sbom = run_stage2(
        &reg_app,
        &stage,
        &["sbom", "--locked", "--offline", "--registry", reg_str],
    );
    assert!(
        reg_sbom.status.success(),
        "registry sbom failed: {}",
        String::from_utf8_lossy(&reg_sbom.stderr)
    );
    let reg_check = run_stage2(
        &reg_app,
        &stage,
        &["check", "--locked", "--offline", "--registry", reg_str],
    );
    assert!(
        reg_check.status.success(),
        "registry check --locked --offline failed: {}",
        String::from_utf8_lossy(&reg_check.stderr)
    );

    // C) Git dependency: init git repo, commit Phase 17 lib, lock, sbom & check --locked --offline (both Standalone AND Embedded Stage 2!)
    let git_repo = dir.path().join("p17git");
    write_pkg(&git_repo, manifest, &[("lib.shiki", PHASE17_LIB)]);
    git_cmd(&git_repo, &["init"]);
    git_cmd(&git_repo, &["add", "."]);
    git_cmd(&git_repo, &["commit", "-m", "init phase 17 lib"]);
    let rev = String::from_utf8(git_cmd(&git_repo, &["rev-parse", "HEAD"]).stdout)
        .unwrap()
        .trim()
        .to_owned();
    let git_url = url::Url::from_file_path(&git_repo).unwrap();
    let git_app = dir.path().join("git_app");
    write_pkg(
        &git_app,
        &format!(
            "[package]\nname = \"git_app\"\nversion = \"0.1.0\"\nedition = \"2026\"\n\n[dependencies]\np17lib = {{ git = \"{git_url}\", rev = \"{rev}\" }}\n"
        ),
        &[(
            "main.shiki",
            "import p17lib\nfn main() effects { Console, Network } {\n  let _ = p17lib.render_and_log(1)\n}\n",
        )],
    );
    let git_lock = run_stage2(&git_app, &stage, &["lock"]);
    assert!(
        git_lock.status.success(),
        "git lock failed: {}",
        String::from_utf8_lossy(&git_lock.stderr)
    );
    let git_lock_json: Value =
        serde_json::from_str(&fs::read_to_string(git_app.join("shiki.lock")).unwrap()).unwrap();
    assert_eq!(
        git_lock_json["packages"][1]["effects"],
        json!(["Console", "Network"])
    );
    let git_sbom = run_stage2(&git_app, &stage, &["sbom", "--locked", "--offline"]);
    assert!(
        git_sbom.status.success(),
        "git sbom failed: {}",
        String::from_utf8_lossy(&git_sbom.stderr)
    );
    let git_check = run_stage2(&git_app, &stage, &["check", "--locked", "--offline"]);
    assert!(
        git_check.status.success(),
        "git check --locked --offline failed: {}",
        String::from_utf8_lossy(&git_check.stderr)
    );
}

#[test]
fn bundle_effects_fails_closed_on_broken_source_and_shiki_add_does_not_mutate_manifest() {
    let dir = tempfile::tempdir().unwrap();
    let broken_lib = dir.path().join("broken_lib");
    let app_dir = dir.path().join("app");
    let add_app = dir.path().join("add_app");
    let reg_dir = dir.path().join("reg");
    write_pkg(
        &broken_lib,
        "[package]\nname = \"broken_lib\"\nversion = \"0.1.0\"\nedition = \"2026\"\n",
        &[("lib.shiki", "pub fn broken( {\n")],
    );
    write_pkg(
        &app_dir,
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2026\"\n\n[dependencies]\nbroken_lib = { path = \"../broken_lib\" }\n",
        &[("main.shiki", "fn main() {}\n")],
    );
    let initial_add_manifest =
        "[package]\nname = \"add_app\"\nversion = \"0.1.0\"\nedition = \"2026\"\n";
    write_pkg(
        &add_app,
        initial_add_manifest,
        &[("main.shiki", "fn main() {}\n")],
    );

    // Stage 0: publish, lock, and `shiki add --path` MUST fail closed without mutating shiki.toml.
    let pub_s0 = run_stage0(
        &broken_lib,
        &["publish", "--registry", reg_dir.to_str().unwrap()],
    );
    assert!(!pub_s0.status.success(), "Stage 0 publish must fail closed");
    let lock_s0 = run_stage0(&app_dir, &["lock"]);
    assert!(!lock_s0.status.success(), "Stage 0 lock must fail closed");
    assert!(!app_dir.join("shiki.lock").exists());
    let add_s0 = run_stage0(&add_app, &["add", "broken", "--path", "../broken_lib"]);
    assert!(
        !add_s0.status.success(),
        "Stage 0 `shiki add --path` on broken lib must fail closed"
    );
    assert_eq!(
        fs::read_to_string(add_app.join("shiki.toml")).unwrap(),
        initial_add_manifest,
        "Stage 0 `shiki add --path` must not mutate shiki.toml on Bundle::effects error"
    );

    // Stage 2: publish, lock, `shiki add --path`, and CLI `module-info` MUST fail closed.
    if let Some(stage) = stage2_bin() {
        let pub_s2 = run_stage2(
            &broken_lib,
            &stage,
            &["publish", "--registry", reg_dir.to_str().unwrap()],
        );
        assert!(!pub_s2.status.success(), "Stage 2 publish must fail closed");
        let lock_s2 = run_stage2(&app_dir, &stage, &["lock"]);
        assert!(!lock_s2.status.success(), "Stage 2 lock must fail closed");
        assert!(!app_dir.join("shiki.lock").exists());
        let add_s2 = run_stage2(
            &add_app,
            &stage,
            &["add", "broken", "--path", "../broken_lib"],
        );
        assert!(
            !add_s2.status.success(),
            "Stage 2 `shiki add --path` on broken lib must fail closed"
        );
        assert_eq!(
            fs::read_to_string(add_app.join("shiki.toml")).unwrap(),
            initial_add_manifest,
            "Stage 2 `shiki add --path` must not mutate shiki.toml on Bundle::effects error"
        );

        let payload = json!({
            "schemaVersion": QUERY_SCHEMA_VERSION,
            "modules": [{"path": "lib.shiki", "source": "pub fn broken( {\n"}],
        })
        .to_string();
        let out = run_raw_query_cli(dir.path(), &stage, "module-info", &payload);
        assert_eq!(
            out.status.code(),
            Some(1),
            "CLI module-info on broken syntax must exit 1"
        );
        assert!(
            out.stderr.is_empty(),
            "CLI module-info error must keep stderr empty: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let stdout = String::from_utf8(out.stdout).unwrap();
        assert!(matches!(
            stage2_query::parse_module_info_response(&stdout),
            Err(QueryError::Diagnostic { path, .. }) if path == "lib.shiki"
        ));
    }
}

#[test]
fn cli_query_error_exit_codes_empty_modules_and_json_hygiene() {
    let Some(stage) = stage2_bin() else {
        eprintln!("skipping Stage 2 CLI error contract test (no Stage 2 binary)");
        return;
    };
    let dir = tempfile::tempdir().unwrap();

    // Test invalid JSON, missing schemaVersion, wrong schemaVersion, empty modules, negative versions.
    let module_info_cases = [
        "{not json",
        r#"{"modules":[{"path":"a.shiki","source":"fn f() {}"}]}"#,
        r#"{"schemaVersion":99,"modules":[{"path":"a.shiki","source":"fn f() {}"}]}"#,
        r#"{"schemaVersion":1,"modules":[]}"#,
    ];
    for payload in module_info_cases {
        let out = run_raw_query_cli(dir.path(), &stage, "module-info", payload);
        assert_eq!(
            out.status.code(),
            Some(1),
            "expected exit code 1 for module-info payload {payload}"
        );
        assert!(
            out.stderr.is_empty(),
            "unexpected stderr for module-info payload {payload}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let val: Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
            panic!(
                "stdout is not clean JSON for {payload}: {e}\n{}",
                String::from_utf8_lossy(&out.stdout)
            )
        });
        assert_eq!(val["schemaVersion"], 1);
        assert_eq!(val["ok"], false);
        assert!(val["error"].is_object());
    }

    let analysis_cases = [
        "{not json",
        r#"{"documentVersion":1,"graphGeneration":2,"modules":[{"key":"@","path":"a.shiki","source":"fn f() {}"}]}"#,
        r#"{"schemaVersion":99,"documentVersion":1,"graphGeneration":2,"modules":[{"key":"@","path":"a.shiki","source":"fn f() {}"}]}"#,
        r#"{"schemaVersion":1,"graphGeneration":2,"modules":[{"key":"@","path":"a.shiki","source":"fn f() {}"}]}"#,
        r#"{"schemaVersion":1,"documentVersion":1,"modules":[{"key":"@","path":"a.shiki","source":"fn f() {}"}]}"#,
        r#"{"schemaVersion":1,"documentVersion":-1,"graphGeneration":2,"modules":[{"key":"@","path":"a.shiki","source":"fn f() {}"}]}"#,
        r#"{"schemaVersion":1,"documentVersion":1,"graphGeneration":-5,"modules":[{"key":"@","path":"a.shiki","source":"fn f() {}"}]}"#,
        r#"{"schemaVersion":1,"documentVersion":3,"graphGeneration":4,"modules":[]}"#,
    ];
    for payload in analysis_cases {
        let out = run_raw_query_cli(dir.path(), &stage, "analysis", payload);
        assert_eq!(
            out.status.code(),
            Some(1),
            "expected exit code 1 for analysis payload {payload}"
        );
        assert!(
            out.stderr.is_empty(),
            "unexpected stderr for analysis payload {payload}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let val: Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
            panic!(
                "stdout is not clean JSON for {payload}: {e}\n{}",
                String::from_utf8_lossy(&out.stdout)
            )
        });
        assert_eq!(val["schemaVersion"], 1);
        assert_eq!(val["files"], json!([]));
        assert_eq!(val["diagnostics"][0]["span"], Value::Null);
    }
}

#[test]
fn stage0_only_errors_clearly_on_phase17_syntax_and_keeps_edition2026_working() {
    let dir = tempfile::tempdir().unwrap();
    let p17_lib = dir.path().join("p17lib");
    let ed_lib = dir.path().join("edlib");
    let reg_dir = dir.path().join("reg");
    write_pkg(
        &p17_lib,
        "[package]\nname = \"p17lib\"\nversion = \"0.1.0\"\nedition = \"2026\"\n",
        &[("lib.shiki", PHASE17_LIB)],
    );
    write_pkg(
        &ed_lib,
        "[package]\nname = \"edlib\"\nversion = \"0.1.0\"\nedition = \"2026\"\n",
        &[("lib.shiki", EDITION_2026_LIB)],
    );

    let ed_pub = run_stage0(
        &ed_lib,
        &["publish", "--registry", reg_dir.to_str().unwrap()],
    );
    assert!(
        ed_pub.status.success(),
        "Stage 0 publish of Edition 2026 lib should succeed: {}",
        String::from_utf8_lossy(&ed_pub.stderr)
    );

    let p17_pub = run_stage0(
        &p17_lib,
        &["publish", "--registry", reg_dir.to_str().unwrap()],
    );
    assert!(!p17_pub.status.success());
    let stderr = String::from_utf8_lossy(&p17_pub.stderr);
    assert!(
        stderr.contains("Stage 2"),
        "expected clear Stage 2 message in Stage 0-only publish error, got:\n{stderr}"
    );

    for cmd in ["module-info", "analysis"] {
        let out = run_stage0(dir.path(), &[cmd, "--format", "json"]);
        assert!(!out.status.success());
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(
            err.contains("SHK-B002") && err.contains("Stage 2"),
            "expected SHK-B002 Stage 2 error for `shiki {cmd}` under Stage 0, got:\n{err}"
        );
    }
}

#[test]
fn analysis_maps_file_indices_correctly_when_import_order_differs_from_request_order() {
    let Some(stage) = stage2_bin() else {
        eprintln!("skipping Stage 2 analysis file-order test (no Stage 2 binary)");
        return;
    };
    let dir = tempfile::tempdir().unwrap();

    // Request order is [@ (0), alpha (1), beta (2), unused (3)].
    // Entry imports `beta` BEFORE `alpha`, so `resolve.load` assigns file 1 to `beta`
    // and file 2 to `alpha` (and never loads `unused`).
    // Deliberately make `alpha` very short and `beta` much longer with multibyte UTF-8
    // so any swapped file index would misattribute file IDs or clamp byte offsets!
    let entry_src =
        "import beta\nimport alpha\npub fn run() -> Int {\n  beta.use_beta() + alpha.one()\n}\n";
    let alpha_src = "module alpha\npub fn one() -> Int { 1 }\n";
    let beta_src = "// 日本語の長いコメントで alpha.shiki よりバイト長を大きくする — マルチバイト境界検証用\nmodule beta\npub fn use_beta() -> Int {\n  let value = 42\n  valeu\n}\n";
    let unused_src = "module unused\npub fn spare() -> Int { 9 }\n";

    let req = AnalysisRequest {
        document_version: 5,
        graph_generation: 12,
        modules: vec![
            AnalysisModuleInput {
                key: "@".into(),
                path: "src/main.shiki".into(),
                source: entry_src.into(),
            },
            AnalysisModuleInput {
                key: "alpha".into(),
                path: "src/alpha.shiki".into(),
                source: alpha_src.into(),
            },
            AnalysisModuleInput {
                key: "beta".into(),
                path: "src/beta.shiki".into(),
                source: beta_src.into(),
            },
            AnalysisModuleInput {
                key: "unused".into(),
                path: "src/unused.shiki".into(),
                source: unused_src.into(),
            },
        ],
    };
    let resp = query_analysis_via_cli(dir.path(), &stage, &req);
    assert_eq!(resp.files.len(), 4);

    // 1. Diagnostic for `valeu` in `beta` MUST report file == 2 and slice "valeu" in `beta_src`!
    let diag = resp
        .diagnostics
        .iter()
        .find(|d| d.code == "SHK-N001")
        .expect("expected SHK-N001 for valeu in beta");
    let dspan = diag.span.as_ref().expect("diagnostic must have span");
    assert_eq!(
        dspan.file, 2,
        "diagnostic must point to request file 2 (beta)"
    );
    assert!(beta_src.is_char_boundary(dspan.start) && beta_src.is_char_boundary(dspan.end));
    assert_eq!(&beta_src[dspan.start..dspan.end], "valeu");
    assert!(
        diag.suggested_fixes.iter().any(|f| {
            f.edits.len() == 1
                && f.edits[0].span.file == 2
                && &beta_src[f.edits[0].span.start..f.edits[0].span.end] == "valeu"
                && f.edits[0].replacement == "value"
        }),
        "suggestedFix must point to file 2 (beta), got {:?}",
        diag.suggested_fixes
    );

    // 2. Symbols for `alpha` (1), `beta` (2), and `unused` (3) must all carry exact request file IDs.
    let one_sym = resp.symbols.iter().find(|s| s.name == "one").expect("one");
    assert_eq!(one_sym.file, 1);
    assert_eq!(
        &alpha_src[one_sym.selection_range.start..one_sym.selection_range.end],
        "one"
    );

    let beta_sym = resp
        .symbols
        .iter()
        .find(|s| s.name == "use_beta")
        .expect("use_beta");
    assert_eq!(beta_sym.file, 2);
    assert_eq!(
        &beta_src[beta_sym.selection_range.start..beta_sym.selection_range.end],
        "use_beta"
    );

    let unused_sym = resp
        .symbols
        .iter()
        .find(|s| s.name == "spare")
        .expect("spare in unused module");
    assert_eq!(unused_sym.file, 3);
    assert_eq!(
        &unused_src[unused_sym.selection_range.start..unused_sym.selection_range.end],
        "spare"
    );

    // 3. Cross-module reference to `beta.use_beta` must map definition to file 2 and usage to file 0.
    let beta_ref = resp
        .references
        .iter()
        .find(|g| {
            g.definition.file == 2 && &beta_src[g.definition.start..g.definition.end] == "use_beta"
        })
        .expect("reference group for beta.use_beta at file 2");
    assert!(
        beta_ref
            .references
            .iter()
            .any(|r| { r.file == 0 && entry_src[r.start..r.end].contains("use_beta") })
    );

    // 4. Round 2 P1 #2: `resolve.load` failure (`SHK-N004` via selective import of private `beta.hidden`)
    // when request order is `[@, alpha, beta]` and import order is `beta, alpha`:
    // the primary diagnostic must target the import in the entry (file 0), while `related` and
    // `suggestedFixes` (`pub `) must target `beta` (file 2), NOT `alpha` (file 1)!
    let load_fail_entry =
        "import beta.{hidden}\nimport alpha\npub fn main_fn() -> Int { hidden() + alpha.one() }\n";
    let load_fail_beta =
        "// 日本語コメント — beta のみにある非公開関数\nmodule beta\nfn hidden() -> Int { 7 }\n";
    let load_fail_req = AnalysisRequest {
        document_version: 6,
        graph_generation: 13,
        modules: vec![
            AnalysisModuleInput {
                key: "@".into(),
                path: "src/main.shiki".into(),
                source: load_fail_entry.into(),
            },
            AnalysisModuleInput {
                key: "alpha".into(),
                path: "src/alpha.shiki".into(),
                source: alpha_src.into(),
            },
            AnalysisModuleInput {
                key: "beta".into(),
                path: "src/beta.shiki".into(),
                source: load_fail_beta.into(),
            },
        ],
    };
    let load_fail_resp = query_analysis_via_cli(dir.path(), &stage, &load_fail_req);
    let n004 = load_fail_resp
        .diagnostics
        .iter()
        .find(|d| d.code == "SHK-N004")
        .expect("expected SHK-N004 on resolve.load failure for private beta.hidden");
    let n004_span = n004.span.as_ref().expect("SHK-N004 span");
    assert_eq!(n004_span.file, 0);
    assert_eq!(&load_fail_entry[n004_span.start..n004_span.end], "hidden");
    assert!(
        n004.related.iter().any(|r| {
            r.span.file == 2
                && load_fail_beta.is_char_boundary(r.span.start)
                && load_fail_beta.is_char_boundary(r.span.end)
                && &load_fail_beta[r.span.start..r.span.end] == "hidden"
        }),
        "expected SHK-N004 related span to target beta (file 2), got {:?}",
        n004.related
    );
    assert!(
        n004.suggested_fixes.iter().any(|f| {
            f.edits.len() == 1
                && f.edits[0].span.file == 2
                && f.edits[0].replacement == "pub "
                && load_fail_beta[f.edits[0].span.start..].starts_with("fn hidden")
        }),
        "expected SHK-N004 suggestedFix to insert `pub ` before `fn hidden` in beta (file 2), got {:?}",
        n004.suggested_fixes
    );
}

#[test]
fn analysis_restores_per_module_specialized_trait_names_without_collision() {
    let Some(stage) = stage2_bin() else {
        eprintln!("skipping Stage 2 per-module specialization test (no Stage 2 binary)");
        return;
    };
    let dir = tempfile::tempdir().unwrap();

    // Round 2 P2 #3: Two modules each specialize their own generic trait object
    // (both receive `ShikiObjectInstance0` independently during per-file specialization).
    // Verify `moda` restores `dyn Show[Int]` and `modb` restores `dyn Display[String]`!
    let moda_src = r#"module moda
pub trait Show[T] {
  fn show(self: Self) -> T
}
pub struct NumBox { pub v: Int }
impl Show[Int] for NumBox {
  fn show(self: Self) -> Int { self.v }
}
pub fn use_show(s: dyn Show[Int]) -> Int {
  s.show()
}
"#;
    let modb_src = r#"module modb
pub trait Display[T] {
  fn display(self: Self) -> T
}
pub struct StrBox { pub s: String }
impl Display[String] for StrBox {
  fn display(self: Self) -> String { self.s }
}
pub fn use_display(d: dyn Display[String]) -> String {
  d.display()
}
"#;
    let main_src = r#"import moda
import modb
pub fn run() -> Int {
  let n = moda.use_show(moda.NumBox { v: 1 })
  let _ = modb.use_display(modb.StrBox { s: "ok" })
  n
}
"#;
    let req = AnalysisRequest {
        document_version: 21,
        graph_generation: 34,
        modules: vec![
            AnalysisModuleInput {
                key: "@".into(),
                path: "src/main.shiki".into(),
                source: main_src.into(),
            },
            AnalysisModuleInput {
                key: "moda".into(),
                path: "src/moda.shiki".into(),
                source: moda_src.into(),
            },
            AnalysisModuleInput {
                key: "modb".into(),
                path: "src/modb.shiki".into(),
                source: modb_src.into(),
            },
        ],
    };
    let resp = query_analysis_via_cli(dir.path(), &stage, &req);
    assert!(
        resp.diagnostics.is_empty(),
        "unexpected diagnostics: {:?}",
        resp.diagnostics
    );

    let show_sym = resp
        .symbols
        .iter()
        .find(|s| s.name == "use_show" && s.file == 1)
        .expect("moda.use_show symbol");
    let show_sig = show_sym.signature.as_deref().unwrap_or("");
    assert!(
        show_sig.contains("Show[Int]")
            && !show_sig.contains("Display[String]")
            && !show_sig.contains("ShikiObjectInstance"),
        "moda.use_show signature must restore Show[Int], got: {show_sig}"
    );

    let display_sym = resp
        .symbols
        .iter()
        .find(|s| s.name == "use_display" && s.file == 2)
        .expect("modb.use_display symbol");
    let display_sig = display_sym.signature.as_deref().unwrap_or("");
    assert!(
        display_sig.contains("Display[String]")
            && !display_sig.contains("Show[Int]")
            && !display_sig.contains("ShikiObjectInstance"),
        "modb.use_display signature must restore Display[String], got: {display_sig}"
    );

    for ty in &resp.types {
        assert!(
            !ty.ty.contains("ShikiObjectInstance"),
            "leaked internal ShikiObjectInstance in type: {:?}",
            ty
        );
    }
    assert!(
        resp.types.iter().any(|t| {
            t.span.file == 1 && t.ty.contains("Show[Int]") && !t.ty.contains("Display[String]")
        }),
        "expected Show[Int] in moda (file 1) types"
    );
    assert!(
        resp.types.iter().any(|t| {
            t.span.file == 2 && t.ty.contains("Display[String]") && !t.ty.contains("Show[Int]")
        }),
        "expected Display[String] in modb (file 2) types"
    );
}

/// ADR 0398: effects are shown as written, also with a module and an alias, and
/// each operation of a group has its signature.
#[test]
fn analysis_spells_qualified_effects_and_operations_of_groups() {
    let Some(stage) = stage2_bin() else {
        eprintln!("skipping Stage 2 effect group analysis test (no Stage 2 binary)");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let library = r#"module m
pub struct Wrap[T] { pub v: T }
pub effect Store[T] {
  fn get() -> T
  fn put(v: T)
}
pub effect Tell[T](v: Wrap[T]) -> Int
"#;
    let source = r#"import m
import m as M
import m.{Wrap}
effect group Both = { m.Store[Wrap[Int]], M.Tell[String] }
fn read(f: fn() -> Int effects { M.Store[M.Wrap[Int]] }) -> Int effects { m.Store[m.Wrap[Int]], Both } { f() }
fn main() {}
"#;
    let module = |key: &str, path: &str, source: &str| AnalysisModuleInput {
        key: key.into(),
        path: path.into(),
        source: source.into(),
    };
    let request = AnalysisRequest {
        document_version: 3,
        graph_generation: 4,
        modules: vec![
            module("@", "main.shiki", source),
            module("m", "m.shiki", library),
        ],
    };
    let answer = query_analysis_via_cli(dir.path(), &stage, &request);
    assert!(
        answer
            .diagnostics
            .iter()
            .all(|d| d.severity == "warning" && d.code == "SHK-W006"),
        "{:?}",
        answer.diagnostics
    );
    let symbol = |name: &str| answer.symbols.iter().find(|s| s.name == name).unwrap();
    let signature = |name: &str| symbol(name).signature.as_deref().unwrap_or("").to_owned();
    assert_eq!(symbol("read").effects, ["Both", "m.Store[m.Wrap[Int]]"]);
    assert_eq!(
        symbol("Both").effects,
        ["M.Tell[String]", "m.Store[Wrap[Int]]"]
    );
    let read = signature("read");
    assert!(read.contains("m.Store[m.Wrap[Int]]"), "{read}");
    assert_eq!(signature("get"), "fn() -> T effects { Store[T] }");
    assert_eq!(signature("put"), "fn(T) -> Unit effects { Store[T] }");
    assert_eq!(signature("Tell"), "fn(Wrap[T]) -> Int effects { Tell[T] }");
    let shown = format!("{:?} {:?}", answer.symbols, answer.types);
    assert!(!shown.contains("::"), "{shown}");
}

#[test]
fn analysis_query_returns_versioned_diagnostics_symbols_types_references_and_original_spans() {
    let Some(stage) = stage2_bin() else {
        eprintln!("skipping Stage 2 analysis query test (no Stage 2 binary)");
        return;
    };
    let dir = tempfile::tempdir().unwrap();

    // 1. Valid multi-module snapshot with symbols, types, and cross-module references.
    let helper_src = "module helper\npub fn add_one(n: Int) -> Int {\n  n + 1\n}\n";
    let main_src = "import helper\npub fn compute(x: Int) -> Int effects { Console } {\n  let y = helper.add_one(x)\n  println(y)\n  y\n}\n";
    let req = AnalysisRequest {
        document_version: 11,
        graph_generation: 37,
        modules: vec![
            AnalysisModuleInput {
                key: "@".into(),
                path: "src/main.shiki".into(),
                source: main_src.into(),
            },
            AnalysisModuleInput {
                key: "helper".into(),
                path: "src/helper.shiki".into(),
                source: helper_src.into(),
            },
        ],
    };
    let resp = query_analysis_via_cli(dir.path(), &stage, &req);
    assert_eq!(resp.schema_version, QUERY_SCHEMA_VERSION);
    assert_eq!(resp.document_version, 11);
    assert_eq!(resp.graph_generation, 37);
    assert!(
        resp.diagnostics.is_empty(),
        "unexpected diagnostics: {:?}",
        resp.diagnostics
    );
    assert_eq!(resp.files.len(), 2);

    let compute_sym = resp
        .symbols
        .iter()
        .find(|s| s.name == "compute" && s.file == 0)
        .expect("compute symbol");
    assert_eq!(compute_sym.kind, "function");
    assert_eq!(compute_sym.visibility, "public");
    assert_eq!(compute_sym.effects, vec!["Console"]);
    assert_eq!(
        &main_src[compute_sym.selection_range.start..compute_sym.selection_range.end],
        "compute"
    );
    assert!(compute_sym.range.start < compute_sym.selection_range.start);
    assert!(compute_sym.range.end > compute_sym.selection_range.end);

    let add_one_sym = resp
        .symbols
        .iter()
        .find(|s| s.name == "add_one" && s.file == 1)
        .expect("add_one symbol");
    assert_eq!(
        &helper_src[add_one_sym.selection_range.start..add_one_sym.selection_range.end],
        "add_one"
    );

    assert!(
        resp.types.iter().any(|t| t.span.file == 0
            && &main_src[t.span.start..t.span.end] == "x"
            && t.ty == "Int")
    );
    assert!(resp.types.iter().any(|t| {
        t.span.file == 0
            && &main_src[t.span.start..t.span.end] == "helper.add_one(x)"
            && t.ty == "Int"
    }));

    let add_one_refs = resp
        .references
        .iter()
        .find(|g| {
            g.definition.file == 1 && &helper_src[g.definition.start..g.definition.end] == "add_one"
        })
        .expect("add_one reference group");
    assert!(
        add_one_refs
            .references
            .iter()
            .any(|r| { r.file == 0 && main_src[r.start..r.end].contains("add_one") })
    );

    if let Some(bin) = &stage {
        let direct = stage2_query::query_analysis_with_binary(bin, &req).unwrap();
        assert_eq!(direct, resp);
    }

    // 2. Diagnostics with genuine `related` spans and `suggestedFixes`!
    let diag_src = r#"pub fn typo(total: Int) -> Int {
  totl
}

pub fn discarded() {
  let xs = [1]
  xs.push(2)
  ()
}

pub fn missing_eff() {
  println("hi")
}
"#;
    let diag_req = AnalysisRequest {
        document_version: 2,
        graph_generation: 5,
        modules: vec![AnalysisModuleInput {
            key: "@".into(),
            path: "src/diag.shiki".into(),
            source: diag_src.into(),
        }],
    };
    let diag_resp = query_analysis_via_cli(dir.path(), &stage, &diag_req);
    assert_eq!(diag_resp.document_version, 2);
    assert_eq!(diag_resp.graph_generation, 5);

    let n001 = diag_resp
        .diagnostics
        .iter()
        .find(|d| d.code == "SHK-N001")
        .expect("SHK-N001 diagnostic");
    let n001_span = n001.span.as_ref().unwrap();
    assert_eq!(&diag_src[n001_span.start..n001_span.end], "totl");
    assert!(
        n001.related.iter().any(|r| {
            r.message.contains("total") && &diag_src[r.span.start..r.span.end] == "total"
        }),
        "expected related span for 'total', got {:?}",
        n001.related
    );
    assert!(
        n001.suggested_fixes.iter().any(|f| {
            f.title.contains("total")
                && f.edits.len() == 1
                && &diag_src[f.edits[0].span.start..f.edits[0].span.end] == "totl"
                && f.edits[0].replacement == "total"
        }),
        "expected suggestedFix replacing 'totl' with 'total', got {:?}",
        n001.suggested_fixes
    );

    let t015 = diag_resp
        .diagnostics
        .iter()
        .find(|d| d.code == "SHK-T015")
        .expect("SHK-T015 diagnostic");
    let t015_span = t015.span.as_ref().unwrap();
    assert_eq!(&diag_src[t015_span.start..t015_span.end], "xs.push(2)");
    assert!(
        t015.suggested_fixes.iter().any(|f| {
            f.edits.len() == 1
                && f.edits[0].span.start == t015_span.start
                && f.edits[0].replacement == "let _ = "
        }),
        "expected suggestedFix for SHK-T015, got {:?}",
        t015.suggested_fixes
    );

    let e001 = diag_resp
        .diagnostics
        .iter()
        .find(|d| d.code == "SHK-E001")
        .expect("SHK-E001 diagnostic");
    assert!(
        e001.related
            .iter()
            .any(|r| &diag_src[r.span.start..r.span.end] == "missing_eff"),
        "expected related span pointing to missing_eff, got {:?}",
        e001.related
    );
    assert!(
        e001.suggested_fixes.iter().any(|f| {
            f.edits.len() == 1
                && f.edits[0].replacement.contains("effects { Console }")
                && &diag_src[f.edits[0].span.start..f.edits[0].span.start + 1] == "{"
        }),
        "expected suggestedFix adding effects {{ Console }}, got {:?}",
        e001.suggested_fixes
    );

    // 3. Original-source UTF-8 byte spans & P2 Finding 5 (no leaked synthetic symbols/types, full Method range)!
    let transform_src = r#"// 日本語コメントでマルチバイト UTF-8 を検証
@derive(Eq, Display, Ord, Default)
pub struct Point {
  pub x: Int,
  pub y: Int,
}

pub newtype Meters = Int

macro double_it(v: Int) -> Int {
  v + v
}

pub trait Base[T] {
  fn base(self: Self, v: T) -> T
}

pub trait Show[T]: Base[T] {
  fn show(self: Self) -> T
}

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

impl Boxed {
  pub fn bump(self: Self) -> Int {
    self.n + 1
  }
}

pub fn outer_with_nested(x: Int) -> Int {
  const LIMIT: Int = 7
  fn inner(y: Int) -> Int {
    y + LIMIT
  }
  inner(x)
}

pub fn run_dyn(s: dyn Show[Int]) -> Int {
  let b: dyn Base[Int] = s
  b.base(7)
}

pub fn macro_err(a: Int) -> String {
  let bad: String = double_it!(a)
  bad
}
"#;
    let tf_req = AnalysisRequest {
        document_version: 99,
        graph_generation: 100,
        modules: vec![AnalysisModuleInput {
            key: "@".into(),
            path: "src/transform.shiki".into(),
            source: transform_src.into(),
        }],
    };
    let tf_resp = query_analysis_via_cli(dir.path(), &stage, &tf_req);
    assert_eq!(tf_resp.document_version, 99);
    assert_eq!(tf_resp.graph_generation, 100);

    // Verify ZERO synthetic symbol leaks (`ShikiObjectInstance`, `outer$inner`, `LIMIT%0`, synthetic newtype `value`).
    for sym in &tf_resp.symbols {
        assert!(
            !sym.name.starts_with("ShikiObjectInstance"),
            "leaked ShikiObjectInstance symbol: {:?}",
            sym
        );
        assert!(
            !sym.name.contains('$'),
            "leaked mangled nested function symbol: {:?}",
            sym
        );
        assert!(
            !sym.name.contains('%'),
            "leaked mangled local const symbol: {:?}",
            sym
        );
        assert_ne!(
            sym.name, "value",
            "leaked synthetic newtype `value` getter symbol: {:?}",
            sym
        );
        if let Some(sig) = &sym.signature {
            assert!(
                !sig.contains("ShikiObjectInstance"),
                "leaked ShikiObjectInstance in symbol signature: {sig}"
            );
        }
        assert!(
            transform_src.is_char_boundary(sym.selection_range.start)
                && transform_src.is_char_boundary(sym.selection_range.end)
                && sym.selection_range.end <= transform_src.len(),
            "symbol {:?} selection_range out of original UTF-8 bounds",
            sym
        );
        assert_eq!(
            &transform_src[sym.selection_range.start..sym.selection_range.end],
            sym.name,
            "symbol selection_range must slice exact original source identifier"
        );
    }

    // Verify `Meters` appears once with kind "newtype" (no duplicate synthetic constructor).
    let meters_syms: Vec<_> = tf_resp
        .symbols
        .iter()
        .filter(|s| s.name == "Meters")
        .collect();
    assert_eq!(
        meters_syms.len(),
        1,
        "expected exactly 1 symbol for newtype Meters, got {:?}",
        meters_syms
    );
    assert_eq!(meters_syms[0].kind, "newtype");

    // Verify `bump` method `range` spans the full method declaration (strictly larger than `selectionRange`).
    let bump_sym = tf_resp
        .symbols
        .iter()
        .find(|s| s.name == "bump" && s.kind == "method")
        .expect("bump method symbol");
    assert!(
        bump_sym.range.start < bump_sym.selection_range.start
            && bump_sym.range.end > bump_sym.selection_range.end,
        "expected full Method CST range for bump, got range={:?} selection={:?}",
        bump_sym.range,
        bump_sym.selection_range
    );

    // Verify `run_dyn` signature and `types` map `ShikiObjectInstance*` back to `dyn Show[Int]` / `dyn Base[Int]`.
    let run_dyn_sym = tf_resp
        .symbols
        .iter()
        .find(|s| s.name == "run_dyn")
        .expect("run_dyn symbol");
    assert!(
        run_dyn_sym
            .signature
            .as_deref()
            .is_some_and(|sig| sig.contains("dyn Show[Int]")),
        "expected restored `dyn Show[Int]` in run_dyn signature, got {:?}",
        run_dyn_sym.signature
    );
    for ty in &tf_resp.types {
        assert!(
            !ty.ty.contains("ShikiObjectInstance"),
            "leaked internal ShikiObjectInstance type name: {:?}",
            ty
        );
        assert!(
            transform_src.is_char_boundary(ty.span.start)
                && transform_src.is_char_boundary(ty.span.end)
                && ty.span.end <= transform_src.len(),
            "type span {:?} not valid in original UTF-8 source",
            ty
        );
    }
    assert!(
        tf_resp.types.iter().any(|t| t.ty == "dyn Show[Int]"),
        "expected restored `dyn Show[Int]` in types"
    );
    assert!(
        tf_resp.types.iter().any(|t| t.ty == "dyn Base[Int]"),
        "expected restored `dyn Base[Int]` in types"
    );

    // Diagnostic from macro expansion must map back to original `double_it!(a)` call site!
    let macro_diag = tf_resp
        .diagnostics
        .iter()
        .find(|d| d.code == "SHK-T001")
        .expect("expected SHK-T001 from double_it! macro expansion");
    let mspan = macro_diag.span.as_ref().unwrap();
    let slice = &transform_src[mspan.start..mspan.end];
    assert!(
        slice.contains("double_it!") || slice == "a",
        "expected macro diagnostic span to map to original call site, got {slice:?} ({:?})",
        mspan
    );

    for group in &tf_resp.references {
        assert!(
            transform_src.is_char_boundary(group.definition.start)
                && transform_src.is_char_boundary(group.definition.end)
                && group.definition.end <= transform_src.len()
        );
        for r in &group.references {
            assert!(
                transform_src.is_char_boundary(r.start)
                    && transform_src.is_char_boundary(r.end)
                    && r.end <= transform_src.len()
            );
        }
    }
}
