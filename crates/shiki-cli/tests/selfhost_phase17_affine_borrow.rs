//! Phase 17.3c integration & parity tests (ADR 0401, #727):
//! - `affine + invariant` combination (valid copyable-field predicate, `try_from`
//!   success & failure ownership, rejected non-copy field move/reference and
//!   effectful calls in invariant, Stage 0-only `SHK-B002`)
//! - Direct synchronous `local` non-moving borrow of `affine` values (multiple
//!   `inspect` calls + re-borrowing + `local self` + loop borrow + final `consume`,
//!   rejected move/field-extract/reassign/forward-to-owner/escape, rejected
//!   same-call borrow/consume aliasing in both orders, excluded `async`/`dyn`/`extern`)
//! - Stage 2-emitted `Result` discard lint (`SHK-W011` / `unused_result`) via
//!   both `shiki analysis` and `shiki lint` (user pure fn, user effectful fn,
//!   builtin effectful fn, `let _ = ...`, `ignore(...)`, `?`, `// shiki-allow`,
//!   `[lint]` severity config)
//! - Cross-target execution parity (Core VM, Native Core, WasmGC, JS Core) with
//!   strict direct Stage 2 trace verification (`frontend == "stage2"`,
//!   `actualRoute == "core"`, zero handoff/fallback).
#![cfg(not(target_family = "wasm"))]

use serde_json::{Value, json};
use shiki_compiler::stage2_query::{
    self, AnalysisModuleInput, AnalysisRequest, AnalysisResponse, QUERY_SCHEMA_VERSION,
};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
};

fn stage2_bin() -> Option<Option<PathBuf>> {
    let found = if cfg!(shiki_embedded_stage2) {
        Some(None)
    } else {
        std::env::var_os("SHIKI_TEST_STAGE2")
            .or_else(|| std::env::var_os("SHIKI_STAGE2_BIN"))
            .map(|s| Some(fs::canonicalize(s).expect("Stage 2 binary path")))
    };
    if found.is_none() && std::env::var("SHIKI_REQUIRE_STAGE2_TESTS").as_deref() == Ok("1") {
        panic!("SHIKI_REQUIRE_STAGE2_TESTS=1 is set but no Stage 2 binary was provided");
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

fn check_stage2_code(dir: &Path, stage: &Option<PathBuf>, name: &str, src: &str, expected: &str) {
    let file = dir.join(format!("{name}.shiki"));
    fs::write(&file, src).unwrap();
    let out = run_stage2(dir, stage, &["check", file.to_str().unwrap()]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    if expected == "OK" {
        assert!(
            out.status.success(),
            "{name}: expected check to succeed, got:\n{stderr}"
        );
    } else {
        assert!(
            !out.status.success(),
            "{name}: expected failure {expected}, but check succeeded"
        );
        assert!(
            stderr.contains(expected),
            "{name}: expected diagnostic {expected}, got:\n{stderr}"
        );
    }
}

fn query_analysis(
    dir: &Path,
    stage: &Option<PathBuf>,
    modules: &[(&str, &str, &str)],
) -> AnalysisResponse {
    let req = AnalysisRequest {
        document_version: 1,
        graph_generation: 1,
        modules: modules
            .iter()
            .map(|(key, path, source)| AnalysisModuleInput {
                key: (*key).to_owned(),
                path: (*path).to_owned(),
                source: (*source).to_owned(),
            })
            .collect(),
    };
    let payload = json!({
        "schemaVersion": QUERY_SCHEMA_VERSION,
        "documentVersion": req.document_version,
        "graphGeneration": req.graph_generation,
        "modules": req.modules.iter().map(|m| json!({
            "key": m.key,
            "path": m.path,
            "source": m.source,
        })).collect::<Vec<_>>(),
    })
    .to_string();
    let mut child = shiki_cmd(dir, stage.as_deref())
        .arg("analysis")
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
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "shiki analysis failed:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8(out.stdout).unwrap();
    stage2_query::parse_analysis_response(&stdout, req.document_version, req.graph_generation)
        .unwrap_or_else(|e| panic!("invalid analysis response: {e}\nraw={stdout}"))
}

fn assert_direct_stage2_core_trace(
    trace_path: &Path,
    label: &str,
    expected_command: &str,
    expected_target: &str,
) {
    assert!(
        trace_path.is_file(),
        "{label}: expected SHIKI_PIPELINE_TRACE file at {}",
        trace_path.display()
    );
    let text = fs::read_to_string(trace_path).unwrap();
    let rows: Vec<Value> = text
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| {
            serde_json::from_str(l).unwrap_or_else(|e| panic!("{label}: bad trace JSON {e}: {l}"))
        })
        .collect();
    assert!(!rows.is_empty(), "{label}: trace file was empty");
    for row in &rows {
        assert_eq!(
            row["frontend"], "stage2",
            "{label}: expected frontend=stage2, got {row}"
        );
        assert_eq!(
            row["actualRoute"], "core",
            "{label}: expected actualRoute=core, got {row}"
        );
        assert_eq!(
            row["command"], expected_command,
            "{label}: expected command={expected_command}, got {row}"
        );
        assert_eq!(
            row["target"], expected_target,
            "{label}: expected target={expected_target}, got {row}"
        );
        if expected_command == "run" {
            let events = row
                .get("events")
                .and_then(|e| e.as_array())
                .unwrap_or_else(|| panic!("{label}: expected events array in trace row: {row}"));
            for e in events {
                let kind = e
                    .get("event")
                    .and_then(|k| k.as_str())
                    .unwrap_or_else(|| panic!("{label}: trace event missing string `event`: {e}"));
                assert!(
                    !kind.is_empty(),
                    "{label}: trace event had empty `event` string in {row}"
                );
                assert!(
                    kind != "handoff" && kind != "fallback" && kind != "unsupported",
                    "{label}: unexpected trace event {kind:?} in {row}"
                );
            }
        } else {
            assert!(
                row["reason"].is_null(),
                "{label}: expected null reason on direct build trace row, got {row}"
            );
            if let Some(events) = row.get("events").and_then(|e| e.as_array()) {
                for e in events {
                    let kind = e.get("event").and_then(|k| k.as_str()).unwrap_or_else(|| {
                        panic!("{label}: trace event missing string `event`: {e}")
                    });
                    assert!(
                        !kind.is_empty()
                            && kind != "handoff"
                            && kind != "fallback"
                            && kind != "unsupported",
                        "{label}: unexpected trace event {kind:?} in {row}"
                    );
                }
            }
        }
    }
}

#[test]
fn affine_plus_invariant_positive_negative_and_stage0_fail_closed() {
    let Some(stage) = stage2_bin() else {
        eprintln!("skipping Stage 2 test (no Stage 2 binary)");
        return;
    };
    let dir = tempfile::tempdir().unwrap();

    // 1. Valid copyable-field predicate + try_from success & failure ownership.
    let valid_src = r#"affine struct Token {
  code: Int,
}

affine struct Vault {
  tok: Token,
  level: Int,
  invariant level > 0,
}

fn close_vault(v: Vault) -> Int {
  v.level + v.tok.code
}

fn main() effects { Console } {
  let t1 = Token { code: 10 }
  match Vault.try_from(t1, 5) {
    Ok(v) => println(close_vault(v)),
    Err(e) => println(e),
  }
  let t2 = Token { code: 20 }
  match Vault.try_from(t2, 0) {
    Ok(v) => println(close_vault(v)),
    Err(e) => println(e),
  }
}
"#;
    let valid_path = dir.path().join("valid_inv.shiki");
    fs::write(&valid_path, valid_src).unwrap();
    let out = run_stage2(dir.path(), &stage, &["run", valid_path.to_str().unwrap()]);
    assert!(
        out.status.success(),
        "valid affine+invariant failed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        "15\nVault invariant failed\n"
    );

    // 2. Ownership on try_from failure: reusing `t` after `Vault.try_from(t, 0)` is rejected.
    let reuse_after_try_from_err = r#"affine struct Token { code: Int }
affine struct Vault {
  tok: Token,
  level: Int,
  invariant level > 0,
}
fn drop_tok(t: Token) -> Int { t.code }
fn main() -> Int {
  let t = Token { code: 1 }
  match Vault.try_from(t, 0) {
    Ok(v) => v.level,
    Err(_) => drop_tok(t),
  }
}
"#;
    check_stage2_code(
        dir.path(),
        &stage,
        "reuse_after_try_from_err",
        reuse_after_try_from_err,
        "SHK-T013",
    );

    // 3. Reject consuming or inspecting affine (non-copy) fields inside invariant.
    let inv_move = r#"affine struct Token { code: Int }
fn eat(t: Token) -> Bool { t.code > 0 }
affine struct Bad {
  tok: Token,
  invariant eat(tok),
}
fn main() {}
"#;
    check_stage2_code(dir.path(), &stage, "inv_move", inv_move, "SHK-T013");

    let inv_field = r#"affine struct Token { code: Int }
affine struct Bad {
  tok: Token,
  invariant tok.code > 0,
}
fn main() {}
"#;
    check_stage2_code(dir.path(), &stage, "inv_field", inv_field, "SHK-T013");

    let inv_local_borrow = r#"affine struct Token { code: Int }
fn peek(local t: Token) -> Bool { t.code > 0 }
affine struct Bad {
  tok: Token,
  invariant peek(tok),
}
fn main() {}
"#;
    check_stage2_code(
        dir.path(),
        &stage,
        "inv_local_borrow",
        inv_local_borrow,
        "SHK-T013",
    );

    // 4. Reject effectful calls inside affine struct invariant.
    let inv_effect = r#"affine struct Bad {
  id: Int,
  invariant { println(id); id > 0 },
}
fn main() {}
"#;
    check_stage2_code(dir.path(), &stage, "inv_effect", inv_effect, "SHK-E001");

    // 5. Constant literal violating invariant is rejected statically (SHK-T012).
    let bad_lit = r#"affine struct Session {
  id: Int,
  invariant id > 0,
}
fn main() {
  let _ = Session { id: 0 }
}
"#;
    check_stage2_code(dir.path(), &stage, "bad_lit", bad_lit, "SHK-T012");

    // 5b. P1-1: Explicit `@derive(Default)` on `affine struct` with `invariant` MUST be rejected.
    let derive_affine = r#"@derive(Default)
affine struct Positive {
  id: Int,
  invariant id > 0,
}
fn main() {}
"#;
    check_stage2_code(
        dir.path(),
        &stage,
        "derive_affine",
        derive_affine,
        "SHK-T007",
    );

    // 5c. P2-2 & P2-3: Generic affine struct with invariant ignoring affine `T`
    // (including when a local binding shadows field `x`) accepts `Wrap.try_from(token, 1)`.
    let generic_wrap_src = r#"affine struct Token { code: Int }
affine struct Wrap[T] {
  x: T,
  n: Int,
  invariant n > 0,
}
affine struct ShadowWrap[T] {
  x: T,
  n: Int,
  invariant {
    let x = 1
    x > 0 && n > 0
  },
}
fn open_wrap(w: Wrap[Token]) -> Int {
  let n = w.n
  w.x.code + n
}
fn open_shadow(w: ShadowWrap[Token]) -> Int {
  let n = w.n
  w.x.code + n
}
fn main() effects { Console } {
  match Wrap.try_from(Token { code: 10 }, 5) {
    Ok(w) => println(open_wrap(w)),
    Err(e) => println(e),
  }
  match ShadowWrap.try_from(Token { code: 20 }, 7) {
    Ok(w) => println(open_shadow(w)),
    Err(e) => println(e),
  }
}
"#;
    let generic_wrap_path = dir.path().join("generic_wrap.shiki");
    fs::write(&generic_wrap_path, generic_wrap_src).unwrap();
    let gw_out = run_stage2(
        dir.path(),
        &stage,
        &["run", generic_wrap_path.to_str().unwrap()],
    );
    assert!(
        gw_out.status.success(),
        "generic Wrap.try_from / ShadowWrap.try_from failed:\n{}",
        String::from_utf8_lossy(&gw_out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&gw_out.stdout), "15\n27\n");

    // 6. Stage 0-only fails closed with SHK-B002 for affine+invariant AND local affine borrow.
    let s0_inv = run_stage0(dir.path(), &["check", valid_path.to_str().unwrap()]);
    assert!(!s0_inv.status.success());
    let s0_inv_err = String::from_utf8_lossy(&s0_inv.stderr);
    assert!(
        s0_inv_err.contains("SHK-B002"),
        "expected SHK-B002 on Stage 0 for affine+invariant, got:\n{s0_inv_err}"
    );

    let local_borrow_file = dir.path().join("local_borrow_s0.shiki");
    fs::write(
        &local_borrow_file,
        "affine struct Session { id: Int }\nfn inspect(local s: Session) -> Int { s.id }\nfn main() {}\n",
    )
    .unwrap();
    let s0_borrow = run_stage0(dir.path(), &["check", local_borrow_file.to_str().unwrap()]);
    assert!(!s0_borrow.status.success());
    let s0_borrow_err = String::from_utf8_lossy(&s0_borrow.stderr);
    assert!(
        s0_borrow_err.contains("SHK-B002"),
        "expected SHK-B002 on Stage 0 for local affine borrow, got:\n{s0_borrow_err}"
    );

    // Cross-module local affine borrow also fails closed with SHK-B002 on Stage 0.
    let cross_dir = dir.path().join("cross_s0");
    fs::create_dir_all(&cross_dir).unwrap();
    fs::write(
        cross_dir.join("handles.shiki"),
        "module handles\npub affine struct Handle { pub id: Int }\n",
    )
    .unwrap();
    fs::write(
        cross_dir.join("main.shiki"),
        "import handles\nfn inspect(local h: handles.Handle) -> Int { h.id }\nfn main() {}\n",
    )
    .unwrap();
    let s0_cross = run_stage0(&cross_dir, &["check", "main.shiki"]);
    assert!(!s0_cross.status.success());
    let s0_cross_err = String::from_utf8_lossy(&s0_cross.stderr);
    assert!(
        s0_cross_err.contains("SHK-B002"),
        "expected SHK-B002 on Stage 0 for cross-module local affine borrow, got:\n{s0_cross_err}"
    );

    // P1-5: Cross-module Stage 0 SHK-B002 must survive f-strings in BOTH importing
    // and defining modules!
    let fstr_imp_dir = dir.path().join("cross_s0_fstr_imp");
    fs::create_dir_all(&fstr_imp_dir).unwrap();
    fs::write(
        fstr_imp_dir.join("handles.shiki"),
        "module handles\npub affine struct Handle { pub id: Int }\n",
    )
    .unwrap();
    fs::write(
        fstr_imp_dir.join("main.shiki"),
        "import handles\nfn inspect(local h: handles.Handle) -> Int { let _ = f\"{h.id}\"\n h.id }\nfn main() {}\n",
    )
    .unwrap();
    let s0_fstr_imp = run_stage0(&fstr_imp_dir, &["check", "main.shiki"]);
    assert!(!s0_fstr_imp.status.success());
    let s0_fstr_imp_err = String::from_utf8_lossy(&s0_fstr_imp.stderr);
    assert!(
        s0_fstr_imp_err.contains("SHK-B002"),
        "expected SHK-B002 on Stage 0 when importing module uses f-string, got:\n{s0_fstr_imp_err}"
    );

    let fstr_def_dir = dir.path().join("cross_s0_fstr_def");
    fs::create_dir_all(&fstr_def_dir).unwrap();
    fs::write(
        fstr_def_dir.join("handles.shiki"),
        "module handles\npub affine struct Handle { pub id: Int }\npub fn label(n: Int) -> String { f\"h-{n}\" }\n",
    )
    .unwrap();
    fs::write(
        fstr_def_dir.join("main.shiki"),
        "import handles\ntype H = handles.Handle\nfn inspect(local h: H) -> Int { h.id }\nfn main() {}\n",
    )
    .unwrap();
    let s0_fstr_def = run_stage0(&fstr_def_dir, &["check", "main.shiki"]);
    assert!(!s0_fstr_def.status.success());
    let s0_fstr_def_err = String::from_utf8_lossy(&s0_fstr_def.stderr);
    assert!(
        s0_fstr_def_err.contains("SHK-B002"),
        "expected SHK-B002 on Stage 0 when defining module uses f-string, got:\n{s0_fstr_def_err}"
    );
}

#[test]
fn direct_sync_local_non_moving_borrow_rules_and_aliasing() {
    let Some(stage) = stage2_bin() else {
        eprintln!("skipping Stage 2 test (no Stage 2 binary)");
        return;
    };
    let dir = tempfile::tempdir().unwrap();

    // Positive: multiple inspect(h), forwarding local->local, local self method,
    // associated fn, loop borrow, pair of read-only borrows, then final consume(h).
    let ok_src = r#"affine struct Session {
  id: Int,
  label: String,
  invariant id > 0,
}

impl Session {
  fn peek(local self: Self) -> Int { self.id }
  fn assoc_len(local s: Session) -> Int { s.label.len() }
}

fn inspect(local s: Session) -> Int { s.id }
fn forward(local s: Session) -> Int { inspect(s) + s.peek() }
fn pair_read(local a: Session, local b: Session) -> Int { a.id + b.id }
fn consume(s: Session) -> Int { s.id + s.label.len() }

fn main() effects { Console } {
  let s = Session { id: 10, label: "ok" }
  let a = inspect(s)
  let b = forward(s)
  let c = Session.assoc_len(s)
  let d = pair_read(s, s)
  let mut acc = 0
  for _ in 0..<3 {
    acc += inspect(s)
  }
  let fin = consume(s)
  println(a + b + c + d + acc + fin)
}
"#;
    check_stage2_code(dir.path(), &stage, "borrow_ok", ok_src, "OK");

    // Negative: move out of borrowed local parameter.
    let base = r#"affine struct Inner { n: Int }
affine struct Handle {
  inner: Inner,
  id: Int,
}
fn consume(h: Handle) -> Int { h.id }
"#;
    check_stage2_code(
        dir.path(),
        &stage,
        "borrow_move_out",
        &format!(
            "{base}fn bad(local h: Handle) -> Int {{ let x = h\n consume(x) }}\nfn main() {{}}\n"
        ),
        "SHK-T013",
    );

    // Negative: extract owned (non-copy) field from borrowed local parameter.
    check_stage2_code(
        dir.path(),
        &stage,
        "borrow_extract_owned_field",
        &format!("{base}fn bad(local h: Handle) -> Inner {{ h.inner }}\nfn main() {{}}\n"),
        "SHK-T013",
    );

    // Negative: reassign borrowed local parameter.
    check_stage2_code(
        dir.path(),
        &stage,
        "borrow_reassign",
        &format!(
            "{base}fn bad(local h: Handle, other: Handle) -> Int {{ h = other\n h.id }}\nfn main() {{}}\n"
        ),
        "SHK-T004",
    );

    // Negative: `local mut` affine parameter cannot bypass read-only borrow.
    check_stage2_code(
        dir.path(),
        &stage,
        "borrow_local_mut",
        &format!("{base}fn bad(local mut h: Handle) -> Int {{ h.id }}\nfn main() {{}}\n"),
        "SHK-T013",
    );

    // Negative: forward borrowed parameter to function taking ownership (non-local).
    check_stage2_code(
        dir.path(),
        &stage,
        "borrow_forward_to_owner",
        &format!("{base}fn bad(local h: Handle) -> Int {{ consume(h) }}\nfn main() {{}}\n"),
        "SHK-T013",
    );

    // Negative: return / escape borrowed parameter.
    check_stage2_code(
        dir.path(),
        &stage,
        "borrow_return_escape",
        &format!("{base}fn bad(local h: Handle) -> Handle {{ h }}\nfn main() {{}}\n"),
        "SHK-T013",
    );
    check_stage2_code(
        dir.path(),
        &stage,
        "borrow_option_escape",
        &format!("{base}fn bad(local h: Handle) -> Option[Handle] {{ Some(h) }}\nfn main() {{}}\n"),
        "SHK-T013",
    );

    // Negative: same-call borrow/consume aliasing in BOTH argument orders + method receiver + reassign.
    let alias_base = r#"affine struct Session { id: Int }
impl Session {
  fn check_with(local self: Self, x: Int) -> Int { self.id + x }
}
fn consume(s: Session) -> Int { s.id }
fn inspect_and_use(local s: Session, n: Int) -> Int { s.id + n }
fn consume_first(n: Int, local s: Session) -> Int { n + s.id }
"#;
    check_stage2_code(
        dir.path(),
        &stage,
        "alias_borrow_then_consume",
        &format!(
            "{alias_base}fn main() {{ let h = Session {{ id: 1 }}\n let _ = inspect_and_use(h, consume(h)) }}\n"
        ),
        "SHK-T013",
    );
    check_stage2_code(
        dir.path(),
        &stage,
        "alias_consume_then_borrow",
        &format!(
            "{alias_base}fn main() {{ let h = Session {{ id: 1 }}\n let _ = consume_first(consume(h), h) }}\n"
        ),
        "SHK-T013",
    );
    check_stage2_code(
        dir.path(),
        &stage,
        "alias_method_self_and_consume",
        &format!(
            "{alias_base}fn main() {{ let h = Session {{ id: 1 }}\n let _ = h.check_with(consume(h)) }}\n"
        ),
        "SHK-T013",
    );
    check_stage2_code(
        dir.path(),
        &stage,
        "alias_borrow_then_consume_and_reassign",
        &format!(
            "{alias_base}fn main() {{ let mut h = Session {{ id: 1 }}\n let _ = inspect_and_use(h, {{ let x = consume(h)\n h = Session {{ id: 2 }}\n x }})\n let _ = consume(h) }}\n"
        ),
        "SHK-T013",
    );

    // Negative: excluded scopes (`async`, `dyn`, `extern "C"`).
    check_stage2_code(
        dir.path(),
        &stage,
        "exclude_async_local",
        "affine struct Session { id: Int }\nasync fn bad(local s: Session) -> Int effects { Async } { s.id }\nfn main() {}\n",
        "SHK-T016",
    );
    check_stage2_code(
        dir.path(),
        &stage,
        "exclude_dyn_local",
        r#"affine struct Session { id: Int }
trait Inspector { fn peek(self: Self, local s: Session) -> Int }
struct Reader {}
impl Inspector for Reader { fn peek(self: Reader, local s: Session) -> Int { s.id } }
fn run_dyn(v: dyn Inspector) -> Int {
  let s = Session { id: 3 }
  v.peek(s)
}
fn main() {}
"#,
        "SHK-T013",
    );
    check_stage2_code(
        dir.path(),
        &stage,
        "exclude_extern_c_local",
        "extern \"C\" fn bad_ffi(local x: Int) -> Int effects { Unsafe }\nfn main() {}\n",
        "SHK-T016",
    );

    // P0-1: Renamed trait impl receiver (`local receiver: Reader`) MUST NOT misalign
    // argument slots and turn an owning parameter `h: Handle` into a borrow.
    check_stage2_code(
        dir.path(),
        &stage,
        "renamed_trait_receiver_double_consume",
        r#"affine struct Handle { id: Int }
struct Reader { tag: Int }
fn consume(h: Handle) -> Int { h.id }
trait Sink {
  fn drain(local self: Self, h: Handle) -> Int
}
impl Sink for Reader {
  fn drain(local receiver: Reader, h: Handle) -> Int { receiver.tag + consume(h) }
}
fn main() -> Int {
  let r = Reader { tag: 1 }
  let h = Handle { id: 42 }
  let a = r.drain(h)
  let b = consume(h)
  a + b
}
"#,
        "SHK-T013",
    );

    // P2-1: Named arguments (in-order and reordered) preserve `local` borrow semantics.
    let named_src = r#"affine struct Handle { id: Int }
fn inspect(local h: Handle) -> Int { h.id }
fn pair(local a: Handle, b: Int) -> Int { a.id + b }
fn consume(h: Handle) -> Int { h.id }
fn main() effects { Console } {
  let h = Handle { id: 10 }
  let x = inspect(h: h)
  let y = pair(b: 5, a: h)
  let z = consume(h)
  println(x + y + z)
}
"#;
    let named_path = dir.path().join("named_borrow.shiki");
    fs::write(&named_path, named_src).unwrap();
    let named_out = run_stage2(dir.path(), &stage, &["run", named_path.to_str().unwrap()]);
    assert!(
        named_out.status.success(),
        "named argument local borrow failed:\n{}",
        String::from_utf8_lossy(&named_out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&named_out.stdout), "35\n");
}

#[test]
fn stage2_result_discard_lint_analysis_and_shiki_lint() {
    let Some(stage) = stage2_bin() else {
        eprintln!("skipping Stage 2 test (no Stage 2 binary)");
        return;
    };
    let dir = tempfile::tempdir().unwrap();

    // 1. Direct Stage 2 `analysis` query API emits SHK-W011 for:
    //    - user pure fn returning Result
    //    - user effectful fn returning Result
    //    - builtin effectful fn returning Result (`await Fs.write_text(...)`)
    //    - affine struct `try_from` returning Result
    //    and stays silent for `let _ = ...`, `ignore(...)`, `?`, and binding/match.
    let analysis_src = r#"affine struct Session {
  id: Int,
  invariant id > 0,
}

fn ignore[T](x: T) {}
fn user_pure(n: Int) -> Result[Int, String] { Ok(n) }
fn user_eff(n: Int) -> Result[Unit, String] effects { Console } {
  println(n)
  Ok(())
}

async fn demo() -> Result[Unit, String] effects { Async, Console, FileSystem } {
  user_pure(1)
  user_eff(2)
  await Fs.write_text("out.txt", "hello")
  Session.try_from(3)
  let _ = user_pure(4)
  let _ = user_eff(5)
  let _ = await Fs.write_text("out2.txt", "ok")
  let _ = Session.try_from(6)
  ignore(user_pure(7))
  let _v = user_pure(8)?
  match user_pure(9) {
    Ok(_) => (),
    Err(_) => (),
  }
  Ok(())
}

fn main() {}
"#;
    let resp = query_analysis(dir.path(), &stage, &[("@", "main.shiki", analysis_src)]);
    let w011: Vec<_> = resp
        .diagnostics
        .iter()
        .filter(|d| d.code == "SHK-W011")
        .collect();
    assert_eq!(
        w011.len(),
        4,
        "expected exactly 4 SHK-W011 warnings from Stage 2 analysis, got: {:#?}",
        resp.diagnostics
    );
    for d in &w011 {
        assert_eq!(d.severity, "warning");
        assert!(d.span.is_some());
        assert!(
            d.suggested_fixes
                .iter()
                .any(|f| f.edits.iter().any(|e| e.replacement == "let _ = ")),
            "expected let _ = suggestedFix on SHK-W011: {d:?}"
        );
    }

    // 2. `shiki lint` consumes Stage 2 warnings (user pure fn, user effectful fn,
    //    builtin effectful fn), silences `let _ = ...`, and honors `// shiki-allow SHK-W011`.
    let lint_src = r#"fn user_pure(n: Int) -> Result[Int, String] {
  Ok(n)
}

fn user_eff(n: Int) -> Result[Unit, String] effects { Console } {
  println(n)
  Ok(())
}

pub async fn demo() -> Result[Unit, String] effects { Async, Console, FileSystem } {
  user_pure(1)
  user_eff(2)
  await Fs.write_text("out.txt", "hi")
  let _ = user_pure(3)
  // shiki-allow SHK-W011 intentionally ignored in test
  user_pure(4)
  Ok(())
}

fn main() {}
"#;
    let lint_file = dir.path().join("lint_case.shiki");
    fs::write(&lint_file, lint_src).unwrap();
    let out = run_stage2(
        dir.path(),
        &stage,
        &["lint", "--format", "json", lint_file.to_str().unwrap()],
    );
    assert!(
        !out.status.success(),
        "shiki lint should fail on unsuppressed SHK-W011"
    );
    let report: Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
        panic!(
            "invalid lint JSON: {e}\nstdout={}\nstderr={}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        )
    });
    let diags = report["diagnostics"].as_array().unwrap();
    let w011_diags: Vec<_> = diags.iter().filter(|d| d["code"] == "SHK-W011").collect();
    assert_eq!(
        w011_diags.len(),
        3,
        "expected 3 unsuppressed SHK-W011 diagnostics in shiki lint, got: {report}"
    );
    let suppressed = report["suppressed"].as_array().unwrap();
    let w011_suppressed: Vec<_> = suppressed
        .iter()
        .filter(|d| d["code"] == "SHK-W011")
        .collect();
    assert_eq!(
        w011_suppressed.len(),
        1,
        "expected 1 suppressed SHK-W011 in shiki lint, got: {report}"
    );
    assert_eq!(
        w011_suppressed[0]["reason"],
        "intentionally ignored in test"
    );

    // 3. `[lint] unused_result = "allow"` in shiki.toml suppresses SHK-W011 cleanly.
    let pkg_dir = dir.path().join("pkg_allow");
    fs::create_dir_all(pkg_dir.join("src")).unwrap();
    fs::write(
        pkg_dir.join("shiki.toml"),
        "[package]\nname = \"allow_demo\"\nversion = \"0.1.0\"\n\n[lint]\nSHK-W002 = \"allow\"\nunused_result = \"allow\"\n",
    )
    .unwrap();
    fs::write(
        pkg_dir.join("src/main.shiki"),
        "fn work() -> Result[Int, String] { Ok(1) }\nfn main() {\n  work()\n  ()\n}\n",
    )
    .unwrap();
    let allow_out = run_stage2(&pkg_dir, &stage, &["lint", "."]);
    assert!(
        allow_out.status.success(),
        "expected [lint] unused_result = \"allow\" to pass:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&allow_out.stdout),
        String::from_utf8_lossy(&allow_out.stderr)
    );

    // 4. `shiki explain SHK-W011` succeeds.
    let explain = run_stage2(dir.path(), &stage, &["explain", "SHK-W011"]);
    assert!(
        explain.status.success(),
        "shiki explain SHK-W011 failed:\n{}",
        String::from_utf8_lossy(&explain.stderr)
    );
    assert!(String::from_utf8_lossy(&explain.stdout).contains("SHK-W011"));

    // 5. P1-6: `shiki lint` routes Stage 2 packages (`affine struct ... invariant` +
    //    discarded `Session.try_from(0)`) through Stage 2 analysis and emits SHK-W011
    //    instead of rejecting with SHK-B001.
    let s2_lint_file = dir.path().join("stage2_lint_session.shiki");
    fs::write(
        &s2_lint_file,
        r#"affine struct Session {
  id: Int,
  invariant id > 0,
}

fn main() {
  Session.try_from(0)
  ()
}
"#,
    )
    .unwrap();
    let s2_lint_out = run_stage2(
        dir.path(),
        &stage,
        &["lint", "--format", "json", s2_lint_file.to_str().unwrap()],
    );
    assert!(
        !s2_lint_out.status.success(),
        "expected Stage 2 lint to report unsuppressed SHK-W011"
    );
    let s2_report: Value = serde_json::from_slice(&s2_lint_out.stdout).unwrap_or_else(|e| {
        panic!(
            "expected JSON lint output (not SHK-B001): {e}\nstdout={}\nstderr={}",
            String::from_utf8_lossy(&s2_lint_out.stdout),
            String::from_utf8_lossy(&s2_lint_out.stderr)
        )
    });
    assert!(
        s2_report["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["code"] == "SHK-W011"),
        "expected SHK-W011 on Stage 2 affine+invariant package, got: {s2_report}"
    );

    // 6. P2-6: Discarded `if`, `match`, and method `Result` expressions emit SHK-W011.
    let expr_forms_src = r#"struct Boxed { n: Int }
impl Boxed {
  fn check(self: Self) -> Result[Int, String] { Ok(self.n) }
}
fn eff_ok(n: Int) -> Result[Int, String] effects { Console } {
  println(n)
  Ok(n)
}
fn main() effects { Console } {
  let b = Boxed { n: 1 }
  b.check()
  if true { eff_ok(1) } else { eff_ok(2) }
  match 1 {
    1 => eff_ok(3),
    _ => eff_ok(4),
  }
  ()
}
"#;
    let expr_resp = query_analysis(
        dir.path(),
        &stage,
        &[("@", "expr_forms.shiki", expr_forms_src)],
    );
    let expr_w011: Vec<_> = expr_resp
        .diagnostics
        .iter()
        .filter(|d| d.code == "SHK-W011")
        .collect();
    assert_eq!(
        expr_w011.len(),
        3,
        "expected 3 SHK-W011 warnings (method, if, match), got: {:#?}",
        expr_resp.diagnostics
    );

    // 7. P2-4 & P2-6: `shiki lint --fix` on a UTF-8 + multiline file applies `let _ = ` cleanly.
    let utf8_dir = dir.path().join("pkg_utf8_fix");
    fs::create_dir_all(utf8_dir.join("src")).unwrap();
    fs::write(
        utf8_dir.join("shiki.toml"),
        "[package]\nname = \"utf8_fix\"\nversion = \"0.1.0\"\n\n[lint]\nSHK-W002 = \"allow\"\n",
    )
    .unwrap();
    let utf8_src = r#"// 日本語コメント 🌙✨
fn greet(label: String) -> Result[String, String] {
  Ok(label)
}

fn main() {
  greet(
    "こんにちは世界🌍"
  )
  ()
}
"#;
    fs::write(utf8_dir.join("src/main.shiki"), utf8_src).unwrap();
    let fix_out = run_stage2(&utf8_dir, &stage, &["lint", "--fix", "."]);
    assert!(
        fix_out.status.success(),
        "shiki lint --fix failed on UTF-8 multiline file:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&fix_out.stdout),
        String::from_utf8_lossy(&fix_out.stderr)
    );
    let fixed_text = fs::read_to_string(utf8_dir.join("src/main.shiki")).unwrap();
    assert!(
        fixed_text.contains("let _ = greet("),
        "expected `let _ = greet(` after --fix, got:\n{fixed_text}"
    );
    assert!(
        fixed_text.contains("こんにちは世界🌍"),
        "expected multibyte UTF-8 preserved after --fix, got:\n{fixed_text}"
    );

    // 8. P2-6: `[lint]` severity `warn` exits 0 with warning; `deny` exits non-zero with error.
    for (sev, expect_success, expect_severity) in
        [("warn", true, "warning"), ("deny", false, "error")]
    {
        let sev_dir = dir.path().join(format!("pkg_sev_{sev}"));
        fs::create_dir_all(sev_dir.join("src")).unwrap();
        fs::write(
            sev_dir.join("shiki.toml"),
            format!(
                "[package]\nname = \"sev_{sev}\"\nversion = \"0.1.0\"\n\n[lint]\nSHK-W002 = \"allow\"\nunused_result = \"{sev}\"\n"
            ),
        )
        .unwrap();
        fs::write(
            sev_dir.join("src/main.shiki"),
            "fn work() -> Result[Int, String] { Ok(1) }\nfn main() {\n  work()\n  ()\n}\n",
        )
        .unwrap();
        let sev_out = run_stage2(&sev_dir, &stage, &["lint", "--format", "json", "."]);
        assert_eq!(
            sev_out.status.success(),
            expect_success,
            "severity={sev}: unexpected exit status:\nstdout={}\nstderr={}",
            String::from_utf8_lossy(&sev_out.stdout),
            String::from_utf8_lossy(&sev_out.stderr)
        );
        let rep: Value = serde_json::from_slice(&sev_out.stdout).unwrap();
        let arr = rep["files"]
            .as_array()
            .and_then(|a| a.first())
            .and_then(|o| o["diagnostics"].as_array())
            .unwrap_or_else(|| panic!("unexpected lint json: {rep}"));
        assert!(
            arr.iter()
                .any(|d| d["code"] == "SHK-W011" && d["severity"] == expect_severity),
            "severity={sev}: expected SHK-W011 with severity={expect_severity}, got: {rep}"
        );
    }

    // 9. P1-6: `query_analysis` transport failure MUST surface as SHK-B001 instead of silently passing!
    let err_dir = dir.path().join("pkg_query_err");
    fs::create_dir_all(err_dir.join("src")).unwrap();
    fs::write(
        err_dir.join("shiki.toml"),
        "[package]\nname = \"err_demo\"\nversion = \"0.1.0\"\n\n[lint]\nSHK-W002 = \"allow\"\nunused_result = \"deny\"\n",
    )
    .unwrap();
    fs::write(
        err_dir.join("src/main.shiki"),
        "fn work() -> Result[Int, String] { Ok(1) }\nfn main() {\n  work()\n  ()\n}\n",
    )
    .unwrap();
    let bad_bin = err_dir.join("broken_stage2");
    fs::write(&bad_bin, "#!/bin/sh\necho 'not json' >&2\nexit 1\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&bad_bin, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let broken_out = shiki_cmd(&err_dir, Some(&bad_bin))
        .args(["lint", "src/main.shiki"])
        .output()
        .unwrap();
    assert!(
        !broken_out.status.success(),
        "shiki lint must fail closed when Stage 2 query_analysis fails"
    );
    let broken_err = String::from_utf8_lossy(&broken_out.stderr);
    assert!(
        broken_err.contains("SHK-B001"),
        "expected SHK-B001 when Stage 2 query_analysis fails, got:\n{broken_err}"
    );
}

#[test]
fn cross_target_execution_parity_and_direct_stage2_core_trace() {
    let Some(stage) = stage2_bin() else {
        eprintln!("skipping Stage 2 cross-target test (no Stage 2 binary)");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let program = r#"affine struct Token {
  tag: Int,
}

affine struct Session {
  tok: Token,
  id: Int,
  name: String,
  invariant id > 0,
}

impl Session {
  fn peek_id(local self: Self) -> Int { self.id }
  fn name_len(local s: Session) -> Int { s.name.len() }
}

fn inspect(local s: Session) -> Int { s.id }
fn forward(local s: Session) -> Int { inspect(s) + s.peek_id() }
fn close(s: Session) -> Int {
  let id = s.id
  let nlen = s.name.len()
  id + nlen + s.tok.tag
}

fn main() effects { Console } {
  let bad_tok = Token { tag: 99 }
  match Session.try_from(bad_tok, 0, "nope") {
    Ok(s) => println(close(s)),
    Err(e) => println(e),
  }
  let good_tok = Token { tag: 5 }
  match Session.try_from(good_tok, 10, "shiki") {
    Ok(s) => {
      let a = inspect(s)
      let b = forward(s)
      let c = Session.name_len(s)
      let mut sum = 0
      for _ in 0..<3 {
        sum += s.peek_id()
      }
      let fin = close(s)
      println(a)
      println(b)
      println(c)
      println(sum)
      println(fin)
    },
    Err(e) => println(e),
  }
}
"#;
    let src_path = dir.path().join("parity.shiki");
    fs::write(&src_path, program).unwrap();
    let expected = "Session invariant failed\n10\n20\n5\n30\n20\n";

    let targets: &[(&str, &str, &[&str])] = &[
        ("core_vm", "interpreter", &["run", "parity.shiki"]),
        (
            "wasm_gc",
            "wasm-gc",
            &["run", "--target", "wasm-gc", "parity.shiki"],
        ),
        ("js_core", "js", &["run", "--target", "js", "parity.shiki"]),
    ];

    for (label, expected_target, args) in targets {
        let trace_path = dir.path().join(format!("trace_{label}.jsonl"));
        let mut cmd = shiki_cmd(dir.path(), stage.as_deref());
        cmd.env("SHIKI_PIPELINE_TRACE", &trace_path).args(*args);
        let out = cmd.output().unwrap();
        assert!(
            out.status.success(),
            "{label} ({args:?}) failed:\nstdout={}\nstderr={}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            expected,
            "{label}: stdout parity mismatch"
        );
        assert_direct_stage2_core_trace(&trace_path, label, "run", expected_target);
    }

    // Native Core: `build --target native` records `frontend == "stage2"` and
    // `actualRoute == "core"` in `SHIKI_PIPELINE_TRACE`; execute the built binary
    // and assert exact stdout parity.
    let native_exe = dir.path().join("parity_native");
    let native_trace = dir.path().join("trace_native_core.jsonl");
    let mut build_cmd = shiki_cmd(dir.path(), stage.as_deref());
    build_cmd.env("SHIKI_PIPELINE_TRACE", &native_trace).args([
        "build",
        "--target",
        "native",
        "parity.shiki",
        "-o",
        native_exe.to_str().unwrap(),
    ]);
    let build_out = build_cmd.output().unwrap();
    assert!(
        build_out.status.success(),
        "native_core build failed:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&build_out.stdout),
        String::from_utf8_lossy(&build_out.stderr)
    );
    assert_direct_stage2_core_trace(&native_trace, "native_core", "build", "native");
    let run_native = Command::new(&native_exe)
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        run_native.status.success(),
        "native_core binary failed:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&run_native.stdout),
        String::from_utf8_lossy(&run_native.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&run_native.stdout),
        expected,
        "native_core: stdout parity mismatch"
    );

    // P0-3: Generic affine struct literals MUST enforce invariants (SHK-R004) and
    // support multiple instantiations across ALL 4 targets (including JS Core!).
    let gen_ok = r#"affine struct Tagged[T] {
  value: T,
  level: Int,
  invariant level > 0,
}
fn open_i(t: Tagged[Int]) -> Int { t.value + t.level }
fn open_s(t: Tagged[String]) -> Int { t.value.len() + t.level }
fn main() effects { Console } {
  let a = Tagged { value: 40, level: 2 }
  let b = Tagged { value: "hi", level: 3 }
  println(open_i(a))
  println(open_s(b))
}
"#;
    let gen_ok_path = dir.path().join("gen_ok.shiki");
    fs::write(&gen_ok_path, gen_ok).unwrap();
    for (label, expected_target, args) in [
        ("gen_ok_vm", "interpreter", &["run", "gen_ok.shiki"][..]),
        (
            "gen_ok_wasm",
            "wasm-gc",
            &["run", "--target", "wasm-gc", "gen_ok.shiki"][..],
        ),
        (
            "gen_ok_js",
            "js",
            &["run", "--target", "js", "gen_ok.shiki"][..],
        ),
    ] {
        let trace = dir.path().join(format!("trace_{label}.jsonl"));
        let out = shiki_cmd(dir.path(), stage.as_deref())
            .env("SHIKI_PIPELINE_TRACE", &trace)
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{label} failed:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(String::from_utf8_lossy(&out.stdout), "42\n5\n");
        assert_direct_stage2_core_trace(&trace, label, "run", expected_target);
    }
    let gen_ok_exe = dir.path().join("gen_ok_native");
    let gen_ok_build = run_stage2(
        dir.path(),
        &stage,
        &[
            "build",
            "--target",
            "native",
            "gen_ok.shiki",
            "-o",
            gen_ok_exe.to_str().unwrap(),
        ],
    );
    assert!(
        gen_ok_build.status.success(),
        "gen_ok native build failed:\n{}",
        String::from_utf8_lossy(&gen_ok_build.stderr)
    );
    let gen_ok_native = Command::new(&gen_ok_exe).output().unwrap();
    assert!(gen_ok_native.status.success());
    assert_eq!(String::from_utf8_lossy(&gen_ok_native.stdout), "42\n5\n");

    // Runtime-computed invalid level (0) MUST trap with SHK-R004 on ALL 4 targets!
    let gen_bad = r#"affine struct Tagged[T] {
  value: T,
  level: Int,
  invariant level > 0,
}
fn zero() -> Int { 0 }
fn main() effects { Console } {
  let bad = Tagged { value: 42, level: zero() }
  println(bad.level)
}
"#;
    let gen_bad_path = dir.path().join("gen_bad.shiki");
    fs::write(&gen_bad_path, gen_bad).unwrap();
    for (label, args) in [
        ("gen_bad_vm", &["run", "gen_bad.shiki"][..]),
        (
            "gen_bad_wasm",
            &["run", "--target", "wasm-gc", "gen_bad.shiki"][..],
        ),
        (
            "gen_bad_js",
            &["run", "--target", "js", "gen_bad.shiki"][..],
        ),
    ] {
        let out = run_stage2(dir.path(), &stage, args);
        assert!(
            !out.status.success(),
            "{label}: invalid generic affine literal unexpectedly succeeded!"
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("SHK-R004"),
            "{label}: expected SHK-R004 invariant trap, got:\n{stderr}"
        );
    }
    let gen_bad_exe = dir.path().join("gen_bad_native");
    let gen_bad_build = run_stage2(
        dir.path(),
        &stage,
        &[
            "build",
            "--target",
            "native",
            "gen_bad.shiki",
            "-o",
            gen_bad_exe.to_str().unwrap(),
        ],
    );
    assert!(
        gen_bad_build.status.success(),
        "gen_bad native build failed:\n{}",
        String::from_utf8_lossy(&gen_bad_build.stderr)
    );
    let gen_bad_native = Command::new(&gen_bad_exe).output().unwrap();
    assert!(!gen_bad_native.status.success());
    assert!(
        String::from_utf8_lossy(&gen_bad_native.stderr).contains("SHK-R004"),
        "gen_bad_native: expected SHK-R004, got:\n{}",
        String::from_utf8_lossy(&gen_bad_native.stderr)
    );

    // P1-4: Cross-module Stage B routing with qualified `handles.Handle` AND
    // transparent alias `type H = handles.Handle`, executed directly via Stage 2 Core.
    let cross_dir = dir.path().join("cross_stage_b");
    fs::create_dir_all(&cross_dir).unwrap();
    fs::write(
        cross_dir.join("handles.shiki"),
        "module handles\npub affine struct Handle { pub id: Int }\npub fn open(id: Int) -> Handle { Handle { id } }\n",
    )
    .unwrap();
    fs::write(
        cross_dir.join("main.shiki"),
        r#"import handles
type H = handles.Handle
fn peek_qualified(local h: handles.Handle) -> Int { h.id }
fn peek_alias(local h: H) -> Int { h.id }
fn close(h: H) -> Int { h.id }
fn main() effects { Console } {
  let h = handles.open(14)
  println(peek_qualified(h) + peek_alias(h) + close(h))
}
"#,
    )
    .unwrap();
    let cross_trace = cross_dir.join("trace_cross.jsonl");
    let cross_out = shiki_cmd(&cross_dir, stage.as_deref())
        .env("SHIKI_PIPELINE_TRACE", &cross_trace)
        .args(["run", "main.shiki"])
        .output()
        .unwrap();
    assert!(
        cross_out.status.success(),
        "cross-module local affine borrow failed:\n{}",
        String::from_utf8_lossy(&cross_out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&cross_out.stdout), "42\n");
    assert_direct_stage2_core_trace(&cross_trace, "cross_stage_b", "run", "interpreter");

    // Round 2 Fix 1: Stage B dependency-package `local` affine borrow detection.
    // `dep/src/lib.shiki` imports package-local `helper` (`dep.helper.Handle`) and
    // declares `pub fn peek(local h: helper.Handle) -> Int`. Stage B MUST classify
    // the package as `requires_stage2` (`local affine borrow`), so `--pipeline legacy`
    // refuses with SHK-B001 while direct Stage 2 Core executes cleanly.
    let dep_root = dir.path().join("dep_pkg_stage_b");
    let dep_dir = dep_root.join("dep");
    let app_dir = dep_root.join("app");
    fs::create_dir_all(dep_dir.join("src")).unwrap();
    fs::create_dir_all(app_dir.join("src")).unwrap();
    fs::write(
        dep_dir.join("shiki.toml"),
        "[package]\nname = \"dep\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    fs::write(
        dep_dir.join("src/helper.shiki"),
        "module helper\npub affine struct Handle { pub id: Int }\npub fn open(id: Int) -> Handle { Handle { id } }\npub fn close(h: Handle) -> Int { h.id }\n",
    )
    .unwrap();
    fs::write(
        dep_dir.join("src/lib.shiki"),
        "module lib\nimport helper\npub fn make(id: Int) -> helper.Handle { helper.open(id) }\npub fn peek(local h: helper.Handle) -> Int { h.id }\npub fn finish(h: helper.Handle) -> Int { helper.close(h) }\n",
    )
    .unwrap();
    fs::write(
        app_dir.join("shiki.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[dependencies]\ndep = { path = \"../dep\" }\n",
    )
    .unwrap();
    fs::write(
        app_dir.join("src/main.shiki"),
        "import dep\nfn main() effects { Console } {\n  let h = dep.make(21)\n  println(dep.peek(h) + dep.finish(h))\n}\n",
    )
    .unwrap();
    let dep_trace = dep_root.join("trace_dep.jsonl");
    let dep_run = shiki_cmd(&app_dir, stage.as_deref())
        .env("SHIKI_PIPELINE_TRACE", &dep_trace)
        .args(["run", "."])
        .output()
        .unwrap();
    assert!(
        dep_run.status.success(),
        "dependency-package local affine borrow run failed:\n{}",
        String::from_utf8_lossy(&dep_run.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&dep_run.stdout), "42\n");
    assert_direct_stage2_core_trace(&dep_trace, "dep_pkg_stage_b", "run", "interpreter");

    let dep_legacy = run_stage2(&app_dir, &stage, &["run", "--pipeline", "legacy", "."]);
    assert!(
        !dep_legacy.status.success(),
        "dependency-package local affine borrow must fail on --pipeline legacy"
    );
    let dep_legacy_err = String::from_utf8_lossy(&dep_legacy.stderr);
    assert!(
        dep_legacy_err.contains("SHK-B001") && dep_legacy_err.contains("local affine borrow"),
        "expected SHK-B001 local affine borrow on dep --pipeline legacy, got:\n{dep_legacy_err}"
    );
}
