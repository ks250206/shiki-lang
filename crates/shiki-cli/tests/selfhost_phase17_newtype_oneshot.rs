//! Phase 17 integration and 5-target parity tests for Issue #761 (ADR 0409):
//! - `affine newtype` / `linear newtype` (with `pub`, `pub(pkg)`, generics,
//!   bounds, and `where self ...` predicates)
//! - Auto-generated constructor / `try_from` / `.value(self)` and pattern
//!   destructuring, nominal separation, cross-module visibility & construction
//!   restrictions, `local` non-moving borrows, `local once` callbacks, `defer` /
//!   `errdefer`
//! - Standard generic one-shot wrappers `Oneshot[T]` (`affine`) and
//!   `MustConsume[T]` (`linear`) via prelude and `import std.oneshot`
//! - Stage 0-only `SHK-B002` fail-closed diagnostics
//! - Execution parity across Interpreter (Core VM), Native Core, WASI, WasmGC,
//!   and JS Core.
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
    if found.is_none() && std::env::var("SHIKI_REQUIRE_STAGE2_TESTS").as_deref() == Ok("1") {
        panic!("SHIKI_REQUIRE_STAGE2_TESTS=1 is set but no Stage 2 binary was provided");
    }
    if found.is_none() {
        eprintln!("skipping Stage 2 test (no Stage 2 binary)");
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
    shiki_cmd(dir, None)
        .env("SHIKI_FRONTEND", "stage0")
        .args(args)
        .output()
        .unwrap()
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn trace_rows(path: &Path, label: &str) -> Vec<Value> {
    let text = fs::read_to_string(path).unwrap_or_else(|e| panic!("{label}: no trace: {e}"));
    let rows: Vec<Value> = text
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).unwrap_or_else(|e| panic!("{label}: {e}: {l}")))
        .collect();
    assert!(!rows.is_empty(), "{label}: the trace is empty");
    rows
}

fn assert_direct_stage2_core_trace(path: &Path, label: &str, command: &str, target: &str) {
    for row in trace_rows(path, label) {
        assert_eq!(row["frontend"], "stage2", "{label}: {row}");
        assert_eq!(row["actualRoute"], "core", "{label}: {row}");
        assert_eq!(row["command"], command, "{label}: {row}");
        assert_eq!(row["target"], target, "{label}: {row}");
        let events = row.get("events").and_then(|e| e.as_array());
        if command == "run" {
            assert!(events.is_some(), "{label}: no events in {row}");
        } else {
            assert!(row["reason"].is_null(), "{label}: {row}");
        }
        for e in events.into_iter().flatten() {
            let kind = e["event"]
                .as_str()
                .unwrap_or_else(|| panic!("{label}: event without a name: {e}"));
            assert!(
                !matches!(kind, "" | "handoff" | "fallback" | "unsupported"),
                "{label}: unexpected event {kind:?} in {row}"
            );
        }
    }
}

fn check_case(
    dir: &Path,
    stage: &Option<PathBuf>,
    name: &str,
    source: &str,
    expected: Option<(&str, &str)>,
) {
    let file = dir.join(format!("{name}.shiki"));
    fs::write(&file, source).unwrap();
    let out = run_stage2(dir, stage, &["check", file.to_str().unwrap()]);
    let err = stderr(&out);
    match expected {
        None => assert!(out.status.success(), "{name}: expected OK, got:\n{err}"),
        Some((code, snippet)) => {
            assert!(
                !out.status.success() && err.contains(code) && err.contains(snippet),
                "{name}: expected {code} containing {snippet:?}, got:\n{err}"
            );
        }
    }
}

#[test]
fn affine_and_linear_newtype_typecheck_matrix() {
    let Some(stage) = stage2_bin() else { return };
    let dir = tempfile::tempdir().unwrap();

    // Positive: refined affine newtype, generic linear newtype with bounds,
    // `local` non-moving borrow, `local once` callback, defer/errdefer,
    // pattern destructuring, and `where` with parens/method calls.
    check_case(
        dir.path(),
        &stage,
        "p_full_matrix",
        r#"
pub affine newtype Nonce = String where self.len() > 0 && self.starts_with("n_")
pub linear newtype Token[T] = T
pub affine newtype Bounded[T: Eq] = T where self == self
pub affine newtype Pair[A, B] = (A, B)

fn observe(local n: Nonce) -> Int { 1 }
fn forward(local n: Nonce) -> Int { observe(n) }
fn each(local f: fn() -> Int) -> Int { f() + f() }
fn once(local once f: fn() -> Int) -> Int { f() }
fn step(ok: Bool) -> Result[Int, String] { if ok { Ok(1) } else { Err("fail") } }

impl Nonce {
  pub fn tag(local self: Self) -> Int { observe(self) }
}

fn with_defer(ok: Bool) -> Result[Int, String] {
  let tok = Token(10)
  defer { let _ = tok.value() }
  let x = step(ok)?
  Ok(x + 1)
}

fn with_errdefer(ok: Bool) -> Result[Int, String] {
  let tok = Token(20)
  errdefer { let _ = tok.value() }
  let x = step(ok)?
  Ok(tok.value() + x)
}

fn main() -> Result[Unit, String] {
  let n = Nonce.try_from("n_42")?
  let a = observe(n) + forward(n) + n.tag()
  let b = each(fn() { observe(n) })
  let s = n.value()
  let _ = a + b + s.len()

  let t1 = Token("hello")
  let Token(raw) = t1
  let _ = raw

  let t2 = Token(7)
  let c = once(fn() { t2.value() })
  let _ = c

  let eq_v = Bounded.try_from(9)?
  let _ = eq_v.value()

  let p = Pair((1, "two"))
  let (x, y) = p.value()
  let _ = x + y.len()

  let _ = with_defer(true)?
  let _ = with_errdefer(true)?
  Ok(())
}
"#,
        None,
    );

    // Negative: double use of affine newtype (.value() twice).
    check_case(
        dir.path(),
        &stage,
        "n_affine_double_value",
        r#"
affine newtype Nonce = String
fn main() {
  let n = Nonce("a")
  let _ = n.value()
  let _ = n.value()
}
"#,
        Some(("SHK-T013", "value already moved")),
    );

    // Negative: double use via destructure then .value().
    check_case(
        dir.path(),
        &stage,
        "n_affine_destructure_then_value",
        r#"
affine newtype Nonce = String
fn main() {
  let n = Nonce("a")
  let Nonce(s) = n
  let _ = s + n.value()
}
"#,
        Some(("SHK-T013", "value already moved")),
    );

    // Negative: direct construction bypass on refined newtype (`where`).
    check_case(
        dir.path(),
        &stage,
        "n_where_bypass",
        r#"
pub affine newtype Nonce = String where self.len() > 0
fn main() {
  let _ = Nonce("a")
}
"#,
        Some(("SHK-N001", "Nonce")),
    );

    // Negative: linear newtype unconsumed drop at scope end.
    check_case(
        dir.path(),
        &stage,
        "n_linear_drop",
        r#"
linear newtype Tok = Int
fn main() {
  let t = Tok(1)
  ()
}
"#,
        Some(("SHK-T013", "not consumed when its scope ends")),
    );

    // Negative: linear newtype discarded via `let _ = t`.
    check_case(
        dir.path(),
        &stage,
        "n_linear_wild",
        r#"
linear newtype Tok = Int
fn main() {
  let t = Tok(1)
  let _ = t
}
"#,
        Some(("SHK-T013", "`_` would drop")),
    );

    // Negative: linear newtype consumed only on one branch.
    check_case(
        dir.path(),
        &stage,
        "n_linear_branch",
        r#"
linear newtype Tok = Int
fn run(c: Bool) -> Int {
  let t = Tok(1)
  if c { let _ = t.value() }
  0
}
fn main() {}
"#,
        Some(("SHK-T013", "only some of the paths")),
    );

    // Negative: linear newtype not consumed before `?`.
    check_case(
        dir.path(),
        &stage,
        "n_linear_try_leak",
        r#"
linear newtype Tok = Int
fn step() -> Result[Int, String] { Err("x") }
fn run() -> Result[Int, String] {
  let t = Tok(1)
  let _ = step()?
  Ok(t.value())
}
fn main() {}
"#,
        Some(("SHK-T013", "not consumed before `?`")),
    );

    // Negative: linear newtype double consumption (defer + explicit .value()).
    check_case(
        dir.path(),
        &stage,
        "n_linear_defer_double",
        r#"
linear newtype Tok = Int
fn main() {
  let t = Tok(1)
  defer { let _ = t.value() }
  let _ = t.value()
}
"#,
        Some(("SHK-T013", "consumed twice")),
    );

    // Negative: nominal separation between distinct affine/linear newtypes over same base.
    check_case(
        dir.path(),
        &stage,
        "n_nominal_sep",
        r#"
affine newtype NonceA = String
affine newtype NonceB = String
fn take_b(b: NonceB) -> String { b.value() }
fn main() {
  let a = NonceA("x")
  let _ = take_b(a)
}
"#,
        Some(("SHK-T001", "NonceB")),
    );

    // Negative: moving out of `local` borrowed affine newtype via `.value()`.
    check_case(
        dir.path(),
        &stage,
        "n_local_move_value",
        r#"
affine newtype Nonce = String
fn bad(local n: Nonce) -> String { n.value() }
fn main() {}
"#,
        Some(("SHK-T013", "cannot move out of borrowed local")),
    );

    // Negative: escaping `local` borrowed affine newtype by returning it.
    check_case(
        dir.path(),
        &stage,
        "n_local_escape",
        r#"
affine newtype Nonce = String
fn bad(local n: Nonce) -> Nonce { n }
fn main() {}
"#,
        Some(("SHK-T013", "cannot move out of borrowed local")),
    );

    // Negative: same-call borrow/consume aliasing conflict.
    check_case(
        dir.path(),
        &stage,
        "n_local_alias_conflict",
        r#"
affine newtype Nonce = String
fn pair(local n: Nonce, s: String) -> Int { s.len() }
fn main() {
  let n = Nonce("x")
  let _ = pair(n, n.value())
}
"#,
        Some(("SHK-T013", "cannot borrow and move")),
    );

    // Negative: affine/non-copy inspection inside `where` predicate.
    check_case(
        dir.path(),
        &stage,
        "n_where_noncopy_self",
        r#"
affine struct Inner { id: Int }
affine newtype Bad = Inner where self.id > 0
fn main() {}
"#,
        Some(("SHK-T013", "copyable")),
    );

    // Negative: effectful `where` predicate rejected as impure.
    check_case(
        dir.path(),
        &stage,
        "n_where_effectful",
        r#"
affine newtype Bad = Int where { println(self); self > 0 }
fn main() {}
"#,
        Some(("SHK-E001", "Console")),
    );

    // Negative: generic refined newtype referencing `self` rejects affine `T`.
    check_case(
        dir.path(),
        &stage,
        "n_generic_where_reused",
        r#"
affine struct Handle { id: Int }
affine newtype Guarded[T] = T where { let _ = self; true }
fn main() {
  let _ = Guarded.try_from(Handle { id: 1 })
}
"#,
        Some(("SHK-T013", "copyable")),
    );

    // Negative: `@derive` on affine/linear newtype rejected with SHK-T007.
    check_case(
        dir.path(),
        &stage,
        "n_derive_affine",
        "@derive(Eq)\naffine newtype A = Int\nfn main() {}\n",
        Some(("SHK-T007", "copyable")),
    );
    check_case(
        dir.path(),
        &stage,
        "n_derive_linear",
        "@derive(Eq)\nlinear newtype L = Int\nfn main() {}\n",
        Some(("SHK-T007", "copyable")),
    );

    // Negative (P2-2): `try_from` used as a first-class function value cannot drop a linear arg.
    check_case(
        dir.path(),
        &stage,
        "n_try_from_fn_value_linear",
        r#"
linear struct Tx { id: Int }
const OPEN: Bool = false
linear newtype Gate = Tx where OPEN
fn f(tx: Tx) -> Option[Result[Gate, String]] { Some(tx).map(Gate.try_from) }
fn main() {}
"#,
        Some(("SHK-T013", "try_from")),
    );
}

#[test]
fn oneshot_and_must_consume_typecheck_matrix() {
    let Some(stage) = stage2_bin() else { return };
    let dir = tempfile::tempdir().unwrap();

    // Positive: prelude + explicit import, take/into_inner/value/map/destructuring,
    // wrapping affine and linear handles, and user shadowing.
    check_case(
        dir.path(),
        &stage,
        "p_oneshot_all",
        r#"
affine struct Handle { id: Int }
linear newtype Ticket = Int

fn main() {
  let o1 = Oneshot(10)
  let o2 = o1.map(fn(x: Int) -> Int { x * 3 })
  let a = o2.take()

  let o3 = Oneshot("ok")
  let b = o3.into_inner()

  let o4 = Oneshot(4)
  let c = o4.value()

  let o5 = Oneshot(5)
  let Oneshot(d) = o5

  // Affine Oneshot may be dropped unused.
  let _unused = Oneshot(99)

  // Wrapping an affine or linear handle.
  let oh = Oneshot(Handle { id: 7 })
  let h = oh.take()
  let ot = Oneshot(Ticket(8))
  let t = ot.take()

  // MustConsume (linear) consumed via take / into_inner / map / pattern.
  let m1 = MustConsume(1).map(fn(n: Int) -> Int { n + 2 })
  let m2 = MustConsume(3)
  let MustConsume(mv) = m2
  let _ = a + b.len() + c + d + h.id + t.value() + m1.take() + mv
}
"#,
        None,
    );

    // Positive: explicit `import std.oneshot` and selective import.
    check_case(
        dir.path(),
        &stage,
        "p_explicit_std_oneshot",
        r#"
import std.oneshot
fn main() {
  let o = oneshot.Oneshot(42)
  let oneshot.Oneshot(v) = o
  let m = oneshot.MustConsume(v + 1)
  let _ = m.take()
}
"#,
        None,
    );

    // Positive: user-defined `struct Oneshot` cleanly shadows prelude.
    check_case(
        dir.path(),
        &stage,
        "p_user_shadow_oneshot",
        r#"
struct Oneshot { x: Int }
fn main() {
  let o = Oneshot { x: 1 }
  let _ = o.x + o.x
}
"#,
        None,
    );

    // Negative: second use of Oneshot after take / map / destructure.
    check_case(
        dir.path(),
        &stage,
        "n_oneshot_double_take",
        "fn main() {\n  let o = Oneshot(1)\n  let _ = o.take() + o.take()\n}\n",
        Some(("SHK-T013", "value already moved")),
    );
    check_case(
        dir.path(),
        &stage,
        "n_oneshot_after_map",
        "fn main() {\n  let o = Oneshot(1)\n  let o2 = o.map(fn(x: Int) -> Int { x + 1 })\n  let _ = o.take() + o2.take()\n}\n",
        Some(("SHK-T013", "value already moved")),
    );

    // Negative: MustConsume dropped unused fails with SHK-T013.
    check_case(
        dir.path(),
        &stage,
        "n_must_consume_drop",
        "fn main() {\n  let m = MustConsume(42)\n  ()\n}\n",
        Some(("SHK-T013", "not consumed when its scope ends")),
    );

    // Negative: Oneshot wrapping a linear value is transitively linear (cannot drop).
    check_case(
        dir.path(),
        &stage,
        "n_oneshot_wrapping_linear_drop",
        "linear newtype Ticket = Int\nfn main() {\n  let o = Oneshot(Ticket(1))\n  ()\n}\n",
        Some(("SHK-T013", "not consumed when its scope ends")),
    );

    // Regression (P2-1): using only Oneshot does NOT turn on linear-only `strict` defer rules.
    check_case(
        dir.path(),
        &stage,
        "p_oneshot_without_strict_defer",
        r#"
fn f() -> Int {
  let o = Oneshot(1)
  defer { return 2 }
  o.take()
}
fn main() { let _ = f() }
"#,
        None,
    );
    check_case(
        dir.path(),
        &stage,
        "n_must_consume_enforces_strict_defer",
        r#"
fn f() -> Int {
  let m = MustConsume(1)
  defer { return 2 }
  m.take()
}
fn main() { let _ = f() }
"#,
        Some(("SHK-T013", "cannot leave a `defer`")),
    );
}

#[test]
fn cross_module_visibility_and_construction_restrictions() {
    let Some(stage) = stage2_bin() else { return };
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("vault.shiki"),
        r#"module vault

pub affine newtype PublicNonce = String where self.len() > 0
pub linear newtype PublicToken[T] = T
affine newtype PrivateSecret = String
affine newtype PrivateRefined = Int where self > 0

pub fn issue_secret() -> PrivateSecret { PrivateSecret("top-secret") }
"#,
    )
    .unwrap();

    // Positive: cross-module `try_from`, public unrefined constructor, `.value()`,
    // and cross-module pattern destructuring.
    fs::write(
        dir.path().join("ok_main.shiki"),
        r#"import vault

fn main() -> Result[Unit, String] {
  let n = vault.PublicNonce.try_from("ok")?
  let s = n.value()
  let n2 = vault.PublicNonce.try_from("ok2")?
  let vault.PublicNonce(s2) = n2
  let t = vault.PublicToken(s.len() + s2.len())
  let vault.PublicToken(k) = t
  let _ = k
  Ok(())
}
"#,
    )
    .unwrap();
    let ok = run_stage2(dir.path(), &stage, &["check", "ok_main.shiki"]);
    assert!(ok.status.success(), "{}", stderr(&ok));

    // Negative: bypassing `try_from` on cross-module refined affine newtype.
    fs::write(
        dir.path().join("bad_bypass.shiki"),
        "import vault\nfn main() { let _ = vault.PublicNonce(\"raw\") }\n",
    )
    .unwrap();
    let bad = run_stage2(dir.path(), &stage, &["check", "bad_bypass.shiki"]);
    assert!(!bad.status.success(), "expected bypass failure");
    assert!(stderr(&bad).contains("SHK-N001"), "{}", stderr(&bad));

    // Negative: calling private affine newtype constructor from another module.
    fs::write(
        dir.path().join("bad_private.shiki"),
        "import vault\nfn main() { let _ = vault.PrivateSecret(\"x\") }\n",
    )
    .unwrap();
    let bad = run_stage2(dir.path(), &stage, &["check", "bad_private.shiki"]);
    assert!(!bad.status.success(), "expected private ctor failure");
    assert!(stderr(&bad).contains("SHK-N004"), "{}", stderr(&bad));

    // Negative: calling private refined affine newtype `try_from` from another module.
    fs::write(
        dir.path().join("bad_private_try.shiki"),
        "import vault\nfn main() { let _ = vault.PrivateRefined.try_from(1) }\n",
    )
    .unwrap();
    let bad = run_stage2(dir.path(), &stage, &["check", "bad_private_try.shiki"]);
    assert!(!bad.status.success(), "expected private try_from failure");
    assert!(stderr(&bad).contains("SHK-N004"), "{}", stderr(&bad));

    // Negative: direct record literal on cross-module affine newtype.
    fs::write(
        dir.path().join("bad_record.shiki"),
        "import vault\nfn main() { let _ = vault.PublicNonce {} }\n",
    )
    .unwrap();
    let bad = run_stage2(dir.path(), &stage, &["check", "bad_record.shiki"]);
    assert!(
        !bad.status.success(),
        "expected cross-module record failure"
    );
    assert!(stderr(&bad).contains("SHK-N004"), "{}", stderr(&bad));
}

#[test]
fn stage0_only_refuses_newtype_and_oneshot_with_shk_b002() {
    let dir = tempfile::tempdir().unwrap();
    for (name, src, reason) in [
        (
            "affine_nt",
            "pub affine newtype Nonce = String where self.len() > 0\nfn main() {}\n",
            "affine newtype declaration",
        ),
        (
            "linear_nt",
            "pub linear newtype Token[T] = T\nfn main() {}\n",
            "linear type declaration",
        ),
        (
            "oneshot_prelude",
            "fn main() { let o = Oneshot(1)\n let _ = o.take() }\n",
            "standard one-shot wrapper",
        ),
        (
            "must_consume_prelude",
            "fn main() { let m = MustConsume(1)\n let _ = m.take() }\n",
            "standard one-shot wrapper",
        ),
        (
            "std_oneshot_import",
            "import std.oneshot\nfn main() { let o = oneshot.Oneshot(1)\n let _ = o.take() }\n",
            "standard one-shot wrapper",
        ),
    ] {
        let file = dir.path().join(format!("{name}.shiki"));
        fs::write(&file, src).unwrap();
        let out = run_stage0(dir.path(), &["check", file.to_str().unwrap()]);
        let err = stderr(&out);
        assert!(!out.status.success(), "{name}: Stage 0 accepted it");
        assert!(
            err.contains("SHK-B002") && err.contains(reason),
            "{name}: expected SHK-B002 ({reason:?}), got:\n{err}"
        );
    }
}

#[test]
fn five_target_execution_parity() {
    let Some(stage) = stage2_bin() else { return };
    let dir = tempfile::tempdir().unwrap();
    let source = r#"
pub affine newtype Nonce = String where self.len() > 0
linear newtype Token[T] = T

fn observe(local n: Nonce) -> Int { 7 }

fn run_defer(fail: Bool) -> Result[Int, String] effects { Console } {
  let tok = Token("defer-tok")
  defer { println(tok.value()) }
  if fail { return Err("boom") }
  Ok(100)
}

fn run_errdefer(fail: Bool) -> Result[Int, String] effects { Console } {
  let tok = MustConsume("err-tok")
  errdefer { println(f"rollback:{tok.take()}") }
  if fail { return Err("rolled") }
  Ok(tok.take().len())
}

fn main() effects { Console } {
  match Nonce.try_from("") {
    Ok(_) => println("unexpected"),
    Err(e) => println(e),
  }
  match Nonce.try_from("nonce-1") {
    Ok(n) => {
      let seen = observe(n) + observe(n)
      println(f"{seen}:{n.value()}")
    },
    Err(e) => println(e),
  }

  let t = Token(21)
  let Token(tv) = t
  println(tv * 2)

  let o = Oneshot(5).map(fn(x: Int) -> Int { x * 4 + 1 })
  println(o.take())

  let o2 = Oneshot("inner")
  println(o2.into_inner())

  let o3 = Oneshot(99)
  let Oneshot(ov) = o3
  println(ov)

  let m = MustConsume(10).map(fn(x: Int) -> Int { x + 5 })
  println(m.take())

  println(run_defer(false))
  println(run_defer(true))
  println(run_errdefer(false))
  println(run_errdefer(true))
}
"#;
    let expected = "\
Nonce refinement failed
14:nonce-1
42
21
inner
99
15
defer-tok
Ok(100)
defer-tok
Err(\"boom\")
Ok(7)
rollback:err-tok
Err(\"rolled\")
";
    let file = "parity.shiki";
    fs::write(dir.path().join(file), source).unwrap();

    // 1. Interpreter (Core VM), 2. WasmGC, 3. JS Core
    let runs: [(&str, &[&str]); 3] = [
        ("interpreter", &["run"]),
        ("wasm-gc", &["run", "--target", "wasm-gc"]),
        ("js", &["run", "--target", "js"]),
    ];
    for (target, args) in runs {
        let label = format!("parity on {target}");
        let trace = dir.path().join(format!("{target}.jsonl"));
        let out = shiki_cmd(dir.path(), stage.as_deref())
            .env("SHIKI_PIPELINE_TRACE", &trace)
            .args(args)
            .arg(file)
            .output()
            .unwrap();
        assert!(out.status.success(), "{label}:\n{}", stderr(&out));
        assert_eq!(stdout(&out), expected, "{label}");
        assert_direct_stage2_core_trace(&trace, &label, "run", target);
    }

    // 4. Native Core
    {
        let label = "parity on native";
        let exe = dir.path().join("parity-native");
        let trace = dir.path().join("native.jsonl");
        let build = shiki_cmd(dir.path(), stage.as_deref())
            .env("SHIKI_PIPELINE_TRACE", &trace)
            .args(["build", "--target", "native", file, "-o"])
            .arg(&exe)
            .output()
            .unwrap();
        assert!(build.status.success(), "{label}:\n{}", stderr(&build));
        assert_direct_stage2_core_trace(&trace, label, "build", "native");
        let out = Command::new(&exe).output().unwrap();
        assert!(out.status.success(), "{label}:\n{}", stderr(&out));
        assert_eq!(stdout(&out), expected, "{label}");
    }

    // 5. WASI (`--target wasm`)
    {
        let label = "parity on wasi";
        let out = run_stage2(dir.path(), &stage, &["run", "--target", "wasm", file]);
        assert!(out.status.success(), "{label}:\n{}", stderr(&out));
        assert_eq!(stdout(&out), expected, "{label}");
    }
}

#[test]
fn fmt_and_lint_support_affine_linear_newtype_and_oneshot() {
    let Some(stage) = stage2_bin() else { return };
    let dir = tempfile::tempdir().unwrap();
    let src = "pub affine newtype Nonce = String where self.len() > 0\npub linear newtype Token[T] = T\n\nfn main() {\n  let o = Oneshot(1)\n  let _ = o.take()\n  let t = Token(2)\n  let _ = t.value()\n  Nonce.try_from(\"a\")\n  ()\n}\n";
    fs::write(dir.path().join("fmt_lint.shiki"), src).unwrap();

    let fmt = run_stage2(dir.path(), &stage, &["fmt", "--check", "fmt_lint.shiki"]);
    assert!(fmt.status.success(), "fmt --check:\n{}", stderr(&fmt));

    let lint = run_stage2(dir.path(), &stage, &["lint", "fmt_lint.shiki"]);
    let text = format!("{}{}", stdout(&lint), stderr(&lint));
    assert!(text.contains("SHK-W011"), "{text}");
    assert!(!text.contains("SHK-B"), "{text}");
}

#[test]
fn explicit_std_oneshot_import_and_shadowing_and_file_alignment() {
    let Some(stage) = stage2_bin() else { return };
    let dir = tempfile::tempdir().unwrap();

    // P2-3: explicit `import std.oneshot` runs both unqualified prelude names
    // and module-qualified names.
    fs::write(
        dir.path().join("explicit_exec.shiki"),
        r#"import std.oneshot

fn main() effects { Console } {
  let a = Oneshot(10).take()
  let b = oneshot.Oneshot(20).take()
  let c = MustConsume(30).take()
  let d = oneshot.MustConsume(40).take()
  println(a + b + c + d)
}
"#,
    )
    .unwrap();
    let exec = run_stage2(dir.path(), &stage, &["run", "explicit_exec.shiki"]);
    assert!(exec.status.success(), "{}", stderr(&exec));
    assert_eq!(stdout(&exec), "100\n");

    // P1-1: user enum variant `Oneshot` compiles cleanly on Stage 0 without false SHK-B002.
    fs::write(
        dir.path().join("timer_mode.shiki"),
        "enum TimerMode { Oneshot, Periodic }\nfn main() effects { Console } {\n  let m = TimerMode.Oneshot\n  println(match m { Oneshot => 1, Periodic => 2 })\n}\n",
    )
    .unwrap();
    let s0 = run_stage0(dir.path(), &["run", "timer_mode.shiki"]);
    assert!(s0.status.success(), "stage0 timer_mode:\n{}", stderr(&s0));
    assert_eq!(stdout(&s0), "1\n");

    // P2-4: Broadcast + Oneshot in one program keeps file IDs aligned.
    fs::write(
        dir.path().join("both.shiki"),
        "fn inspect(r: BroadcastRecv[Int]) -> Int {\n  let o = Oneshot(5)\n  match r { Item(n) => n + o.take(), Lagged(k) => k + o.take(), Closed => o.take() }\n}\nfn main() effects { Console } {\n  println(inspect(BroadcastRecv.Item(7)))\n}\n",
    )
    .unwrap();
    let both = run_stage2(dir.path(), &stage, &["run", "both.shiki"]);
    assert!(both.status.success(), "{}", stderr(&both));
    assert_eq!(stdout(&both), "12\n");

    // P2-4 & P2-5: multi-module package where module `a` uses Oneshot and
    // module `b` has a load error maps the error to `b.shiki` in both `check`
    // and the Stage 2 `analysis` query API (`order_mapper`).
    let qdir = tempfile::tempdir().unwrap();
    let a_src = "module a\npub fn get() -> Int { Oneshot(1).take() }\n";
    let b_src = "module b\nimport nonexistent_module_xyz\npub fn get() -> Int { 2 }\n";
    let main_src = "import a\nimport b\nfn main() { let _ = a.get() + b.get() }\n";
    fs::write(qdir.path().join("a.shiki"), a_src).unwrap();
    fs::write(qdir.path().join("b.shiki"), b_src).unwrap();
    fs::write(qdir.path().join("main.shiki"), main_src).unwrap();

    let check_err = run_stage2(qdir.path(), &stage, &["check", "main.shiki"]);
    let check_out = stderr(&check_err);
    assert!(!check_err.status.success(), "{check_out}");
    assert!(
        check_out.contains("b.shiki") && check_out.contains("SHK-I002"),
        "expected b.shiki SHK-I002, got:\n{check_out}"
    );

    let payload = serde_json::json!({
        "schemaVersion": 1,
        "documentVersion": 1,
        "graphGeneration": 1,
        "modules": [
            { "key": "@", "path": "main.shiki", "source": main_src },
            { "key": "a", "path": "a.shiki", "source": a_src },
            { "key": "b", "path": "b.shiki", "source": b_src },
        ]
    })
    .to_string();
    let mut query_cmd = shiki_cmd(qdir.path(), stage.as_deref());
    query_cmd
        .args(["analysis"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let mut child = query_cmd.spawn().unwrap();
    {
        use std::io::Write;
        child
            .stdin
            .as_mut()
            .unwrap()
            .write_all(payload.as_bytes())
            .unwrap();
    }
    let query_out = child.wait_with_output().unwrap();
    assert!(
        query_out.status.success(),
        "query analysis failed:\n{}",
        stderr(&query_out)
    );
    let resp: Value = serde_json::from_str(&stdout(&query_out)).unwrap();
    let diag = resp["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["code"] == "SHK-I002")
        .unwrap_or_else(|| panic!("expected SHK-I002 diagnostic, got: {resp}"));
    assert_eq!(
        diag["span"]["file"], 2,
        "expected SHK-I002 span mapped to b.shiki (file 2), got: {diag}"
    );
}

#[test]
fn pub_pkg_affine_newtype_visibility_across_packages() {
    let Some(stage) = stage2_bin() else { return };
    let dir = tempfile::tempdir().unwrap();
    let dep = dir.path().join("dep_pkg");
    let app = dir.path().join("app_pkg");
    fs::create_dir_all(dep.join("src")).unwrap();
    fs::create_dir_all(app.join("src")).unwrap();

    fs::write(
        dep.join("shiki.toml"),
        "[package]\nname = \"dep_pkg\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    fs::write(
        dep.join("src/secret.shiki"),
        "module secret\npub(pkg) affine newtype PkgNonce = Int\npub(pkg) linear newtype PkgTok = Int where self > 0\n",
    )
    .unwrap();
    fs::write(
        dep.join("src/lib.shiki"),
        "module lib\nimport secret\npub fn internal_ok() -> Result[Int, String] {\n  let n = secret.PkgNonce(7)\n  let t = secret.PkgTok.try_from(3)?\n  Ok(n.value() + t.value())\n}\n",
    )
    .unwrap();

    fs::write(
        app.join("shiki.toml"),
        "[package]\nname = \"app_pkg\"\nversion = \"0.1.0\"\n\n[dependencies]\ndep_pkg = { path = \"../dep_pkg\" }\n",
    )
    .unwrap();

    // Positive: calling dep_pkg's pub function that uses pub(pkg) affine/linear newtypes internally.
    fs::write(
        app.join("src/main.shiki"),
        "import dep_pkg\nfn main() effects { Console } { println(dep_pkg.internal_ok()) }\n",
    )
    .unwrap();
    let ok = run_stage2(&app, &stage, &["run", "src/main.shiki"]);
    assert!(ok.status.success(), "{}", stderr(&ok));
    assert_eq!(stdout(&ok), "Ok(10)\n");

    // Negative: external package cannot construct dep_pkg's pub(pkg) affine newtype.
    fs::write(
        app.join("src/main.shiki"),
        "import dep_pkg.secret\nfn main() { let _ = secret.PkgNonce(1) }\n",
    )
    .unwrap();
    let bad = run_stage2(&app, &stage, &["check", "src/main.shiki"]);
    assert!(!bad.status.success(), "expected pub(pkg) SHK-N004");
    assert!(stderr(&bad).contains("SHK-N004"), "{}", stderr(&bad));
}

#[test]
fn js_exports_ignore_synthetic_ownership_constructors() {
    let Some(stage) = stage2_bin() else { return };
    let project = tempfile::tempdir().unwrap();
    let dir = project.path();
    for (decl, name) in [
        ("affine newtype Tok = Int", "Tok"),
        ("linear newtype Tok = Int", "Tok"),
        ("linear newtype Token[T] = T", "Token"),
    ] {
        fs::write(
            dir.join("main.shiki"),
            format!(
                "pub {decl}\nfn main() effects {{ Console }} {{ println({name}(42).value()) }}"
            ),
        )
        .unwrap();
        let out = run_stage2(
            dir,
            &stage,
            &[
                "build",
                "main.shiki",
                "--target",
                "js",
                "--pipeline",
                "core",
                "-o",
                "out.mjs",
            ],
        );
        assert!(out.status.success(), "{out:?}");
        let run = Command::new("node")
            .current_dir(dir)
            .arg("out.mjs")
            .output()
            .unwrap();
        assert!(run.status.success(), "{run:?}");
        assert_eq!(run.stdout, b"42\n");
    }
    fs::write(
        dir.join("main.shiki"),
        "pub fn identity[T](x: T) -> T { x }\nfn main() {}",
    )
    .unwrap();
    let out = run_stage2(
        dir,
        &stage,
        &[
            "build",
            "main.shiki",
            "--target",
            "js",
            "--bindings",
            "typescript",
            "-o",
            "typed.mjs",
        ],
    );
    assert!(!out.status.success());
    assert!(stderr(&out).contains("generic export"), "{out:?}");
}
