//! ADR 0351 and ADR 0367. `async`, generators and `Task` on Wasm use the Core
//! state machine and the executor of compiler/wasm_tasks.shiki. Every program
//! must print what the reference interpreter prints and fail where it fails,
//! on `wasm-gc`, `wasm` (WASI preview 1) and `wasip2`.
#![cfg(not(target_family = "wasm"))]
#[path = "selfhost/fusion.rs"]
mod fusion;
#[macro_use]
#[path = "selfhost/wasm.rs"]
mod wasm;
use std::{collections::BTreeSet, fs, process::Command};
use wasm::*;

#[test]
fn portable_async_runs_on_every_target() {
    let out = same(
        "portable_async",
        include_str!("../../../examples/portable_async.shiki"),
    );
    assert_eq!(out.stdout, "4\n5\n[16, 25]\nErr(\"timeout\")\n");
}

/// The programs of the Native coroutines, except those that need a file, a
/// stream or a dependency (#648, #649).
#[test]
fn native_coroutine_programs_match_the_interpreter() {
    all(fixtures!["native_async":
        "values", "temps", "traits", "recursive", "errors", "cancel", "failure", "combinators",
        "generators", "liveness", "nested", "guards", "buffered_failure", "select_cleanup", "select_order",
        "composed",
    ]);
}

#[test]
fn select_passes_repeated_ready_joins() {
    prints(
        "select_churn",
        include_str!("fixtures/native_async/select_churn.shiki"),
        "(1, 1)\n",
        None,
    );
}

#[test]
fn suspension_cleanup_and_early_drop_match_the_interpreter() {
    all(
        fixtures!["wasm_async": "suspension", "losers", "generators", "unfinished", "groups", "arms", "reported"],
    );
}

/// A failure that nobody waits for leaves no trace in the next one.
#[test]
fn the_failure_of_a_discarded_task_hides_no_later_failure() {
    prints(
        "discarded",
        include_str!("fixtures/wasm_async/discarded.shiki"),
        "(1, 1)\n",
        Some("19:11: error[SHK-R002]: division by zero"),
    );
    prints(
        "discarded_in_tasks",
        include_str!("fixtures/wasm_async/discarded_in_tasks.shiki"),
        "",
        Some("26:6: error[SHK-R007]: index 9 out of bounds for length 2"),
    );
}

/// ADR 0269: the first failure is reported, with its own values.
#[test]
fn a_failing_cleanup_keeps_the_text_of_the_first_failure() {
    let expected = "assertion failed: left == right; left: 1, right: 2";
    let sync = "fn main() {\n  defer { assert 3 == 4 }\n  assert 1 == 2\n}\n";
    let task = "async fn work() -> Int effects { Async, Clock } {\n  defer { assert 3 == 4 }\n  await Task.sleep(1)\n  assert 1 == 2\n  1\n}\nasync fn main() effects { Async, Clock, Console } {\n  println(await Task.join(work(), work()))\n}\n";
    let both = "fn text(n: Int) -> String { \"value \" + n.to_string() }\nasync fn work(n: Int) -> Int effects { Async, Clock } {\n  defer { assert text(n) == \"second\" }\n  defer { assert 1 / (n - n) == 0 }\n  await Task.sleep(1)\n  assert text(n) == \"first\"\n  n\n}\nasync fn main() effects { Async, Clock, Console } {\n  println(await Task.all([1, 2, 3], 1, work))\n}\n";
    for (name, source, message) in [
        ("sync", sync, expected),
        ("task", task, expected),
        (
            "text",
            both,
            "assertion failed: left == right; left: value 1, right: first",
        ),
    ] {
        let failure = same(name, source).failure.unwrap();
        assert!(failure.ends_with(message), "{name}: {failure}");
    }
}

/// The clock is logical, so both have one answer.
#[test]
fn timers_neither_wrap_nor_overtake_the_first_argument() {
    prints(
        "end_of_time",
        include_str!("fixtures/wasm_async/end_of_time.shiki"),
        "Err(\"timeout\")\n(\"slept past 7\", 1)\nErr(\"timeout\")\n",
        None,
    );
    prints(
        "ties",
        include_str!("fixtures/wasm_async/ties.shiki"),
        "(0, 1)\n(0, 2)\n(0, 1)\n[0, 0, 0]\nErr(\"timeout\")\nOk(Err(\"timeout\"))\n",
        None,
    );
}

/// These tests must fail when Stage 2 does not do the work itself.
#[test]
fn a_program_for_the_host_is_no_artifact() {
    let dir = project("fn main() effects { Console } { println(Simd[F32, 4].splat(1.0)) }\n");
    let refused = std::panic::catch_unwind(|| build(dir.path(), "wasm"));
    assert!(refused.is_err());
    assert!(!dir.path().join("wasm.wasm").exists());
}

#[test]
#[should_panic(expected = "no Stage 2 compiler at")]
fn a_missing_stage_2_is_an_error() {
    prebuilt("SHIKI_TEST_STAGE2", Some("/nonexistent/stage2".into()));
}

/// Losing, expired and cancelled tasks, with the text itself: the
/// interpreter must not change along with the targets unnoticed.
#[test]
fn abandoned_tasks_clean_up_innermost_first() {
    let out = same("losers", include_str!("fixtures/wasm_async/losers.shiki"));
    let stdout = out.stdout;
    let lost = "lost.a defer 2\nlost.a errdefer\nlost.a defer 1\nlost.b defer 2\nlost.b errdefer\nlost.b defer 1\nlost branch\n";
    assert!(stdout.starts_with(lost), "{stdout}");
    for once in ["lost", "late", "twice"] {
        for cleanup in ["defer 1", "defer 2", "errdefer", "branch"] {
            let expected = match (once, cleanup) {
                ("twice", "branch") => 0,
                (_, "branch") | ("twice", _) => 1,
                _ => 2,
            };
            let found = stdout
                .lines()
                .filter(|line| line.starts_with(once) && line.ends_with(cleanup))
                .count();
            assert_eq!(found, expected, "{once} {cleanup}: {stdout}");
        }
    }
}

/// Generators are pure, so only a trap shows that a cleanup ran. Every
/// cleanup fails; the one that surfaces ran first. Without it the next one
/// surfaces, until the program succeeds.
fn cleanup_order(target: &str, body: &str) -> Vec<usize> {
    let mut held = BTreeSet::new();
    let mut order = vec![];
    loop {
        let mut source = String::from("fn close(n: Int) -> Unit {\n");
        for n in 0..8 {
            let fails = if held.contains(&n) { "false" } else { "true" };
            source += &format!("  if n == {n} && {fails} {{ assert n < 0 }}\n");
        }
        source += r#"}
generator fn gen(k: Int, n: Int) -> Iterator[Int] {
  defer { close(k) }
  errdefer { close(7) }
  for i in 0..<n {
    defer { close(k + 1) }
    yield i
  }
}
generator fn outer(k: Int) -> Iterator[Int] {
  defer { close(k) }
  for v in gen(k + 1, 3) {
    yield v
    yield v + 10
  }
}
"#;
        source += body;
        let dir = project(&source);
        let out = if target == "interpreter" {
            interpret(dir.path())
        } else {
            execute(dir.path(), target, &build(dir.path(), target))
        };
        let Some(failure) = out.failure else {
            return order;
        };
        if !failure.contains("error[SHK-R003]") {
            // The fault that ended the traversal, not a cleanup.
            return order;
        }
        let line: usize = failure.split_once(':').unwrap().0.parse().unwrap();
        assert!(held.insert(line - 2), "{target}: {failure}");
        order.push(line - 2);
    }
}

#[test]
fn abandoned_generators_clean_up_in_reverse_order() {
    let value =
        |expression: &str| format!("fn main() effects {{ Console }} {{ println({expression}) }}\n");
    let work = |body: &str| {
        format!(
            "fn work() -> Int {{\n  let mut t = 0\n{body}  t\n}}\nfn main() effects {{ Console }} {{ println(work()) }}\n"
        )
    };
    let arms = |flag: &str| {
        format!(
            "fn pick(flag: Bool) -> Option[Int] {{\n  if flag {{ gen(2, 3).first() }} else {{ gen(4, 3).first() }}\n}}\nfn main() effects {{ Console }} {{ println(pick({flag})) }}\n"
        )
    };
    let cases = [
        ("first", value("gen(0, 5).first()"), vec![1, 0]),
        ("complete", value("gen(0, 2).collect()"), vec![1, 0]),
        ("never pulled", value("gen(0, 5).take(0).collect()"), vec![]),
        ("nested", value("outer(0).take(2).collect()"), vec![2, 1, 0]),
        (
            "any",
            value("gen(0, 4).any(fn(x: Int) { x == 1 })"),
            vec![1, 0],
        ),
        // The second source closes first.
        (
            "zip",
            value("gen(0, 3).zip(gen(2, 3)).first()"),
            vec![3, 2, 1, 0],
        ),
        // A finished part closes before the next one starts.
        (
            "chain",
            value("gen(0, 3).take(1).chain(gen(2, 3)).take(2).collect()"),
            vec![1, 0, 3, 2],
        ),
        (
            "flat_map",
            value("gen(0, 2).flat_map(fn(x: Int) { gen(2 + x * 2, 3).take(1) }).take(2).collect()"),
            vec![3, 2, 1, 5, 4, 0],
        ),
        ("rev", value("gen(0, 4).take(2).rev().first()"), vec![1, 0]),
        (
            "break",
            work("  for v in outer(0) {\n    t += v\n    if v == 11 { break }\n  }\n"),
            vec![2, 1, 0],
        ),
        (
            "return",
            work("  for v in outer(0) { if v == 11 { return v } }\n"),
            vec![2, 1, 0],
        ),
        (
            "outer continue",
            work(
                "  'top: for v in gen(0, 1) {\n    for w in gen(2, 3) {\n      if w == 1 { continue 'top }\n      t += v + w\n    }\n  }\n",
            ),
            vec![3, 2, 1, 0],
        ),
        // Each arm has a traversal and an unwind handler of its own.
        ("first arm", arms("true"), vec![3, 2]),
        ("second arm", arms("false"), vec![5, 4]),
        // The fault itself surfaces, so no cleanup is seen.
        (
            "fault",
            work("  for v in outer(0) { t += 1 / v }\n"),
            vec![],
        ),
    ];
    compiler();
    std::thread::scope(|scope| {
        for lane in 0..4 {
            let cases = &cases;
            scope.spawn(move || {
                for (name, body, expected) in cases.iter().skip(lane).step_by(4) {
                    // One WASI target is enough: wasip2 wraps the same module.
                    for target in ["interpreter"].iter().chain(targets().iter().take(2)) {
                        assert_eq!(&cleanup_order(target, body), expected, "{name} on {target}");
                    }
                }
            });
        }
    });
}

fn core(features: &str, source: &str) -> String {
    use std::io::Write;
    let mut child = Command::new(compiler())
        .args(["lower", "--features", features])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(source.as_bytes())
        .unwrap();
    text(&child.wait_with_output().unwrap().stdout)
}

/// No program can poll a finished frame, because the executor and the
/// traversals drop it. The frame refuses all the same.
#[test]
fn a_finished_frame_refuses_another_poll() {
    let task = core(
        "coroutines,tasks",
        include_str!("fixtures/native_async/cancel.shiki"),
    );
    assert!(task.starts_with("shiki-core "), "{task}");
    let frames = task.matches("$frame\"").count();
    assert!(frames > 0, "{task}");
    assert!(task.contains("SHK-R012 resumed a finished task"), "{task}");
    let generator = core(
        "coroutines,closing",
        include_str!("fixtures/core_features/closing.shiki"),
    );
    assert!(
        generator.contains("SHK-R012 resumed a finished generator"),
        "{generator}"
    );
    for intrinsic in ["iter.begin", "iter.suspend", "iter.resume"] {
        assert!(generator.contains(intrinsic), "{intrinsic}: {generator}");
    }
}

/// `const_fold` kept a `resume` outside its handler when a cleanup always
/// fails, and `pull_loop` lost the target of a `continue` to an outer loop.
#[test]
fn cleanup_that_always_fails_and_outer_continue_compile() {
    same(
        "failing cleanup",
        "fn main() effects { Console } {\n  defer { println(\"after\") }\n  defer {\n    println(\"cleanup\")\n    assert false\n  }\n  println(\"body\")\n}\n",
    );
    same(
        "outer continue",
        "generator fn three() -> Iterator[Int] {\n  yield 1\n  yield 2\n  yield 3\n}\nfn main() effects { Console } {\n  'top: for v in three() {\n    for w in three() {\n      if w == 2 { continue 'top }\n      println(v * w)\n    }\n  }\n}\n",
    );
}

/// `bench --target wasip2` starts a suspending benchmark on the executor.
#[test]
fn a_suspending_benchmark_runs() {
    if !targets().contains(&"wasip2") {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("main.shiki"),
        "async fn step(n: Int) -> Int effects { Async, Clock } {\n  await Task.sleep(5)\n  n\n}\n@bench async fn load() effects { Async, Clock } {\n  let mut t = 0\n  for i in 0..<10 { t += await step(i) }\n  assert t == 45\n}\n",
    )
    .unwrap();
    // The driver only times the module. The Rust backend refuses an `await` in
    // a loop, so it cannot have built it.
    let out = Command::new(compiler())
        .current_dir(dir.path())
        .env("SHIKI_BENCH_DRIVER", env!("CARGO_BIN_EXE_shiki"))
        .args(["bench", "main.shiki", "--target", "wasip2"])
        .args(["--iterations", "3", "--format=json"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    assert!(text(&out.stdout).contains("load"), "{out:?}");
}

/// The modules that produce Wasm never reach the source-level state machine,
/// which only the JIT route of cli.shiki still uses.
#[test]
fn wasm_generation_never_imports_async_legacy() {
    let compiler = root().join("compiler");
    let mut queue = vec![
        "wasmgc",
        "wasm_tasks",
        "wasm_sync",
        "wasm_io",
        "wasm_iters",
        "component",
        "testing",
    ]
    .into_iter()
    .map(String::from)
    .collect::<Vec<_>>();
    let mut seen = BTreeSet::new();
    while let Some(module) = queue.pop() {
        if !seen.insert(module.clone()) {
            continue;
        }
        let Ok(source) = fs::read_to_string(compiler.join(format!("{module}.shiki"))) else {
            continue;
        };
        for line in source.lines() {
            if let Some(rest) = line.strip_prefix("import ") {
                let name = rest.split([' ', '{']).next().unwrap();
                queue.push(name.trim_end_matches('.').to_string());
            }
        }
    }
    assert!(seen.contains("lower") && seen.contains("async_sm"));
    assert!(!seen.contains("async_legacy"), "{seen:?}");
}

#[test]
fn wasmgc_clocks_suspend_without_replaying_user_code() {
    let dir = project(include_str!("wasmgc/clock.shiki"));
    let module = build(dir.path(), "wasm-gc");
    let immediate = project(
        "async fn value() -> Int effects { Async } { 42 }\nasync fn main() effects { Async, Console } { println(await value()) }\n",
    );
    let sync = project(
        r#"fn count(n: Int) -> Int effects { Console } {
  if n == 0 { println(42); 0 } else { 1 + count(n - 1) }
}
fn main() effects { Console } { let _ = count(99) }
"#,
    );
    let nested = project(include_str!("wasmgc/nested_sleep.shiki"));
    let siblings = project(
        r#"fn divide(n: Int) -> Int { 7 / n }
fn outer(n: Int) -> Int { divide(n) }
async fn fail() -> Result[Int, String] effects { Async, Clock } {
  await Task.sleep(1)?
  Ok(outer(0))
}
async fn other() -> Result[Int, String] effects { Async, Clock } {
  await Task.sleep(2)?
  Ok(42)
}
async fn main() effects { Async, Clock, Console } {
  println(await Task.join(fail(), other()))
}
"#,
    );
    let lifted = project(
        r#"fn divide(n: Int) -> Int { 7 / n }
async fn main() -> Result[Unit, String] effects { Async, Clock, Console } {
  let nap = async fn(ms: Int) -> Result[Int, String] effects { Async, Clock } {
    await Task.sleep(ms)?
    Ok(divide(ms - 1))
  }
  println(await nap(1)?)
  Ok(())
}
"#,
    );
    let out = Command::new("node")
        .arg(root().join("crates/shiki-cli/tests/wasmgc/clock.mjs"))
        .arg(module)
        .arg(build(immediate.path(), "wasm-gc"))
        .arg(build(sync.path(), "wasm-gc"))
        .arg(build(nested.path(), "wasm-gc"))
        .arg(build(siblings.path(), "wasm-gc"))
        .arg(build(lifted.path(), "wasm-gc"))
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let run = |policy: &str| {
        fs::write(dir.path().join("policy.json"), policy).unwrap();
        stage2(
            dir.path(),
            &[
                "run",
                "main.shiki",
                "--target",
                "wasm-gc",
                "--policy",
                "policy.json",
            ],
        )
    };
    let allowed = run(r#"{"clock":true}"#);
    assert!(allowed.status.success(), "{allowed:?}");
    assert_eq!(allowed.stdout, b"start\n328351\n");
    for policy in ["{}", r#"{"clock":false}"#] {
        let denied = run(policy);
        assert!(
            !denied.status.success() && denied.stdout.is_empty(),
            "{denied:?}"
        );
        assert!(
            text(&denied.stderr).contains("permission denied: Clock.now_millis"),
            "{denied:?}"
        );
    }
    for policy in [r#"{"clock":"yes"}"#, r#"{"async":true}"#, "[true]"] {
        let invalid = run(policy);
        assert!(
            !invalid.status.success() && invalid.stdout.is_empty(),
            "{invalid:?}"
        );
        assert!(text(&invalid.stderr).contains("SHK-I005"), "{invalid:?}");
    }
}

#[test]
fn wasmgc_clock_errors_and_traps_after_a_timer() {
    for (expr, code) in [
        ("Err(\"after timer\")", "SHK-R011"),
        ("Ok(1 / 0)", "SHK-R002"),
        ("Ok(recurse(1))", "SHK-R005"),
    ] {
        let dir = project(&format!(
            r#"fn recurse(n: Int) -> Int {{ recurse(n + 1) }}
async fn child() -> Result[Int, String] effects {{ Async, Clock, Console }} {{
  defer {{ println("cleanup") }}
  await Task.sleep(1)?
  {expr}
}}
async fn main() -> Result[Unit, String] effects {{ Async, Clock, Console }} {{
  println(await child()?)
  Ok(())
}}
"#
        ));
        let target = "wasm-gc";
        let out = execute(dir.path(), target, &build(dir.path(), target));
        assert_eq!(out.stdout, "cleanup\n");
        assert!(out.failure.as_deref().unwrap().contains(code), "{out:?}");
    }
}

/// A nested sleep puts the whole entry on the engine's secondary stack.
/// The CLI worker's 256 MiB stack must not mask its much smaller limit.
#[test]
fn wasmgc_jspi_depth_traps_before_and_after_nested_sleep() {
    let jspi = Command::new("node")
        .args(["-p", "!!(WebAssembly.promising && WebAssembly.Suspending)"])
        .output()
        .unwrap();
    assert!(jspi.status.success(), "{jspi:?}");
    if text(&jspi.stdout).trim() == "false" {
        eprintln!("JSPI unavailable");
        return;
    }
    for locals in [0, 20] {
        // The values are used after the call to keep them live across it.
        let lets: String = (0..locals)
            .map(|i| format!("  let v{i} = n * {} + {i}\n", i + 3))
            .collect();
        let uses: String = (0..locals).map(|i| format!(" ^ v{i}")).collect();
        for after in [false, true] {
            // Both modules import wait_nested. Only a finite first call
            // reaches the sleep before negative input exhausts the stack.
            let (before, resumed) = if after { (256, -1) } else { (-1, 256) };
            let dir = project(&format!(
                r#"fn recurse(n: Int) -> Int {{
{lets}  let r = if n == 0 {{ 1 }} else {{ 1 + recurse(n - 1) }}
  r{uses}
}}
async fn main() -> Result[Unit, String] effects {{ Async, Clock, Console }} {{
  let nap = async fn(ms: Int) -> Result[Unit, String] effects {{ Async, Clock }} {{
    await Task.sleep(ms)?
    Ok(())
  }}
  defer {{ println("cleanup") }}
  println(recurse({before}))
  await nap(1)?
  println("resumed")
  println(recurse({resumed}))
  Ok(())
}}
"#
            ));
            let module = build(dir.path(), "wasm-gc");
            let bytes = fs::read(&module).unwrap();
            assert!(wasmparser::Parser::new(0).parse_all(&bytes).any(|part| {
                let wasmparser::Payload::ImportSection(section) = part.unwrap() else {
                    return false;
                };
                section.into_imports().any(|item| {
                    let import = item.unwrap();
                    import.module == "shiki:async" && import.name == "wait_nested"
                })
            }));
            let out = execute(dir.path(), "wasm-gc", &module);
            let expected = match (after, locals) {
                (false, _) => "cleanup\n",
                (true, 0) => "257\nresumed\ncleanup\n",
                _ => "6401\nresumed\ncleanup\n",
            };
            assert_eq!(out.stdout, expected, "locals={locals}, after={after}");
            assert!(
                out.failure.as_deref().unwrap().contains("error[SHK-R005]"),
                "{out:?}"
            );
        }
    }
}

#[test]
fn wasmgc_preserves_clock_effect_checks() {
    for (source, code) in [
        (
            "async fn main() effects { Async } { let _ = await Clock.monotonic_nanos() }",
            "SHK-E001",
        ),
        (
            "fn main() effects { Clock } { let _ = Clock.now_millis() }",
            "SHK-E002",
        ),
    ] {
        let dir = project(source);
        // Standalone diagnostics. The packaged frontend can ask the seed
        // to recheck SHK-E002 before reporting it.
        let out = Command::new(compiler())
            .current_dir(dir.path())
            .env_remove("SHIKI_STAGE2_HANDOFF")
            .args([
                "build",
                "main.shiki",
                "--target",
                "wasm-gc",
                "-o",
                "bad.wasm",
            ])
            .output()
            .unwrap();
        assert!(
            !out.status.success() && text(&out.stderr).contains(code),
            "{out:?}"
        );
        assert!(!dir.path().join("bad.wasm").exists());
    }
}

#[test]
fn direct_generators_and_array_flat_maps() {
    for (name, source) in fixtures!("iterator_fusion": "control", "demand", "reuse", "defers", "cleanup", "inner", "fault", "trap")
    {
        let out = same(name, source);
        assert_eq!(
            out.success,
            !matches!(*name, "trap" | "cleanup" | "inner" | "fault"),
            "{name}: {out:?}"
        );
    }
    prints(
        "past the closure environment limit",
        include_str!("fixtures/iterator_fusion/stress.shiki"),
        "15000250001\n15000150000\n10000200001\n",
        None,
    );
}

#[test]
fn fused_cleanup_ownership() {
    // The first trap masks later traps. Compare the debug lines too, so
    // running a suspended generator's errdefer cannot go unnoticed.
    let traces = |stderr: &[u8]| {
        text(stderr)
            .lines()
            .filter(|s| s.starts_with('['))
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    for &(name, source) in fusion::FAILURES
        .iter()
        .chain(&[("collision", fusion::MAIN)])
    {
        let tmp = project(source);
        let dir = tmp.path();
        if name == "collision" {
            fs::write(dir.join("gen.shiki"), fusion::GEN).unwrap();
        }
        let expected = Command::new(env!("CARGO_BIN_EXE_shiki"))
            .current_dir(dir)
            .args([
                "run",
                "main.shiki",
                "--target",
                "interpreter",
                "--pipeline",
                "legacy",
            ])
            .output()
            .unwrap();
        let failed = name != "abandon";
        assert_eq!(!expected.status.success(), failed, "{name}: {expected:?}");
        assert!(!traces(&expected.stderr).is_empty());
        for target in targets() {
            let module = build(dir, target);
            let out = run_module(dir, target, &module, None);
            assert_eq!(out.stdout, expected.stdout, "{name} {target}");
            assert_eq!(
                traces(&out.stderr),
                traces(&expected.stderr),
                "{name} {target}"
            );
            if *target == "wasm-gc" {
                assert!(out.status.success(), "{out:?}");
                let report = dir.join("trap.json");
                assert_eq!(report.exists(), failed, "{name}");
                if failed {
                    assert!(fs::read_to_string(report).unwrap().contains("SHK-R002"));
                }
            } else {
                assert_eq!(!out.status.success(), failed, "{name} {target}");
                if failed {
                    assert!(text(&out.stderr).contains("SHK-R002"), "{out:?}");
                }
            }
        }
    }
}

#[test]
fn nested_fusion_has_bounded_wasm() {
    for &(name, source) in fusion::NESTED {
        let tmp = project(source);
        let dir = tmp.path();
        let expected = interpret(dir);
        assert!(expected.success, "{name}: {expected:?}");
        for target in targets() {
            let start = std::time::Instant::now();
            let module = build(dir, target);
            let elapsed = start.elapsed();
            let bytes = fs::metadata(&module).unwrap().len();
            // Size is deterministic. Allow extra time for concurrent CI jobs.
            assert!(bytes < 100_000, "{name} {target}: {bytes} bytes");
            assert!(elapsed.as_secs() < 10, "{name} {target}: {elapsed:?}");
            assert_eq!(execute(dir, target, &module), expected, "{name} {target}");
        }
    }
}
