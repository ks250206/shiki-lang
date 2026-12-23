//! ADR 0351 and ADR 0367. `async`, generators and `Task` on Wasm use the Core
//! state machine and the executor of compiler/wasm_tasks.shiki. Every program
//! must print what the reference interpreter prints and fail where it fails,
//! on `wasm-gc`, `wasm` (WASI preview 1) and `wasip2`.
#![cfg(not(target_family = "wasm"))]
#[path = "selfhost/stage1.rs"]
mod stage1;
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::OnceLock,
};

fn compiler() -> &'static Path {
    static STAGE: OnceLock<(tempfile::TempDir, PathBuf)> = OnceLock::new();
    &STAGE
        .get_or_init(|| {
            let dir = tempfile::tempdir().unwrap();
            let exe = dir.path().join("compiler.exe");
            match std::env::var_os("SHIKI_TEST_STAGE2") {
                Some(stage) => drop(fs::copy(stage, &exe).unwrap()),
                None => stage1::build(&exe),
            }
            (dir, exe)
        })
        .1
}

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// The targets that this machine can run.
fn targets() -> &'static [&'static str] {
    static TARGETS: OnceLock<Vec<&'static str>> = OnceLock::new();
    TARGETS.get_or_init(|| {
        if Command::new("wasmtime").arg("--version").output().is_ok() {
            vec!["wasm-gc", "wasm", "wasip2"]
        } else {
            eprintln!("Wasmtime unavailable: WASI is skipped");
            vec!["wasm-gc"]
        }
    })
}

fn run(dir: &Path, target: &str) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_shiki"));
    command
        .current_dir(dir)
        .env_remove("SHIKI_PIPELINE")
        .env_remove("SHIKI_STAGE2_BIN")
        .args(["run", "main.shiki"]);
    if target != "interpreter" {
        command
            .env("SHIKI_STAGE2_BIN", compiler())
            .args(["--target", target]);
    }
    command.output().unwrap()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// `LINE:COLUMN` and the code of the error in a diagnostic, if there is one.
fn failure(output: &Output) -> Option<(String, String)> {
    let stderr = text(&output.stderr);
    let (_, rest) = stderr.split_once(".shiki:")?;
    let (at, rest) = rest.split_once(": error[")?;
    Some((at.to_string(), rest.split_once(']')?.0.to_string()))
}

/// The interpreter and every target agree on stdout, status and the failure.
fn same(name: &str, source: &str) -> Output {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("main.shiki"), source).unwrap();
    let expected = run(dir.path(), "interpreter");
    for target in targets() {
        let actual = run(dir.path(), target);
        assert_eq!(
            text(&actual.stdout),
            text(&expected.stdout),
            "{name} on {target}: {}",
            text(&actual.stderr)
        );
        assert_eq!(failure(&actual), failure(&expected), "{name} on {target}");
        assert_eq!(
            actual.status.success(),
            expected.status.success(),
            "{name} on {target}: {}",
            text(&actual.stderr)
        );
    }
    expected
}

macro_rules! fixtures {
    ($dir:literal: $($name:literal),* $(,)?) => {
        &[$(($name, include_str!(concat!("fixtures/", $dir, "/", $name, ".shiki")))),*]
    };
}

fn all(fixtures: &[(&str, &str)]) {
    compiler();
    std::thread::scope(|scope| {
        for lane in 0..3 {
            scope.spawn(move || {
                for (name, source) in fixtures.iter().skip(lane).step_by(3) {
                    same(name, source);
                }
            });
        }
    });
}

#[test]
fn portable_async_runs_on_every_target() {
    let out = same(
        "portable_async",
        include_str!("../../../examples/portable_async.shiki"),
    );
    assert_eq!(text(&out.stdout), "4\n5\n[16, 25]\nErr(\"timeout\")\n");
}

/// The programs of the Native coroutines, except those that need a file, a
/// stream or a dependency (#648, #649).
#[test]
fn native_coroutine_programs_match_the_interpreter() {
    all(fixtures!["native_async":
        "values", "temps", "traits", "recursive", "errors", "cancel", "failure", "combinators",
        "generators", "liveness", "nested", "guards", "buffered_failure", "select_cleanup", "composed",
    ]);
}

#[test]
fn suspension_cleanup_and_early_drop_match_the_interpreter() {
    all(fixtures!["wasm_async": "suspension", "losers", "generators", "unfinished"]);
}

/// Losing, expired and cancelled tasks, with the text itself: the
/// interpreter must not change along with the targets unnoticed.
#[test]
fn abandoned_tasks_clean_up_innermost_first() {
    let out = same("losers", include_str!("fixtures/wasm_async/losers.shiki"));
    let stdout = text(&out.stdout);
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
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("main.shiki"), source).unwrap();
        let out = run(dir.path(), target);
        if out.status.success() {
            return order;
        }
        let (at, code) = failure(&out).unwrap_or_else(|| panic!("{target}: {out:?}"));
        if code != "SHK-R003" {
            // The fault that ended the traversal, not a cleanup.
            return order;
        }
        let line: usize = at.split_once(':').unwrap().0.parse().unwrap();
        assert!(held.insert(line - 2), "{target}: {out:?}");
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
    let out = Command::new(env!("CARGO_BIN_EXE_shiki"))
        .current_dir(dir.path())
        .env("SHIKI_STAGE2_BIN", compiler())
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
    let mut queue = vec!["wasmgc", "wasm_tasks", "wasm_iters", "component", "testing"]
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
