//! Phase 17.1g regression tests (ADR 0408, #735):
//! - `mcp` (`shiki_inspect` / `shiki_patch`), `inspect`, and `patch` migrated
//!   to Stage 2 `#732` `analysis` Query API on Phase 17 syntax (`dyn Generic[Int]`,
//!   `const N`, `f"..."`, array spread, multi-file UTF-8 spans), rejecting
//!   synthetic/macro-generated hole spans, stale revisions, and expression
//!   breakouts, and failing closed (`SHK-B002`) on Stage 0-only builds.
//! - Staged Stage 2 integration & strict fail-closed guarantees (ZERO silent
//!   fallback to the frozen Stage 0 checker) for `prove`, `repl` (`:type` via
//!   Stage 2 `analysis` + evaluation fail-closed), `notebook` (CLI / `--stdio`
//!   / `serve`), `playground` (Stage 0 Wasm guard), `debug`, `profile`, and
//!   `fuzz`.
#![cfg(not(target_family = "wasm"))]

use serde_json::{Value, json};
use shiki_compiler::{
    stage2_detect::{self, Guidance},
    stage2_query::{self, QueryError},
};
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::TcpStream,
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

fn run_stdio_session(
    dir: &Path,
    stage: Option<&Path>,
    stage0_forced: bool,
    args: &[&str],
    messages: &[Value],
) -> Vec<Value> {
    let mut cmd = shiki_cmd(dir, if stage0_forced { None } else { stage });
    if stage0_forced {
        cmd.env("SHIKI_FRONTEND", "stage0");
    }
    let mut child = cmd
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    {
        let stdin = child.stdin.as_mut().unwrap();
        for msg in messages {
            writeln!(stdin, "{msg}").unwrap();
        }
    }
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "stdio session {:?} failed: stderr={}",
        args,
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .map(|line| {
            serde_json::from_str(line).unwrap_or_else(|e| panic!("invalid JSON line {e}: {line}"))
        })
        .collect()
}

fn run_repl(dir: &Path, stage: Option<&Path>, stage0_forced: bool, script: &str) -> Output {
    let mut cmd = shiki_cmd(dir, if stage0_forced { None } else { stage });
    if stage0_forced {
        cmd.env("SHIKI_FRONTEND", "stage0");
    }
    let mut child = cmd
        .arg("repl")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(script.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

const DYN_GENERIC_LIB: &str = r#"module dynlib
pub trait Base[T] { fn base(self: Self, v: T) -> T }
pub trait Show[T]: Base[T] { fn show(self: Self) -> T }
pub struct Boxed { pub n: Int }
impl Base[Int] for Boxed { fn base(self: Self, v: Int) -> Int { self.n + v } }
impl Show[Int] for Boxed { fn show(self: Self) -> Int { self.n } }
pub fn compute(n: Int) -> Int {
  let d: dyn Show[Int] = Boxed { n }
  let b: dyn Base[Int] = d
  b.base(7)
}
"#;

const CONST_BODY_SRC: &str = r#"fn vec_len[const N: Nat](v: Vector[Int, N]) -> Int
  requires true
  ensures result == N
{
  let _ = v
  N
}

fn main() {}
"#;

const DYN_GENERIC_PROVE: &str = r#"trait Base[T] { fn base(self: Self, v: T) -> T }
trait Show[T]: Base[T] { fn show(self: Self) -> T }
struct Boxed { n: Int }
impl Base[Int] for Boxed { fn base(self: Self, v: Int) -> Int { self.n + v } }
impl Show[Int] for Boxed { fn show(self: Self) -> Int { self.n } }
fn inc(x: Int) -> Int
  requires x < Int.MAX
  ensures result > x
{
  let d: dyn Show[Int] = Boxed { n: x }
  let _ = d.base(0)
  x + 1
}
fn main() {}
"#;

#[test]
fn inspect_patch_and_mcp_migrate_to_stage2_analysis_on_phase17_syntax() {
    let Some(stage) = stage2_bin() else {
        eprintln!("skipping Stage 2 assist/mcp migration test (no Stage 2 binary)");
        return;
    };
    let dir = tempfile::tempdir().unwrap();

    // 1. Single-file Phase 17 `dyn Generic[Int]` + UTF-8 multibyte comment + typed hole.
    let single_src = "// 日本語コメント — dyn Generic[Int] の型名復元とバイト位置検証\n\
trait Base[T] { fn base(self: Self, v: T) -> T }\n\
trait Show[T]: Base[T] { fn show(self: Self) -> T }\n\
struct Boxed { n: Int }\n\
impl Base[Int] for Boxed { fn base(self: Self, v: Int) -> Int { self.n + v } }\n\
impl Show[Int] for Boxed { fn show(self: Self) -> Int { self.n } }\n\
fn make_show(x: Int) -> dyn Show[Int] { ?impl_val }\n\
fn use_it(s: dyn Show[Int]) -> Int {\n\
  let b: dyn Base[Int] = s\n\
  let items = [1, ..[2, 3]]\n\
  b.base(items.len())\n\
}\n";
    fs::write(dir.path().join("single.shiki"), single_src).unwrap();

    let out = run_stage2(
        dir.path(),
        &stage,
        &["inspect", "single.shiki", "--format=json"],
    );
    assert!(
        out.status.success(),
        "inspect failed on Phase 17 syntax: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let info: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(info["schemaVersion"], 1);
    let holes = info["holes"].as_array().unwrap();
    assert_eq!(holes.len(), 1, "{info}");
    assert_eq!(holes[0]["name"], "impl_val");
    assert_eq!(holes[0]["expectedType"], "dyn Show[Int]");
    let expected_start = single_src.find("?impl_val").unwrap();
    assert_eq!(holes[0]["startByte"], expected_start);
    assert_eq!(holes[0]["endByte"], expected_start + "?impl_val".len());

    // Valid patch replacement succeeds and never modifies the file on disk.
    let patch_ok = json!({
        "schemaVersion": 1,
        "revision": info["revision"],
        "hole": "impl_val",
        "replacement": "Boxed { n: x }"
    });
    fs::write(dir.path().join("patch.json"), patch_ok.to_string()).unwrap();
    let patched = run_stage2(dir.path(), &stage, &["patch", "single.shiki", "patch.json"]);
    assert!(
        patched.status.success(),
        "patch failed: {}",
        String::from_utf8_lossy(&patched.stderr)
    );
    assert_eq!(
        String::from_utf8(patched.stdout).unwrap(),
        single_src.replace("?impl_val", "(Boxed { n: x })")
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("single.shiki")).unwrap(),
        single_src
    );

    // Reject type mismatch, remaining hole, expression breakouts, and trailing comments.
    for bad_expr in [
        "42",
        "?still_open",
        "Boxed { n: x }); 1; (Boxed { n: x }",
        "Boxed { n: x }} fn leaked() {",
        "Boxed { n: x } //",
        "Boxed { n: x }; 1",
    ] {
        let patch_bad = json!({
            "schemaVersion": 1,
            "revision": info["revision"],
            "hole": "impl_val",
            "replacement": bad_expr
        });
        fs::write(dir.path().join("patch_bad.json"), patch_bad.to_string()).unwrap();
        let res = run_stage2(
            dir.path(),
            &stage,
            &["patch", "single.shiki", "patch_bad.json"],
        );
        assert!(
            !res.status.success(),
            "patch unexpectedly accepted bad replacement `{bad_expr}`"
        );
        assert!(res.stdout.is_empty());
    }

    // Reject stale revision (`SHK-H002`).
    let patch_stale = json!({
        "schemaVersion": 1,
        "revision": "sha256:0000",
        "hole": "impl_val",
        "replacement": "Boxed { n: x }"
    });
    fs::write(dir.path().join("patch_stale.json"), patch_stale.to_string()).unwrap();
    let stale = run_stage2(
        dir.path(),
        &stage,
        &["patch", "single.shiki", "patch_stale.json"],
    );
    assert!(!stale.status.success());
    assert!(String::from_utf8_lossy(&stale.stderr).contains("SHK-H002"));

    // 2. Multi-file Phase 17 package + multiple holes across files via CLI and MCP.
    let lib_src = format!(
        "{DYN_GENERIC_LIB}\n// ライブラリ内の型付き穴\npub fn add_more(a: Int) -> Int {{ compute(a) + ?bonus }}\n"
    );
    let entry_src = "import dynlib\nfn run(n: Int) -> String {\n  let total = dynlib.add_more(?seed) + ?extra\n  f\"total={total}\"\n}\n";
    fs::write(dir.path().join("dynlib.shiki"), &lib_src).unwrap();
    fs::write(dir.path().join("multi.shiki"), entry_src).unwrap();

    let multi_inspect = run_stage2(
        dir.path(),
        &stage,
        &["inspect", "multi.shiki", "--format=json"],
    );
    assert!(
        multi_inspect.status.success(),
        "multi inspect failed: {}",
        String::from_utf8_lossy(&multi_inspect.stderr)
    );
    let multi_info: Value = serde_json::from_slice(&multi_inspect.stdout).unwrap();
    assert_eq!(multi_info["schemaVersion"], 2);
    let multi_holes = multi_info["holes"].as_array().unwrap();
    assert_eq!(multi_holes.len(), 3, "{multi_info}");
    let edits: Vec<Value> = multi_holes
        .iter()
        .map(|h| {
            assert_eq!(h["expectedType"], "Int");
            let repl = match h["name"].as_str().unwrap() {
                "seed" => "10",
                "extra" => "[1, ..[2]].len()",
                "bonus" => "5",
                other => panic!("unexpected hole {other}"),
            };
            json!({
                "file": h["file"],
                "startByte": h["startByte"],
                "hole": h["name"],
                "replacement": repl
            })
        })
        .collect();
    let multi_patch = json!({
        "schemaVersion": 2,
        "revisions": multi_info["revisions"],
        "edits": edits
    });

    // Verify the exact same multi-file Phase 17 inspect & patch over MCP JSON-RPC stdio!
    let replies = run_stdio_session(
        dir.path(),
        stage.as_deref(),
        false,
        &["mcp", "--stdio"],
        &[
            json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}),
            json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": {
                    "name": "shiki_inspect",
                    "arguments": {
                        "source": entry_src,
                        "modules": { "dynlib": lib_src }
                    }
                }
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": {
                    "name": "shiki_patch",
                    "arguments": {
                        "source": entry_src,
                        "modules": { "dynlib": lib_src },
                        "patch": multi_patch
                    }
                }
            }),
        ],
    );
    assert_eq!(replies[1]["result"]["isError"], false, "{replies:?}");
    let mcp_info: Value =
        serde_json::from_str(replies[1]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(mcp_info, multi_info);
    assert_eq!(replies[2]["result"]["isError"], false, "{replies:?}");
    let mcp_patched: Value =
        serde_json::from_str(replies[2]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(
        mcp_patched["sources"]["."],
        entry_src
            .replace("?seed", "(10)")
            .replace("?extra", "([1, ..[2]].len())")
    );
    assert_eq!(
        mcp_patched["sources"]["dynlib"],
        lib_src.replace("?bonus", "(5)")
    );

    // 3. Macro-quoted/synthetic hole must never produce a patchable non-exact span,
    //    and tampered `startByte` in a v2 patch must always be rejected with `SHK-H002`.
    let macro_hole_src = "macro mk_hole() -> Int { ?from_macro }\nfn f() -> Int { mk_hole!() }\n";
    fs::write(dir.path().join("macro_hole.shiki"), macro_hole_src).unwrap();
    let mh = run_stage2(
        dir.path(),
        &stage,
        &["inspect", "macro_hole.shiki", "--format=json"],
    );
    assert!(
        !mh.status.success() && mh.stdout.is_empty(),
        "macro-generated synthetic hole must be refused"
    );
    let mut bad_span_patch = multi_patch.clone();
    bad_span_patch["edits"][0]["startByte"] = json!(0);
    fs::write(dir.path().join("bad_span.json"), bad_span_patch.to_string()).unwrap();
    let bad_span = run_stage2(
        dir.path(),
        &stage,
        &["patch", "multi.shiki", "bad_span.json"],
    );
    assert!(!bad_span.status.success() && bad_span.stdout.is_empty());
    assert!(
        String::from_utf8_lossy(&bad_span.stderr).contains("SHK-H002"),
        "{}",
        String::from_utf8_lossy(&bad_span.stderr)
    );
}

#[test]
fn inspect_patch_and_mcp_fail_closed_with_shk_b002_on_stage0_only_builds() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("dynlib.shiki"), DYN_GENERIC_LIB).unwrap();
    fs::write(
        dir.path().join("main.shiki"),
        "import dynlib\nfn f() -> Int { dynlib.compute(?n) }\n",
    )
    .unwrap();
    fs::write(
        dir.path().join("patch.json"),
        r#"{"schemaVersion":1,"revision":"sha256:0","hole":"n","replacement":"1"}"#,
    )
    .unwrap();

    for args in [
        &["inspect", "main.shiki", "--format=json"][..],
        &["patch", "main.shiki", "patch.json"][..],
    ] {
        let out = run_stage0(dir.path(), args);
        assert!(!out.status.success(), "Stage 0 {args:?} must fail closed");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("SHK-B002") && stderr.contains("Stage 2"),
            "Stage 0 {args:?}: expected SHK-B002, got: {stderr}"
        );
    }

    let replies = run_stdio_session(
        dir.path(),
        None,
        true,
        &["mcp", "--stdio"],
        &[
            json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}),
            json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": {
                    "name": "shiki_inspect",
                    "arguments": {
                        "source": "fn len[const N: Nat](v: Vector[Int, N]) -> Int { N }\n"
                    }
                }
            }),
        ],
    );
    assert_eq!(replies[1]["result"]["isError"], true, "{replies:?}");
    let text = replies[1]["result"]["content"][0]["text"].as_str().unwrap();
    assert!(
        text.contains("SHK-B002") && text.contains("Stage 2"),
        "Stage 0 MCP must fail closed with SHK-B002, got: {text}"
    );
}

#[test]
fn prove_bundled_stdlib_with_stage2() {
    let Some(stage) = stage2_bin() else { return };
    let dir = tempfile::tempdir().unwrap();
    // Exercise the extended std.fs and the provider facades even on the
    // selfhost shards without Z3. Only the kernel theorem needs to run.
    fs::write(
        dir.path().join("imports.shiki"),
        "import std.bytes\nimport std.binary\nimport std.crypto\nimport std.http\n\
         import std.regex\nimport std.url\nimport std.time\nimport std.uuid\n\
         import std.fs\nimport std.math\nimport std.text\nimport std.csv\n\
         theorem trivial_ok(n: Nat): n == n by { simp }\n",
    )
    .unwrap();
    let out = run_stage2(
        dir.path(),
        &stage,
        &["prove", "imports.shiki", "--filter", "trivial_ok"],
    );
    assert!(out.status.success(), "{out:?}");

    fs::write(
        dir.path().join("verified-stdlib.shiki"),
        include_str!("../../../examples/verified-stdlib.shiki"),
    )
    .unwrap();
    if Command::new("z3").arg("-version").output().is_ok() {
        let out = run_stage2(dir.path(), &stage, &["prove", "verified-stdlib.shiki"]);
        assert!(out.status.success(), "{out:?}");
    } else {
        // With no annotated function selected, prove reports typed and exits 1.
        let out = run_stage2(
            dir.path(),
            &stage,
            &["prove", "verified-stdlib.shiki", "--filter", "main"],
        );
        assert!(
            String::from_utf8_lossy(&out.stdout).contains("main: typed"),
            "{out:?}"
        );
    }
}

#[test]
fn prove_fails_closed_on_requires_stage2_and_reports_stage2_type_errors() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("const_body.shiki"), CONST_BODY_SRC).unwrap();
    fs::write(dir.path().join("dyn_prove.shiki"), DYN_GENERIC_PROVE).unwrap();
    fs::write(
        dir.path().join("spread_broken.shiki"),
        "fn bad() -> Bool { [1, ..[2, 3]].len() }\n",
    )
    .unwrap();
    fs::write(
        dir.path().join("genmac.shiki"),
        "module genmac\npub macro pass_through(x: Int) -> Int { x }\n",
    )
    .unwrap();
    fs::write(
        dir.path().join("macro_const.shiki"),
        "import genmac\nfn get_n[const N: Nat](v: Vector[Int, N]) -> Int\n  requires true\n{\n  let _ = v\n  genmac.pass_through!(N)\n}\n",
    )
    .unwrap();

    // Stage 0-only build must always fail closed with SHK-B002 (never silently check `const N`).
    for file in ["const_body.shiki", "dyn_prove.shiki"] {
        let out = run_stage0(dir.path(), &["prove", file]);
        assert!(!out.status.success());
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("SHK-B002"),
            "Stage 0 prove {file}: expected SHK-B002, got: {stderr}"
        );
    }

    let Some(stage) = stage2_bin() else {
        eprintln!("skipping Stage 2 prove tests (no Stage 2 binary)");
        return;
    };

    // Valid `requires_stage2` packages must NEVER silently fall back to Stage 0 `check`
    // or emit bogus unspecialized `SHK-P001` — they must fail closed with `SHK-B001`!
    for args in [
        &["prove", "const_body.shiki"][..],
        &["prove", "--format=json", "const_body.shiki"][..],
        &["prove", "dyn_prove.shiki"][..],
        &["prove", "--format=json", "dyn_prove.shiki"][..],
        &["prove", "--profile", "strict", "dyn_prove.shiki"][..],
        &["prove", "--proof-terms", "dyn_prove.shiki"][..],
        &["prove", "macro_const.shiki"][..],
    ] {
        let out = run_stage2(dir.path(), &stage, args);
        assert!(!out.status.success(), "{args:?} must fail closed");
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("SHK-B001") && stderr.contains("Stage 2"),
            "{args:?}: expected SHK-B001 Stage 2 fail-closed diagnostic, got:\nstdout={stdout}\nstderr={stderr}"
        );
        assert!(
            !stdout.contains("\"status\":\"proven\"") && !stdout.contains("\"status\":\"typed\""),
            "{args:?} unexpectedly ran Stage 0 prover: stdout={stdout}"
        );
    }
    // Host-flagged `prove --profile strict` on `const_body.shiki` also stops at Stage 2
    // preflight (authoritative Stage 2 diagnostic or SHK-B001), never reaching Stage 0 prover.
    let strict_const = run_stage2(
        dir.path(),
        &stage,
        &["prove", "--profile", "strict", "const_body.shiki"],
    );
    assert!(!strict_const.status.success());
    let sc_stdout = String::from_utf8_lossy(&strict_const.stdout);
    assert!(
        sc_stdout.is_empty(),
        "prove --profile strict const_body.shiki must not run Stage 0 prover: {sc_stdout}"
    );

    // Broken Stage 2-syntax program gets the authoritative Stage 2 type error (`SHK-T001`),
    // never a Stage 0 syntax error (`SHK-P001`).
    let broken = run_stage2(dir.path(), &stage, &["prove", "spread_broken.shiki"]);
    assert!(!broken.status.success());
    let stderr = String::from_utf8_lossy(&broken.stderr);
    assert!(
        stderr.contains("SHK-T001"),
        "expected authoritative Stage 2 SHK-T001 on broken Stage 2 prove input, got: {stderr}"
    );
}

#[test]
fn repl_type_query_uses_stage2_and_eval_fails_closed_without_stage0_fallback() {
    let dir = tempfile::tempdir().unwrap();

    // Stage 0-only (`SHIKI_FRONTEND=stage0`): `requires_stage2` constructs always fail closed with SHK-B002.
    for input in [
        ":type fn(s: dyn Show[Int]) -> Int { s.show() }\n:quit\n",
        "fn len[const N: Nat](v: Vector[Int, N]) -> Int { N }\n:quit\n",
        "linear struct Token { id: Int }\n:quit\n",
    ] {
        let out = run_repl(dir.path(), None, true, input);
        assert!(!out.status.success(), "Stage 0 repl must fail on: {input}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("SHK-B002"),
            "Stage 0 repl expected SHK-B002 for {input:?}, got: {stderr}"
        );
    }
    // On an unembedded Stage 0-only build (without SHIKI_FRONTEND=stage0),
    // Stage 2-only syntax like `[1, ..[2, 3]]` and `f"..."` also reports SHK-B002.
    if !cfg!(shiki_embedded_stage2) {
        for input in [":type [1, ..[2, 3]]\n:quit\n", ":type f\"x={1}\"\n:quit\n"] {
            let out = run_repl(dir.path(), None, false, input);
            assert!(
                !out.status.success(),
                "Stage 0-only repl must fail on: {input}"
            );
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert!(
                stderr.contains("SHK-B002"),
                "Stage 0-only repl expected SHK-B002 for {input:?}, got: {stderr}"
            );
        }
    }

    let Some(stage) = stage2_bin() else {
        eprintln!("skipping Stage 2 repl tests (no Stage 2 binary)");
        return;
    };

    // Stage 2 `:type` works on Stage 2 syntax (including prior `let` bindings,
    // multi-statement `let x = 41; x + 1`, `ghost fn`, trailing line comments,
    // and `Console` effects!).
    let ok = run_repl(
        dir.path(),
        stage.as_deref(),
        false,
        "let x = 41; x + 1\nghost fn spec_id(n: Int) -> Int { n }\nfn checked(n: Int) -> Int ensures result == spec_id(n) { n }\n:type [1, ..[2, 3]] // trailing note\n:type f\"val={x + 1}\"\n:type [checked(1), ..[2]]\n:type println(f\"hi\")\n:quit\n",
    );
    assert!(
        ok.status.success(),
        "Stage 2 repl :type failed: stderr={}",
        String::from_utf8_lossy(&ok.stderr)
    );
    let lines: Vec<&str> = std::str::from_utf8(&ok.stdout).unwrap().lines().collect();
    assert_eq!(
        lines,
        vec!["42", "Array[Int]", "String", "Array[Int]", "Unit"]
    );

    // Stage 2 evaluation of `requires_stage2` / Stage 2 syntax (including `let r = { ... }`
    // with nested `const N`) fails closed with `SHK-B001` and NEVER falls back to Stage 0.
    for input in [
        "fn len[const N: Nat](v: Vector[Int, N]) -> Int { N }\n:quit\n",
        "let r = { fn f[const N: Nat](v: Vector[Int, N]) -> Int { N }; 1 }\n:quit\n",
        "linear struct Token { id: Int }\n:quit\n",
        "[1, ..[2, 3]]\n:quit\n",
    ] {
        let out = run_repl(dir.path(), stage.as_deref(), false, input);
        assert!(
            !out.status.success(),
            "Stage 2 repl eval must fail closed: {input}"
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("SHK-B001") && stderr.contains("Stage 2"),
            "Stage 2 repl eval expected SHK-B001 for {input:?}, got: {stderr}"
        );
    }
}

#[test]
fn notebook_cli_stdio_and_serve_fail_closed_on_stage2_syntax() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("const_book.shiki"), CONST_BODY_SRC).unwrap();
    fs::write(dir.path().join("dynlib.shiki"), DYN_GENERIC_LIB).unwrap();
    fs::write(
        dir.path().join("mods.json"),
        json!({"dynlib": DYN_GENERIC_LIB}).to_string(),
    )
    .unwrap();
    fs::write(
        dir.path().join("uses_mod.shiki"),
        "import dynlib\nfn answer() -> Int { dynlib.compute(35) }\n",
    )
    .unwrap();

    // 1. Stage 0-only build: CLI file, `--modules`, and `--stdio` all fail closed with `SHK-B002`.
    for args in [
        &["notebook", "const_book.shiki"][..],
        &["notebook", "uses_mod.shiki", "--modules", "mods.json"][..],
    ] {
        let out = run_stage0(dir.path(), args);
        assert!(!out.status.success(), "Stage 0 {args:?} must fail closed");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("SHK-B002"),
            "Stage 0 {args:?}: expected SHK-B002, got: {stderr}"
        );
    }
    let s0_stdio = run_stdio_session(
        dir.path(),
        None,
        true,
        &["notebook", "--stdio"],
        &[json!({"source": CONST_BODY_SRC})],
    );
    assert!(
        s0_stdio[0]["error"]
            .as_str()
            .is_some_and(|e| e.contains("SHK-B002")),
        "Stage 0 notebook --stdio must fail closed with SHK-B002: {s0_stdio:?}"
    );

    let Some(stage) = stage2_bin() else {
        eprintln!("skipping Stage 2 notebook tests (no Stage 2 binary)");
        return;
    };

    // 2. Stage 2 active: CLI export (`JSON`, `--html`, `--ipynb`, `--modules`), `--stdio`,
    //    and `notebook serve` all fail closed with `SHK-B001` (never silently running Stage 0!).
    for args in [
        &["notebook", "const_book.shiki"][..],
        &["notebook", "const_book.shiki", "--html"][..],
        &["notebook", "const_book.shiki", "--ipynb"][..],
        &["notebook", "uses_mod.shiki", "--modules", "mods.json"][..],
    ] {
        let out = run_stage2(dir.path(), &stage, args);
        assert!(!out.status.success(), "Stage 2 {args:?} must fail closed");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("SHK-B001") && stderr.contains("Stage 2"),
            "Stage 2 {args:?}: expected SHK-B001, got: {stderr}"
        );
    }

    let s2_stdio = run_stdio_session(
        dir.path(),
        stage.as_deref(),
        false,
        &["notebook", "--stdio"],
        &[
            json!({"source": CONST_BODY_SRC}),
            json!({"source": "import dynlib\nfn a() -> Int { dynlib.compute(1) }\n", "modules": {"dynlib": DYN_GENERIC_LIB}}),
        ],
    );
    for (idx, row) in s2_stdio.iter().enumerate() {
        assert!(
            row["error"]
                .as_str()
                .is_some_and(|e| e.contains("SHK-B001") && e.contains("Stage 2")),
            "Stage 2 notebook --stdio row {idx} must fail closed with SHK-B001: {row}"
        );
    }

    // 3. `shiki notebook serve` reports `SHK-B001` in `/state` error without executing Stage 0.
    let mut child = shiki_cmd(dir.path(), stage.as_deref())
        .args(["notebook", "serve", "const_book.shiki"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let url = line.trim();
    let rest = url.strip_prefix("http://127.0.0.1:").expect(url);
    let (port_str, token) = rest.split_once("/?token=").unwrap();
    let port: u16 = port_str.parse().unwrap();
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    let req = format!(
        "GET /api/state HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nX-Shiki-Token: {token}\r\nConnection: close\r\n\r\n"
    );
    stream.write_all(req.as_bytes()).unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    let _ = child.kill();
    let _ = child.wait();
    let (_, body) = response.split_once("\r\n\r\n").unwrap();
    let state: Value = serde_json::from_str(body).unwrap();
    assert!(
        state["error"]
            .as_str()
            .is_some_and(|e| e.contains("SHK-B001") && e.contains("Stage 2")),
        "notebook serve must fail closed with SHK-B001: {state}"
    );
}

#[test]
fn playground_wasm_guard_fails_closed_on_all_stage2_and_phase17_syntax() {
    // Edition 2026 ordinary code passes the Playground Stage 0 Wasm guard cleanly.
    let ed2026 = "fn add(a: Int, b: Int) -> Int { a + b }\nfn main() { let _ = add(1, 2) }\n";
    assert!(stage2_detect::stage0_only_reason(ed2026, Guidance::Syntax).is_none());

    // Every Phase 17 / Stage 2 construct triggers an explicit SHK-B002 Playground guard
    // instead of falling through to the frozen Stage 0 checker.
    for (label, src) in [
        ("dyn Generic[Int]", DYN_GENERIC_LIB),
        ("const N in body", CONST_BODY_SRC),
        (
            "linear struct",
            "linear struct Token { id: Int }\nfn main() {}\n",
        ),
        (
            "effect group",
            "effect group Net { Network, Clock }\nfn main() {}\n",
        ),
        (
            "generic effect",
            "effect State[T] { fn get() -> T }\nfn main() {}\n",
        ),
        ("f-string", "fn main() { let s = f\"x={1}\" }\n"),
        ("array spread", "fn main() { let xs = [1, ..[2, 3]] }\n"),
    ] {
        let reason = stage2_detect::stage0_only_reason(src, Guidance::Syntax)
            .unwrap_or_else(|| panic!("Playground guard missed Stage 2 construct: {label}"));
        let msg = stage2_detect::playground_stage2_unsupported_message(reason);
        assert!(
            msg.contains("Playground") && msg.contains("Stage 2") && msg.contains(reason),
            "{label}: unexpected Playground guard message: {msg}"
        );
    }
}

#[test]
fn debug_profile_and_fuzz_fail_closed_without_stage0_fallback() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("const_body.shiki"), CONST_BODY_SRC).unwrap();
    fs::write(dir.path().join("dynlib.shiki"), DYN_GENERIC_LIB).unwrap();
    fs::write(
        dir.path().join("dyn_main.shiki"),
        "import dynlib\nfn main() effects { Console } { println(dynlib.compute(35)) }\n",
    )
    .unwrap();

    // Stage 0-only build: `debug`, `profile`, `fuzz` must fail closed with `SHK-B002`
    // on BOTH `const N` (which Stage 0 parses!) and `dyn Generic[Int]`.
    for file in ["const_body.shiki", "dyn_main.shiki"] {
        for args in [
            &["debug", file][..],
            &["debug", "--format=json", file][..],
            &["profile", file][..],
            &["profile", "--format=json", file][..],
            &["fuzz", "--iterations", "5", file][..],
            &["fuzz", "--iterations", "5", "--format=json", file][..],
        ] {
            let out = run_stage0(dir.path(), args);
            assert!(!out.status.success(), "Stage 0 {args:?} must fail closed");
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert!(
                stderr.contains("SHK-B002") && stderr.contains("Stage 2"),
                "Stage 0 {args:?}: expected SHK-B002, got: {stderr}"
            );
        }
    }

    let Some(stage) = stage2_bin() else {
        eprintln!("skipping Stage 2 debug/profile/fuzz tests (no Stage 2 binary)");
        return;
    };

    // Stage 2 active: `debug`, `profile`, `fuzz` must fail closed with `SHK-B001`
    // (including JSON format) on BOTH `const N` and `dyn Generic[Int]`, proving
    // ZERO silent fallback to the frozen Stage 0 checker!
    for file in ["const_body.shiki", "dyn_main.shiki"] {
        for args in [
            &["debug", file][..],
            &["debug", "--format=json", file][..],
            &["profile", file][..],
            &["profile", "--format=json", file][..],
            &["fuzz", "--iterations", "5", file][..],
            &["fuzz", "--iterations", "5", "--format=json", file][..],
        ] {
            let out = run_stage2(dir.path(), &stage, args);
            assert!(!out.status.success(), "Stage 2 {args:?} must fail closed");
            let stdout = String::from_utf8_lossy(&out.stdout);
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert!(
                stderr.contains("SHK-B001") && stderr.contains("Stage 2"),
                "Stage 2 {args:?}: expected SHK-B001, got:\nstdout={stdout}\nstderr={stderr}"
            );
            assert!(
                stdout.is_empty(),
                "Stage 2 {args:?} produced unexpected stdout on fail-closed: {stdout}"
            );
        }
    }
}

#[test]
fn requires_stage2_handoff_and_registry_dependency_prove_fail_closed() {
    let dir = tempfile::tempdir().unwrap();

    // A failing/missing Stage 2 binary MUST return `Err(QueryError::Transport)`
    // and never be swallowed as `Ok(None)`.
    let bogus = dir.path().join("no-such-stage2-binary");
    assert!(matches!(
        stage2_query::query_requires_stage2_with_binary(
            &bogus,
            &[("@".into(), "fn main() {}\n".into())]
        ),
        Err(QueryError::Transport(_))
    ));

    let Some(stage) = stage2_bin() else {
        eprintln!(
            "skipping Stage 2 requires-stage2 handoff & registry prove test (no Stage 2 binary)"
        );
        return;
    };

    // Exercise the `requires-stage2` handoff protocol directly against the active
    // Stage 2 binary (standalone or embedded `shiki` binary): exit 0 with empty
    // diagnostics -> `Ok(None)`, `requires_stage2` -> `Ok(Some(reason))`.
    let handoff_bin = stage
        .clone()
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_BIN_EXE_shiki")));
    let plain = stage2_query::query_requires_stage2_with_binary(
        &handoff_bin,
        &[(
            "@".into(),
            "fn add(a: Int, b: Int) -> Int { a + b }\n".into(),
        )],
    )
    .expect("plain Edition 2026 requires-stage2 query must succeed with Ok(None)");
    assert_eq!(plain, None);
    let s2 = stage2_query::query_requires_stage2_with_binary(
        &handoff_bin,
        &[("@".into(), DYN_GENERIC_LIB.into())],
    )
    .expect("requires_stage2 query must report reason");
    assert!(
        s2.as_deref().is_some_and(
            |r| r.contains("generic trait object") || r == "supertrait with type arguments"
        ),
        "unexpected requires_stage2 reason: {s2:?}"
    );

    // Non-path (registry) dependency requiring Stage 2: local Stage A filesystem
    // walk does NOT inspect registry tarballs, so `shiki prove` relies on Stage 2
    // `\0prove` + Stage B backstop to fail closed with `SHK-B001`.
    let reg_dir = dir.path().join("registry");
    let lib_dir = dir.path().join("regdyn");
    let app_dir = dir.path().join("app");
    fs::create_dir_all(lib_dir.join("src")).unwrap();
    fs::create_dir_all(app_dir.join("src")).unwrap();
    fs::write(
        lib_dir.join("shiki.toml"),
        "[package]\nname = \"regdyn\"\nversion = \"0.1.0\"\nedition = \"2026\"\n",
    )
    .unwrap();
    fs::write(
        lib_dir.join("src/lib.shiki"),
        DYN_GENERIC_LIB.replace("module dynlib", "module lib"),
    )
    .unwrap();
    let reg_str = reg_dir.to_str().unwrap();
    let pub_out = run_stage2(&lib_dir, &stage, &["publish", "--registry", reg_str]);
    assert!(
        pub_out.status.success(),
        "registry publish failed: {}",
        String::from_utf8_lossy(&pub_out.stderr)
    );

    fs::write(
        app_dir.join("shiki.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2026\"\n\n[dependencies]\nregdyn = \"^0.1\"\n",
    )
    .unwrap();
    fs::write(
        app_dir.join("src/main.shiki"),
        "import regdyn\nfn inc(x: Int) -> Int\n  requires x < Int.MAX\n  ensures result > x\n{\n  let _ = regdyn.compute(x)\n  x + 1\n}\nfn main() {}\n",
    )
    .unwrap();
    let lock_out = run_stage2(&app_dir, &stage, &["lock", "--registry", reg_str]);
    assert!(
        lock_out.status.success(),
        "registry lock failed: {}",
        String::from_utf8_lossy(&lock_out.stderr)
    );

    // Run `shiki prove --registry ...` on the package with the registry dependency.
    let prove_out = run_stage2(
        &app_dir,
        &stage,
        &["prove", "--registry", reg_str, "--format=json", "."],
    );
    assert!(
        !prove_out.status.success(),
        "prove on package with requires_stage2 registry dependency must fail closed"
    );
    let stdout = String::from_utf8_lossy(&prove_out.stdout);
    let stderr = String::from_utf8_lossy(&prove_out.stderr);
    assert!(
        stderr.contains("SHK-B001") && stderr.contains("Stage 2"),
        "expected SHK-B001 fail-closed for registry dep prove, got:\nstdout={stdout}\nstderr={stderr}"
    );
    assert!(
        !stdout.contains("\"status\":\"proven\"") && !stdout.contains("\"status\":\"typed\""),
        "prove unexpectedly fell back to Stage 0 prover: {stdout}"
    );
}

#[test]
fn inspect_patch_and_mcp_support_stage2_stdlib_providers_and_hidden_modules() {
    let Some(stage) = stage2_bin() else {
        eprintln!("skipping Stage 2 stdlib provider inspect/patch test (no Stage 2 binary)");
        return;
    };
    let dir = tempfile::tempdir().unwrap();

    // 1. `std.text` (provider form + hidden `std.octets`/`std.wire`): inspect, patch, and MCP.
    let text_src =
        "import std.text\nfn norm(s: String) -> Result[String, String] { text.nfc(?input) }\n";
    fs::write(dir.path().join("text_case.shiki"), text_src).unwrap();
    let out = run_stage2(
        dir.path(),
        &stage,
        &["inspect", "text_case.shiki", "--format=json"],
    );
    assert!(
        out.status.success(),
        "inspect failed on std.text: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let info: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(info["schemaVersion"], 2);
    assert!(info["revisions"]["std.text"].is_string());
    assert!(
        info["revisions"].get("std.octets").is_none(),
        "internal provider module std.octets must not leak into revisions: {info}"
    );
    assert_eq!(info["holes"][0]["name"], "input");
    assert_eq!(info["holes"][0]["expectedType"], "String");

    let text_patch = json!({
        "schemaVersion": 2,
        "revisions": info["revisions"],
        "edits": [{
            "file": ".",
            "startByte": info["holes"][0]["startByte"],
            "hole": "input",
            "replacement": "s"
        }]
    });
    fs::write(dir.path().join("text_patch.json"), text_patch.to_string()).unwrap();
    let patched = run_stage2(
        dir.path(),
        &stage,
        &["patch", "text_case.shiki", "text_patch.json"],
    );
    assert!(
        patched.status.success(),
        "patch failed on std.text: {}",
        String::from_utf8_lossy(&patched.stderr)
    );
    let patched_json: Value = serde_json::from_slice(&patched.stdout).unwrap();
    assert_eq!(
        patched_json["sources"]["."],
        text_src.replace("?input", "(s)")
    );

    // MCP `shiki_inspect` and `shiki_patch` on `std.text`.
    let replies = run_stdio_session(
        dir.path(),
        stage.as_deref(),
        false,
        &["mcp", "--stdio"],
        &[
            json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}),
            json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": {
                    "name": "shiki_inspect",
                    "arguments": { "source": text_src }
                }
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": {
                    "name": "shiki_patch",
                    "arguments": { "source": text_src, "patch": text_patch }
                }
            }),
        ],
    );
    assert_eq!(replies[1]["result"]["isError"], false, "{replies:?}");
    assert_eq!(replies[2]["result"]["isError"], false, "{replies:?}");

    // 2. `std.cli`, `std.diag`, and `std.data` (all transitively import `std.text`).
    for (name, src, expected_ty) in [
        (
            "cli_case.shiki",
            "import std.cli\nfn tbl() -> Result[String, String] { cli.format_table([\"a\"], ?rows) }\n",
            "Array[Array[String]]",
        ),
        (
            "diag_case.shiki",
            "import std.diag\nfn mk() -> Result[diag.Span, String] { diag.span(0, ?end) }\n",
            "Int",
        ),
        (
            "data_case.shiki",
            "import std.data\nfn parse() -> Result[data.DataFrame, String] { data.read_csv(?csv) }\n",
            "String",
        ),
    ] {
        fs::write(dir.path().join(name), src).unwrap();
        let res = run_stage2(dir.path(), &stage, &["inspect", name, "--format=json"]);
        assert!(
            res.status.success(),
            "inspect failed on {name}: {}",
            String::from_utf8_lossy(&res.stderr)
        );
        let parsed: Value = serde_json::from_slice(&res.stdout).unwrap();
        assert_eq!(
            parsed["holes"][0]["expectedType"], expected_ty,
            "{name}: {parsed}"
        );
    }

    // 3. Single-file `Bytes` / `ByteBuf` without explicit imports keeps `schemaVersion: 1`
    //    (hidden `std.octets` resolves types without leaking into user-facing revisions).
    let bytes_src = "fn extra_len(b: Bytes) -> Int { b.len() + ?delta }\n";
    fs::write(dir.path().join("bytes_case.shiki"), bytes_src).unwrap();
    let b_out = run_stage2(
        dir.path(),
        &stage,
        &["inspect", "bytes_case.shiki", "--format=json"],
    );
    assert!(
        b_out.status.success(),
        "inspect failed on Bytes without import: {}",
        String::from_utf8_lossy(&b_out.stderr)
    );
    let b_info: Value = serde_json::from_slice(&b_out.stdout).unwrap();
    assert_eq!(b_info["schemaVersion"], 1, "{b_info}");
    assert_eq!(b_info["holes"][0]["name"], "delta");
    assert_eq!(b_info["holes"][0]["expectedType"], "Int");

    let b_patch = json!({
        "schemaVersion": 1,
        "revision": b_info["revision"],
        "hole": "delta",
        "replacement": "1"
    });
    fs::write(dir.path().join("b_patch.json"), b_patch.to_string()).unwrap();
    let b_patched = run_stage2(
        dir.path(),
        &stage,
        &["patch", "bytes_case.shiki", "b_patch.json"],
    );
    assert!(
        b_patched.status.success(),
        "patch failed on Bytes without import: {}",
        String::from_utf8_lossy(&b_patched.stderr)
    );
    assert_eq!(
        String::from_utf8(b_patched.stdout).unwrap(),
        bytes_src.replace("?delta", "(1)")
    );
}

#[test]
fn repl_evaluates_interpolated_strings_and_imports_with_stage2() {
    let Some(stage) = stage2_bin() else {
        eprintln!("skipping Stage 2 repl tests (no Stage 2 binary)");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("helper.shiki"),
        "pub fn tag(x: Int) -> String { f\"<{x}>\" }\n",
    )
    .unwrap();
    let out = run_repl(
        dir.path(),
        stage.as_deref(),
        false,
        "f\"{1 + 1}\"\nlet n = 4\nfn wrap(x: Int) -> String { f\"[{x:>3}]\" }\nimport std.math\nimport helper\nwrap(n)\nprintln(f\"{math.sqrt2():.3} {helper.tag(n)}\")\n:type f\"{helper.tag(n)}\"\n:type math.sqrt2()\n:quit\n",
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stderr}");
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        "2\n[  4]\n1.414 <4>\nString\nF64\n",
        "{stderr}"
    );
}
