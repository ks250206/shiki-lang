//! Issue #734: Synchronous `Op.Handle` / `Op.Perform` directly in JS Core.
//!
//! Verifies exact stdout, exit status, and trap/span parity across Interpreter,
//! Native Core, JS Core (both `--pipeline core` and `--pipeline auto`), and
//! (when Stage 2 is present) WasmGC and standalone Stage 2 `compiler/core_js.shiki`.
#![cfg(not(target_family = "wasm"))]

use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

type Observed = (Option<i32>, String, Option<(String, String, u64, u64)>);

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap()
}

fn stage2_bin() -> Option<PathBuf> {
    std::env::var_os("SHIKI_TEST_STAGE2").map(|s| fs::canonicalize(s).expect("SHIKI_TEST_STAGE2"))
}

fn has_stage2() -> bool {
    cfg!(shiki_embedded_stage2) || stage2_bin().is_some()
}

fn shiki_cmd(dir: &Path, stage: Option<&Path>) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_shiki"));
    cmd.current_dir(dir)
        .env("SHIKI_CACHE_DIR", dir.join("cache"));
    for key in [
        "SHIKI_NO_CACHE",
        "SHIKI_FRONTEND",
        "SHIKI_PIPELINE",
        "SHIKI_PIPELINE_TRACE",
        "SHIKI_STAGE2_BIN",
        "SHIKI_STAGE2_HANDOFF",
        "SHIKI_TEST_FORCE_LEGACY_FALLBACK",
    ] {
        cmd.env_remove(key);
    }
    if let Some(bin) = stage {
        cmd.env("SHIKI_STAGE2_BIN", bin);
    }
    cmd
}

fn observed(out: &Output, context: &str) -> Observed {
    let stderr = String::from_utf8_lossy(&out.stderr);
    let trap = (!out.status.success()).then(|| {
        let line = stderr.trim().lines().last().unwrap_or("");
        let d: Value =
            serde_json::from_str(line).unwrap_or_else(|e| panic!("{context}: {e}: {stderr}"));
        (
            d["code"].as_str().unwrap().to_owned(),
            d["message"].as_str().unwrap().to_owned(),
            d["span"]["startByte"].as_u64().unwrap(),
            d["span"]["endByte"].as_u64().unwrap(),
        )
    });
    if trap.is_none() {
        assert_eq!(stderr, "", "{context}: unexpected stderr");
    }
    let stdout = String::from_utf8(out.stdout.clone()).unwrap();
    (out.status.code(), stdout, trap)
}

fn run_node_module(dir: &Path, mjs: &Path, context: &str) -> Observed {
    let out = Command::new("node")
        .current_dir(dir)
        .env("SHIKI_DIAGNOSTIC_FORMAT", "json")
        .arg(mjs)
        .output()
        .unwrap();
    observed(&out, context)
}

fn assert_parity(name: &str, source: &str, relax_span: bool) {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let src = dir.join("main.shiki");
    fs::write(&src, source).unwrap();
    let stage = stage2_bin();

    let run_target = |target: &str, extra: &[&str]| {
        let out = shiki_cmd(dir, stage.as_deref())
            .args(["run", "main.shiki", "--target", target, "--format=json"])
            .args(extra)
            .output()
            .unwrap();
        observed(&out, &format!("{name} on {target}"))
    };

    let normalize = |mut o: Observed| {
        if relax_span && let Some(trap) = o.2.as_mut() {
            (trap.2, trap.3) = (0, 0);
        }
        o
    };

    let expected = normalize(run_target("interpreter", &[]));
    assert_eq!(
        normalize(run_target("native", &["--pipeline", "core"])),
        expected,
        "{name}: native core mismatch"
    );

    // JS Core build + direct node execution, verifying `--pipeline core` and `--pipeline auto`
    // both take the direct `core` route (never `legacy_fallback`).
    for pipeline in ["core", "auto"] {
        let out_mjs = dir.join(format!("out_{pipeline}.mjs"));
        let trace = dir.join(format!("trace_{pipeline}.jsonl"));
        let built = shiki_cmd(dir, stage.as_deref())
            .env("SHIKI_PIPELINE_TRACE", &trace)
            .args([
                "build",
                "main.shiki",
                "--target",
                "js",
                "--pipeline",
                pipeline,
                "-o",
            ])
            .arg(&out_mjs)
            .output()
            .unwrap();
        assert!(
            built.status.success(),
            "{name} js build ({pipeline}) failed: {}",
            String::from_utf8_lossy(&built.stderr)
        );
        let trace_text = fs::read_to_string(&trace).unwrap();
        let row: Value = serde_json::from_str(trace_text.trim()).unwrap();
        assert_eq!(
            row["actualRoute"], "core",
            "{name} ({pipeline}) must route to JS Core: {row}"
        );
        if has_stage2() {
            assert_eq!(row["frontend"], "stage2", "{name} ({pipeline}): {row}");
            assert_eq!(
                row["events"].as_array().unwrap().last().unwrap()["by"],
                "stage2",
                "{name} ({pipeline}) must be emitted directly by Stage 2: {row}"
            );
        }
        let actual = normalize(run_node_module(
            dir,
            &out_mjs,
            &format!("{name} js ({pipeline})"),
        ));
        assert_eq!(actual, expected, "{name}: js core ({pipeline}) mismatch");
    }

    // Direct `shiki run --target js --pipeline core` parity.
    assert_eq!(
        normalize(run_target("js", &["--pipeline", "core"])),
        expected,
        "{name}: shiki run --target js --pipeline core mismatch"
    );

    // WasmGC 4th target parity when Stage 2 is available.
    if has_stage2() {
        assert_eq!(
            normalize(run_target("wasm-gc", &["--pipeline", "core"])),
            expected,
            "{name}: wasm-gc core mismatch"
        );
    }
}

#[test]
fn user_effects_conformance_matches_across_targets_on_js_core() {
    let source = fs::read_to_string(root().join("tests/conformance/user-effects.shiki")).unwrap();
    assert_parity("user-effects", &source, false);
}

#[test]
fn effect_handler_fixtures_match_across_targets_on_js_core() {
    let fixtures = root().join("crates/shiki-cli/tests/fixtures/effect_handlers");
    for (name, relax_span) in [
        ("cleanup", false),
        ("early", false),
        ("forward", false),
        ("nested", false),
        ("paused_body", false),
        ("recursion", false),
        ("trap_body", false),
        ("trap_clause", false),
        ("trap_depth", true),
        ("trap_nested", false),
    ] {
        let source = fs::read_to_string(fixtures.join(format!("{name}.shiki"))).unwrap();
        assert_parity(name, &source, relax_span);
    }
}

#[test]
fn rich_values_reentrancy_and_hygiene_match_across_targets() {
    let source = r#"
struct Pair { label: String, count: Int }
enum Reply { UnitVal, PairVal(Pair), FnVal(fn(Int) -> Int) }

effect Handler(op: String, span: Int) -> Reply
effect Perform()

fn make_adder(base: Int) -> fn(Int) -> Int {
  fn(x: Int) { x + base }
}

fn handler(n: Int) -> Int effects { Handler, Perform } {
  let handlers = n
  Perform()
  if handlers == 0 {
    match Handler("done", 0) {
      Reply.PairVal(p) => p.count,
      Reply.FnVal(f) => f(5),
      Reply.UnitVal => -1,
    }
  } else {
    Handler.handle(
      fn() effects { Handler, Perform } { handler(handlers - 1) },
      fn(op: String, span: Int) effects { Handler } {
        // Re-install the same op inside its own handler clause and forward past
        // BOTH masked entries to the outermost handler.
        let handle = Handler.handle(
          fn() effects { Handler } { Handler(op + "+", span + handlers) },
          fn(cur: String, prev: Int) effects { Handler } {
            match Handler(cur, prev) {
              Reply.PairVal(p) => Reply.PairVal(Pair { label: p.label, count: p.count + 1 }),
              other => other,
            }
          },
        )
        handle
      },
    )
  }
}

fn main() effects { Console } {
  let ctx = 100
  let perform = Perform.handle(
    fn() effects { Perform, Console } {
      Handler.handle(
        fn() effects { Handler, Perform, Console } {
          let a = handler(2)
          let b = match Handler("fn", 1) {
            Reply.FnVal(f) => f(7),
            _ => 0,
          }
          let c = match Handler("unit", 2) {
            Reply.UnitVal => 9,
            _ => 0,
          }
          println((a, b, c))
          a + b + c
        },
        fn(op: String, span: Int) -> Reply {
          if op == "fn" {
            Reply.FnVal(make_adder(ctx + span))
          } else if op == "unit" {
            Reply.UnitVal
          } else {
            Reply.PairVal(Pair { label: op, count: span + ctx })
          }
        },
      )
    },
    fn() effects { Console } { println("tick") },
  )
  println(perform)
}
"#;
    assert_parity("rich_values_reentrancy_and_hygiene", source, false);
}

#[test]
fn errdefer_and_trap_forward_unwind_in_exact_lifo_order() {
    let errdefer_source = r#"
effect Step(n: Int) -> Result[Int, String]

fn show_step(r: Result[Int, String]) -> String {
  match r {
    Ok(v) => v.to_string(),
    Err(e) => e,
  }
}

fn run_body(fail: Bool) -> Result[Int, String] effects { Console, Step } {
  defer { println("body-defer-1:" + show_step(Step(10))) }
  errdefer { println("body-errdefer:" + show_step(Step(20))) }
  defer { println("body-defer-2:" + show_step(Step(30))) }
  let x = Step(if fail { -1 } else { 1 })?
  Ok(x + 100)
}

fn main() effects { Console } {
  let ok = Step.handle(
    fn() effects { Console, Step } { run_body(false) },
    fn(n: Int) effects { Console } {
      defer { println("clause-defer:" + n.to_string()) }
      errdefer { println("clause-errdefer:" + n.to_string()) }
      if n < 0 { Err("neg") } else { Ok(n * 2) }
    },
  )
  println(ok)
  let err = Step.handle(
    fn() effects { Console, Step } { run_body(true) },
    fn(n: Int) effects { Console } {
      defer { println("clause-defer:" + n.to_string()) }
      errdefer { println("clause-errdefer:" + n.to_string()) }
      if n < 0 { Err("neg") } else { Ok(n * 2) }
    },
  )
  println(err)
}
"#;
    assert_parity("errdefer_lifo", errdefer_source, false);

    // Two paused clauses when the outermost clause traps via division by zero.
    let trap_forward_source = r#"
effect Ask(x: Int) -> Int

fn level(n: Int) -> Int effects { Console, Ask } {
  defer { println(Ask(n)) }
  errdefer { println("err-" + n.to_string()) }
  if n == 0 {
    Ask(99)
  } else {
    Ask.handle(
      fn() effects { Console, Ask } { level(n - 1) },
      fn(x: Int) effects { Ask } { Ask(x) + 1 },
    )
  }
}

fn main() effects { Console } {
  defer { println("main-defer") }
  errdefer { println("main-errdefer") }
  println(Ask.handle(
    fn() effects { Console, Ask } { level(2) },
    fn(x: Int) -> Int {
      if x == 99 { 1 / 0 } else { x * 10 }
    },
  ))
}
"#;
    assert_parity("trap_forward_div0", trap_forward_source, false);
}

#[test]
fn exported_js_function_restores_handler_stack_after_trap() {
    let source = r#"
effect Ask(x: Int) -> Int

fn body(v: Int) -> Int effects { Ask } {
  Ask(v)
}

pub fn run_once(v: Int) -> Int {
  Ask.handle(
    fn() effects { Ask } { body(v) },
    fn(x: Int) -> Int { 100 / x },
  )
}
"#;
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(dir.join("main.shiki"), source).unwrap();
    let stage = stage2_bin();
    let out_mjs = dir.join("lib.mjs");
    let built = shiki_cmd(dir, stage.as_deref())
        .args([
            "build",
            "main.shiki",
            "--target",
            "js",
            "--pipeline",
            "core",
            "-o",
        ])
        .arg(&out_mjs)
        .output()
        .unwrap();
    assert!(
        built.status.success(),
        "build failed: {}",
        String::from_utf8_lossy(&built.stderr)
    );
    let harness = dir.join("check.mjs");
    fs::write(
        &harness,
        r#"import { run_once } from "./lib.mjs";
let trapped = "";
try { run_once(0n); } catch (e) { trapped = e.code; }
const after = run_once(4n);
console.log(trapped + ":" + after.toString());
"#,
    )
    .unwrap();
    let out = Command::new("node")
        .current_dir(dir)
        .arg(&harness)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "node failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(String::from_utf8(out.stdout).unwrap(), "SHK-R002:25\n");
}

#[test]
fn stage2_js_core_supports_effectful_trait_objects_and_prelude_callbacks() {
    if !has_stage2() {
        return;
    }
    let source = fs::read_to_string(
        root().join("crates/shiki-cli/tests/fixtures/effect_handlers/indirect.shiki"),
    )
    .unwrap();
    assert_parity("indirect", &source, false);
}
