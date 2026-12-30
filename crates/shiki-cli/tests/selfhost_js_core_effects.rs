//! Issue #734: Synchronous `Op.Handle` / `Op.Perform` directly in JS Core.
//!
//! Named `selfhost_js_core_effects` so CI executes it in both Stage 0 builds
//! and the `selfhost` job (`SHIKI_TEST_STAGE2`). Verifies exact stdout, exit
//! status, and trap/span parity across Interpreter, Native Core, JS Core
//! (`--pipeline core` and `--pipeline auto`), and (when Stage 2 is present)
//! WasmGC and Stage 0 ↔ Stage 2 byte-for-byte JS + Source Map v3 parity.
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
        "SHIKI_TEST_EMITTER",
        "SHIKI_STAGE2_HANDOFF",
        "SHIKI_TEST_FORCE_LEGACY_FALLBACK",
        "SHIKI_OPT_DISABLE",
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

fn build_js_core(dir: &Path, stage: Option<&Path>, pipeline: &str, out_name: &str) -> PathBuf {
    let out_mjs = dir.join(out_name);
    let trace = dir.join(format!("trace_{out_name}.jsonl"));
    let built = shiki_cmd(dir, stage)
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
        "js build ({pipeline}) failed: {}",
        String::from_utf8_lossy(&built.stderr)
    );
    let trace_text = fs::read_to_string(&trace).unwrap();
    let row: Value = serde_json::from_str(trace_text.trim()).unwrap();
    assert_eq!(
        row["actualRoute"], "core",
        "({pipeline}) must route to JS Core: {row}"
    );
    if has_stage2() {
        assert_eq!(row["frontend"], "stage2", "({pipeline}): {row}");
        assert_eq!(
            row["events"].as_array().unwrap().last().unwrap()["by"],
            "stage2",
            "({pipeline}) must be emitted directly by Stage 2: {row}"
        );
    }
    out_mjs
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
        let out_mjs = build_js_core(
            dir,
            stage.as_deref(),
            pipeline,
            &format!("out_{pipeline}.mjs"),
        );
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

/// Issue #1113. Only Stage 2 routes the console on native and JS.
#[test]
fn console_handler_fixtures_match_across_targets_on_js_core() {
    if !has_stage2() {
        return;
    }
    let fixtures = root().join("crates/shiki-cli/tests/fixtures/effect_handlers");
    let programs = [
        "capture",
        "capture_dag",
        "capture_limit",
        "capture_pure",
        "capture_rendered",
        "capture_trap",
        "cleanup_assert",
        "console_handle_trap",
        "values",
    ];
    std::thread::scope(|scope| {
        for lane in programs.chunks(3) {
            let fixtures = &fixtures;
            scope.spawn(move || {
                for name in lane {
                    let source = fs::read_to_string(fixtures.join(format!("{name}.shiki")));
                    assert_parity(name, &source.unwrap(), false);
                }
            });
        }
    });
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
fn call_limit_span_distinguishes_closures_from_named_functions() {
    // 1. Handle with a lambda body hitting CALL_LIMIT reports the Handle invocation span.
    let handle_lambda = r#"effect Ask() -> Int

fn dive(n: Int) -> Int {
  if n == 0 {
    Ask.handle(fn() effects { Ask } { Ask() }, fn() { 1 })
  } else {
    dive(n - 1) + 1
  }
}

fn main() effects { Console } {
  println(dive(9998))
}
"#;
    let handle_site = "Ask.handle(fn() effects { Ask } { Ask() }, fn() { 1 })";
    let handle_start = handle_lambda.find(handle_site).unwrap() as u64;
    let handle_end = handle_start + handle_site.len() as u64;

    // 2. Perform with a lambda handler hitting CALL_LIMIT reports the Perform invocation span.
    let perform_lambda = r#"effect Ask() -> Int

fn dive(n: Int) -> Int effects { Ask } {
  if n == 0 {
    Ask()
  } else {
    dive(n - 1) + 1
  }
}

fn main() effects { Console } {
  println(Ask.handle(fn() effects { Ask } { dive(9997) }, fn() { 42 }))
}
"#;
    let perform_site = "Ask()";
    let perform_start = perform_lambda.rfind(perform_site).unwrap() as u64;
    let perform_end = perform_start + perform_site.len() as u64;

    // 3. Handle with a named function item hitting CALL_LIMIT reports the function's span
    // (keep `leaf` non-inlined by passing `n` or keeping SHIKI_OPT_DISABLE=all for the exact check).
    let handle_named = r#"effect Ask() -> Int

fn leaf() -> Int effects { Ask } {
  let a = Ask()
  let b = Ask()
  a + b
}

fn dive(n: Int) -> Int {
  if n == 0 {
    Ask.handle(leaf, fn() { 2 })
  } else {
    dive(n - 1) + 1
  }
}

fn main() effects { Console } {
  println(dive(9998))
}
"#;
    let leaf_start = handle_named.find("leaf()").unwrap() as u64;
    let leaf_end = leaf_start + "leaf".len() as u64;

    let stage = stage2_bin();
    for (name, source, expected_span) in [
        (
            "handle_lambda_depth",
            handle_lambda,
            (handle_start, handle_end),
        ),
        (
            "perform_lambda_depth",
            perform_lambda,
            (perform_start, perform_end),
        ),
        ("handle_named_depth", handle_named, (leaf_start, leaf_end)),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        fs::write(dir.join("main.shiki"), source).unwrap();

        let vm = observed(
            &shiki_cmd(dir, stage.as_deref())
                .env("SHIKI_OPT_DISABLE", "all")
                .args([
                    "run",
                    "main.shiki",
                    "--target",
                    "interpreter",
                    "--pipeline",
                    "core",
                    "--format=json",
                ])
                .output()
                .unwrap(),
            &format!("{name} vm"),
        );
        assert_eq!(
            vm.2,
            Some((
                "SHK-R005".into(),
                "call depth limit exceeded".into(),
                expected_span.0,
                expected_span.1,
            )),
            "{name}: VM span mismatch"
        );

        let out_mjs = dir.join("out.mjs");
        let built = shiki_cmd(dir, stage.as_deref())
            .env("SHIKI_OPT_DISABLE", "all")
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
            "{name}: js build failed: {}",
            String::from_utf8_lossy(&built.stderr)
        );
        let js = run_node_module(dir, &out_mjs, &format!("{name} js"));
        assert_eq!(js, vm, "{name}: JS Core CALL_LIMIT span must match Core VM");
    }
}

#[test]
fn exported_js_functions_isolate_roots_and_restore_handlers_on_trap_and_cancel() {
    // Tests:
    // 1. Cross-export isolation: `scoped(() => probe())` must NOT leak `scoped`'s handler
    //    into independently rooted `probe()` (`SHK-E001`).
    // 2. Both caught and propagating errors from `cb` keep `scoped`'s handler intact/cleaned up.
    // 3. Immediately after a trapped handler call (`run_once(0n)` -> `SHK-R002`), calling
    //    `probe()` BEFORE installing any new handler reports `SHK-E001`.
    // 4. Cancellation (`SHK-R009`) thrown through a callback runs `defer`/`errdefer` in LIFO
    //    order while the handler is still active, then unwinds the handler cleanly.
    let source = r#"
effect Ask(x: Int) -> Int

pub fn probe() -> Int effects { Ask } {
  Ask(1)
}

pub fn scoped(cb: fn() -> Int) -> Int effects { Console } {
  Ask.handle(
    fn() effects { Ask, Console } {
      defer { println("scoped-defer:" + Ask(5).to_string()) }
      errdefer { println("scoped-errdefer:" + Ask(6).to_string()) }
      let v = cb()
      v + Ask(2)
    },
    fn(x: Int) -> Int { x * 10 },
  )
}

pub fn run_once(v: Int) -> Int {
  Ask.handle(
    fn() effects { Ask } { Ask(v) },
    fn(x: Int) -> Int { 100 / x },
  )
}
"#;
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(dir.join("main.shiki"), source).unwrap();
    let stage = stage2_bin();
    let out_mjs = build_js_core(dir, stage.as_deref(), "core", "lib.mjs");
    let code = fs::read_to_string(&out_mjs).unwrap();
    assert!(
        !code.contains("let $handlers"),
        "handler stack must live on ctx, not module global"
    );

    let harness = dir.join("check.mjs");
    fs::write(
        &harness,
        r#"import { probe, scoped, run_once } from "./lib.mjs";

const log = [];

// 1. Re-entrant cross-export call: `probe()` inside `scoped(cb)` must see NO handler.
let reentrantCaught = "";
const recovered = scoped(() => {
  try {
    return probe();
  } catch (e) {
    reentrantCaught = e.code;
    return 7n;
  }
});
log.push("recovered=" + reentrantCaught + ":" + recovered.toString());

// 2. Uncaught cross-export SHK-E001 propagating out of `scoped`: clean unwind, no leak.
let propCode = "";
try {
  scoped(() => probe());
} catch (e) {
  propCode = e.code;
}
let afterProp = "";
try {
  probe();
} catch (e) {
  afterProp = e.code;
}
log.push("prop=" + propCode + ":" + afterProp);

// 3. Trap inside handler clause -> immediate `probe()` BEFORE any new handler must be SHK-E001,
//    then subsequent handled call succeeds.
let trapCode = "";
try {
  run_once(0n);
} catch (e) {
  trapCode = e.code;
}
let postTrapProbe = "";
try {
  probe();
} catch (e) {
  postTrapProbe = e.code;
}
const postTrapOk = run_once(4n);
log.push("trap=" + trapCode + ":" + postTrapProbe + ":" + postTrapOk.toString());

// 4. Cancellation (SHK-R009) unwinding through `scoped`: runs errdefer & defer with handler
//    active, then removes handler so `probe()` fails with SHK-E001.
let cancelCode = "";
try {
  scoped(() => {
    throw Object.assign(new Error("0:0:0: error[SHK-R009]: task cancelled"), {
      code: "SHK-R009",
      span: "0:0:0",
    });
  });
} catch (e) {
  cancelCode = e.code;
}
let postCancelProbe = "";
try {
  probe();
} catch (e) {
  postCancelProbe = e.code;
}
log.push("cancel=" + cancelCode + ":" + postCancelProbe);

console.log(log.join("|"));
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
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert_eq!(
        stdout,
        concat!(
            "scoped-defer:50\n",
            "scoped-errdefer:60\n",
            "scoped-defer:50\n",
            "scoped-errdefer:60\n",
            "scoped-defer:50\n",
            "recovered=SHK-E001:27|prop=SHK-E001:SHK-E001|trap=SHK-R002:SHK-E001:25|cancel=SHK-R009:SHK-E001\n",
        )
    );
}

#[test]
fn perform_only_exported_module_emits_preamble_and_reports_unhandled() {
    let source = r#"
effect Ask(x: Int) -> Int

pub fn probe(x: Int) -> Int effects { Ask } {
  Ask(x)
}
"#;
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(dir.join("main.shiki"), source).unwrap();
    let stage = stage2_bin();
    let out_mjs = build_js_core(dir, stage.as_deref(), "core", "perform_only.mjs");
    let code = fs::read_to_string(&out_mjs).unwrap();
    assert!(
        code.contains("function $perform("),
        "perform-only module must emit $perform preamble"
    );

    let harness = dir.join("check.mjs");
    fs::write(
        &harness,
        r#"import { probe } from "./perform_only.mjs";
try {
  probe(7n);
  console.log("unexpected-ok");
} catch (e) {
  console.log(e.code + "|" + e.message);
}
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
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(
        stdout.starts_with("SHK-E001|") && stdout.contains("unhandled operation Ask"),
        "unexpected perform-only output: {stdout:?}"
    );
}

#[test]
fn stage2_cells_and_tasks_compose_with_effects_and_oneshot() {
    if !has_stage2() {
        return;
    }
    assert_parity(
        "cell_group",
        r#"
effect Store[T] {
  fn get() -> T
  fn put(v: T)
}
effect group Both[T] = { Store[T], Console }
fn step(delta: Int) -> Int effects { Both[Int] } {
  Store[Int].put(Store[Int].get() + delta)
  Store[Int].get()
}
fn main() effects { Console, State } {
  let c = Cell.new(10)
  let o = Oneshot(5)
  let d = o.take()
  let r = Store[Int].handle(fn() effects { Both[Int] } { step(d) },
    { get: fn() effects { State } { c.get() }, put: fn(v: Int) effects { State } { c.set(v) } })
  let prev = c.replace(20)
  c.update(fn(x: Int) { x + prev })
  println((r, c.get()))
}
"#,
        false,
    );
    assert_parity(
        "empty_cell",
        r#"
fn main() effects { Console, State } {
  let c = Cell.new(5)
  defer { println(c.get()) }
  defer { c.set(7) }
  defer { println(c.get()); println("unreachable") }
  defer { println(c.replace(8)); println("unreachable") }
  c.update(fn(x: Int) { 1 / (x - 5) })
}
"#,
        false,
    );
    assert_parity(
        "nested_async",
        r#"
async fn add1(x: Int) -> Int effects { Async } { x + 1 }
async fn twice(x: Int) -> Int effects { Async } { await add1(await add1(x)) }
async fn main() effects { Async, Console } {
  let o = Oneshot(40)
  println(await twice(o.take()))
}
"#,
        false,
    );
    assert_parity(
        "async_error",
        r#"
async fn failure() -> Result[Int, String] effects { Async } { Err("lost") }
async fn main() -> Result[Unit, String] effects { Async, Console } {
  println(await failure()?)
  Ok(())
}
"#,
        true,
    );
}

#[test]
fn core_cell_push_grows_linearly_and_preserves_snapshots() {
    if !has_stage2() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(
        dir.join("main.shiki"),
        r#"
pub fn grow(n: Int) -> (Int, Int, Int) effects { State } {
  let c = Cell.new([])
  for i in 0..<n { c.update(fn(xs: Array[Int]) { xs.push(i) }) }
  let alias = c.get()
  c.update(fn(xs: Array[Int]) { xs.push(99) })
  (alias.len(), c.get().len(), c.get()[n])
}

pub fn snapshots() -> (Array[Int], Array[Int], Array[Int]) effects { State } {
  let initial = [1]
  let c = Cell.new(initial)
  c.update(fn(xs: Array[Int]) { xs.push(2) })
  let saved = c.replace(initial)
  c.update(fn(xs: Array[Int]) { xs.push(3) })
  c.set(saved)
  c.update(fn(xs: Array[Int]) { xs.push(4) })
  (initial, saved, c.get())
}
"#,
    )
    .unwrap();
    build_js_core(dir, stage2_bin().as_deref(), "core", "grow.mjs");
    let output = Command::new("node")
        .current_dir(dir)
        .args([
            "--input-type=module",
            "-e",
            r#"
import assert from 'node:assert/strict';
import { grow, snapshots } from './grow.mjs';
assert.deepEqual(snapshots(), [[1n], [1n, 2n], [1n, 2n, 4n]]);
// Bound the work of both spread and slice copies independently of CPU speed.
// The snapshot at the end should cost at most one additional full copy.
const n = 80000;
let copied = 0;
const iter = Array.prototype[Symbol.iterator], slice = Array.prototype.slice;
function count(xs) {
  if (xs.length >= 64 && (copied += xs.length) > 4 * n)
    throw new Error('repeated full array copies in Cell.update');
}
Array.prototype[Symbol.iterator] = function() { count(this); return iter.call(this); };
Array.prototype.slice = function(...args) { count(this); return slice.apply(this, args); };
try {
  assert.deepEqual(grow(n), [BigInt(n), BigInt(n + 1), 99n]);
} finally {
  Array.prototype[Symbol.iterator] = iter;
  Array.prototype.slice = slice;
}
"#,
        ])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
}

#[test]
fn async_exports_drive_independent_core_frames() {
    if !has_stage2() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(
        dir.join("main.shiki"),
        r#"
pub async fn nap(ms: Int) -> Result[Unit, String] effects { Async, Clock } {
  await Task.sleep(ms)
}
pub async fn next(x: Int) -> Int effects { Async, Clock } {
  let _ = await Task.sleep(1)
  x + 1
}
pub async fn plain(x: Int) -> Int effects { Async } { x }
pub async fn tasks() -> Array[Int] effects { Async, Clock } {
  let o = Oneshot(40)
  let (a, b) = await Task.zip(next(o.take()), plain(8))
  let (i, v) = await Task.select(plain(a), next(b))
  let xs = await Task.all([a, b, i, v], 2, next)
  let ys = await Task.join(next(xs[0]), next(xs[1]))
  xs.concat(ys)
}
"#,
    )
    .unwrap();
    build_js_core(dir, stage2_bin().as_deref(), "core", "jobs.mjs");
    let output = Command::new("node")
        .current_dir(dir)
        .args([
            "--input-type=module",
            "-e",
            r#"
import assert from 'node:assert/strict';
import { nap, next, plain, tasks } from './jobs.mjs';
assert.deepEqual(await nap(1n, {timeout_ms: 20000}), {tag: 'Ok', value: undefined});
assert.match((await nap(20001n, {timeout_ms: 20000})).error, /20 seconds/);
assert.match((await nap(20001n)).error, /10 seconds/);
await assert.rejects(nap(1n, {timeout_ms: 0}), TypeError);
await assert.rejects(plain(3n, {timeout_ms: 20000}), TypeError);
assert(plain(3n) instanceof Promise);
assert.deepEqual(await tasks(), [42n, 9n, 1n, 42n, 43n, 10n]);
assert.deepEqual(await Promise.all([next(5n), next(7n)]), [6n, 8n]);
"#,
        ])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
}

#[test]
fn async_and_host_handlers_route_cleanly_without_miscompilation() {
    let async_effect = r#"
effect Ask(x: Int) -> Int

async fn main() effects { Async, Console } {
  let v = Ask.handle(fn() effects { Ask } { Ask(3) }, fn(x: Int) { x * 7 })
  println(v)
}
"#;
    let host_console = r#"
effect Ask(x: Int) -> Int

fn main() effects { Console } {
  let (v, text) = Console.capture(fn() effects { Console } {
    Ask.handle(
      fn() effects { Ask, Console } {
        println(Ask(4))
        Ask(5)
      },
      fn(x: Int) { x + 10 },
    )
  })
  print(text)
  println(v)
}
"#;
    let stage = stage2_bin();
    for (name, source) in [
        ("async_with_user_effect", async_effect),
        ("console_capture_with_user_effect", host_console),
    ] {
        // Stage 2 has frames for async functions and routes the console.
        if has_stage2() {
            assert_parity(name, source, false);
            continue;
        }
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        fs::write(dir.join("main.shiki"), source).unwrap();

        // Stage 0 async and host handlers still require the legacy backend.
        let core_out = dir.join("refused.mjs");
        let core_trace = dir.join("core.jsonl");
        let core_build = shiki_cmd(dir, stage.as_deref())
            .env("SHIKI_PIPELINE_TRACE", &core_trace)
            .args([
                "build",
                "main.shiki",
                "--target",
                "js",
                "--pipeline",
                "core",
                "-o",
            ])
            .arg(&core_out)
            .output()
            .unwrap();
        assert_eq!(core_build.status.code(), Some(1), "{name}: core must fail");
        assert!(
            String::from_utf8_lossy(&core_build.stderr).contains("SHK-B001"),
            "{name}: {}",
            String::from_utf8_lossy(&core_build.stderr)
        );
        assert!(!core_out.exists(), "{name}: refused build wrote output");
        let row: Value =
            serde_json::from_str(fs::read_to_string(&core_trace).unwrap().trim()).unwrap();
        assert_eq!(row["actualRoute"], "unsupported", "{name}: {row}");

        // `--pipeline auto` must fall back cleanly and match interpreter output.
        let auto_out = dir.join("auto.mjs");
        let auto_trace = dir.join("auto.jsonl");
        let auto_build = shiki_cmd(dir, stage.as_deref())
            .env("SHIKI_PIPELINE_TRACE", &auto_trace)
            .args([
                "build",
                "main.shiki",
                "--target",
                "js",
                "--pipeline",
                "auto",
                "-o",
            ])
            .arg(&auto_out)
            .output()
            .unwrap();
        assert!(
            auto_build.status.success(),
            "{name}: auto build failed: {}",
            String::from_utf8_lossy(&auto_build.stderr)
        );
        let auto_row: Value =
            serde_json::from_str(fs::read_to_string(&auto_trace).unwrap().trim()).unwrap();
        assert_eq!(
            auto_row["actualRoute"], "legacy_fallback",
            "{name}: {auto_row}"
        );

        let interp = observed(
            &shiki_cmd(dir, stage.as_deref())
                .args([
                    "run",
                    "main.shiki",
                    "--target",
                    "interpreter",
                    "--format=json",
                ])
                .output()
                .unwrap(),
            &format!("{name} interpreter"),
        );
        let js = run_node_module(dir, &auto_out, &format!("{name} auto js"));
        assert_eq!(js, interp, "{name}: fallback output mismatch");
    }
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

#[test]
fn stage0_and_stage2_emit_byte_identical_js_core_and_sourcemap() {
    if !has_stage2() {
        return;
    }
    let source = fs::read_to_string(root().join("tests/conformance/user-effects.shiki")).unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let s0_dir = tmp.path().join("stage0");
    let s2_dir = tmp.path().join("stage2");
    fs::create_dir_all(&s0_dir).unwrap();
    fs::create_dir_all(&s2_dir).unwrap();
    fs::write(s0_dir.join("user-effects.shiki"), &source).unwrap();
    fs::write(s2_dir.join("user-effects.shiki"), &source).unwrap();

    let stage = stage2_bin();
    let build_s0 = shiki_cmd(&s0_dir, None)
        .env("SHIKI_FRONTEND", "stage0")
        .env("SHIKI_OPT_DISABLE", "all")
        .args([
            "build",
            "user-effects.shiki",
            "--target",
            "js",
            "--pipeline",
            "core",
            "-o",
            "out.mjs",
        ])
        .output()
        .unwrap();
    assert!(
        build_s0.status.success(),
        "stage0 build failed: {}",
        String::from_utf8_lossy(&build_s0.stderr)
    );

    let build_s2 = shiki_cmd(&s2_dir, stage.as_deref())
        .env("SHIKI_OPT_DISABLE", "all")
        .args([
            "build",
            "user-effects.shiki",
            "--target",
            "js",
            "--pipeline",
            "core",
            "-o",
            "out.mjs",
        ])
        .output()
        .unwrap();
    assert!(
        build_s2.status.success(),
        "stage2 build failed: {}",
        String::from_utf8_lossy(&build_s2.stderr)
    );

    assert_eq!(
        fs::read(s0_dir.join("out.mjs")).unwrap(),
        fs::read(s2_dir.join("out.mjs")).unwrap(),
        "Stage 0 and Stage 2 JS Core ESM output must be byte-identical"
    );
    assert_eq!(
        fs::read(s0_dir.join("out.mjs.map")).unwrap(),
        fs::read(s2_dir.join("out.mjs.map")).unwrap(),
        "Stage 0 and Stage 2 JS Core Source Map v3 output must be byte-identical"
    );
}

#[path = "selfhost/js_loops.rs"]
mod js_loops;
