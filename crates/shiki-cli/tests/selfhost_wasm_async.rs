//! ADR 0351 and ADR 0367. `async`, generators and `Task` on Wasm use the Core
//! state machine and the executor of compiler/wasm_tasks.shiki. Every program
//! must print what the reference interpreter prints and fail where it fails,
//! on `wasm-gc`, `wasm` (WASI preview 1) and `wasip2`.
//!
//! Stage 2 alone builds every module, and Wasmtime or Node runs the file it
//! wrote. The `shiki` command would lower a program that Stage 2 refuses with
//! the Rust backend instead, and the test would still pass.
#![cfg(not(target_family = "wasm"))]
#[path = "selfhost_link/capture.rs"]
mod capture;
#[path = "selfhost/stage1.rs"]
mod stage1;
use std::{
    collections::BTreeSet,
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::OnceLock,
};

/// The Stage 2 that the environment names. A wrong path is an error: a test
/// of another compiler would prove nothing.
fn prebuilt(name: &str, path: Option<OsString>) -> Option<PathBuf> {
    let path = PathBuf::from(path?);
    assert!(
        path.is_file(),
        "{name}: no Stage 2 compiler at {}",
        path.display()
    );
    Some(path.canonicalize().unwrap())
}

fn compiler() -> &'static Path {
    static STAGE: OnceLock<(Option<tempfile::TempDir>, PathBuf)> = OnceLock::new();
    &STAGE
        .get_or_init(|| {
            for name in ["SHIKI_TEST_STAGE2", "SHIKI_STAGE2_BIN"] {
                if let Some(path) = prebuilt(name, std::env::var_os(name)) {
                    return (None, path);
                }
            }
            let dir = tempfile::tempdir().unwrap();
            let seed = dir.path().join("seed.exe");
            let stage = dir.path().join("stage/app.exe");
            stage1::build(&seed);
            capture::stage2_or_capture(&seed, &stage);
            (Some(dir), stage)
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
            assert!(
                std::env::var_os("SHIKI_REQUIRE_WASI").is_none(),
                "Wasmtime is required"
            );
            eprintln!("Wasmtime unavailable: WASI is skipped");
            vec!["wasm-gc"]
        }
    })
}

/// Run Stage 2 itself. It asks for the Rust backend by creating the file
/// `handoff`, also when its own module does not validate.
fn stage2(dir: &Path, args: &[&str]) -> Output {
    let marker = dir.join("handoff");
    let output = Command::new(compiler())
        .current_dir(dir)
        .env_remove("SHIKI_STAGE2_BIN")
        .env_remove("SHIKI_PIPELINE")
        .env("SHIKI_STAGE2_HANDOFF", &marker)
        .env("SHIKI_NO_CACHE", "1")
        .env("CARGO", "/nonexistent/cargo")
        .env("RUSTC", "/nonexistent/rustc")
        .args(args)
        .output()
        .unwrap();
    assert!(
        !marker.exists(),
        "Stage 2 handed {args:?} to the host: {output:?}"
    );
    output
}

/// Build `main.shiki` of `dir` for `target`.
fn build(dir: &Path, target: &str) -> PathBuf {
    let file = format!("{target}.wasm");
    let output = stage2(
        dir,
        &["build", "main.shiki", "--target", target, "-o", &file],
    );
    assert!(output.status.success(), "{target}: {output:?}");
    let path = dir.join(file);
    let bytes = fs::read(&path).unwrap();
    assert!(bytes.starts_with(b"\0asm"), "{target}");
    assert_eq!(bytes[4..8] == [1, 0, 0, 0], target != "wasip2", "{target}");
    path
}

/// The JavaScript host as `shiki run --target wasm-gc` lays it out.
fn runner() -> &'static Path {
    static RUNNER: OnceLock<(tempfile::TempDir, PathBuf)> = OnceLock::new();
    &RUNNER
        .get_or_init(|| {
            let dir = tempfile::tempdir().unwrap();
            let backend = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/backend");
            for part in ["wasmgc", "javascript"] {
                fs::create_dir(dir.path().join(part)).unwrap();
            }
            for file in [
                "javascript/fmath.mjs",
                "javascript/regex.mjs",
                "wasmgc/host.mjs",
                "wasmgc/crypto.mjs",
                "wasmgc/json.mjs",
                "wasmgc/regex.mjs",
            ] {
                fs::copy(backend.join(file), dir.path().join(file)).unwrap();
            }
            let run = dir.path().join("wasmgc/run.mjs");
            fs::copy(backend.join("wasmgc.js"), &run).unwrap();
            (dir, run)
        })
        .1
}

/// What a program did: standard output, whether it succeeded, and the whole
/// diagnostic from its line number on.
#[derive(Debug, PartialEq)]
struct Outcome {
    stdout: String,
    success: bool,
    failure: Option<String>,
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn outcome(output: &Output) -> Outcome {
    let stderr = text(&output.stderr);
    let failure = stderr
        .split_once("main.shiki:")
        .map(|(_, rest)| rest.trim_end().to_string());
    assert_eq!(output.status.success(), failure.is_none(), "{output:?}");
    Outcome {
        stdout: text(&output.stdout),
        success: output.status.success(),
        failure,
    }
}

fn interpret(dir: &Path) -> Outcome {
    let output = Command::new(env!("CARGO_BIN_EXE_shiki"))
        .current_dir(dir)
        .env_remove("SHIKI_PIPELINE")
        .env_remove("SHIKI_STAGE2_BIN")
        .args(["run", "main.shiki"])
        .output()
        .unwrap();
    outcome(&output)
}

/// Run a module that `build` wrote, without any compiler.
fn execute(dir: &Path, target: &str, module: &Path) -> Outcome {
    if target != "wasm-gc" {
        let output = Command::new("wasmtime")
            .current_dir(dir)
            .args(["run", "-W"])
            .arg("gc=y,function-references=y,exceptions=y,max-wasm-stack=8388608")
            .arg(module)
            .output()
            .unwrap();
        return outcome(&output);
    }
    let report = dir.join("trap.json");
    let output = Command::new("node")
        .current_dir(dir)
        .arg(runner())
        .arg(module)
        .arg(&report)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let failure = fs::read(&report).ok().map(|bytes| {
        fs::remove_file(&report).unwrap();
        let sites: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        let site = &sites[0];
        // Offsets count bytes and columns count characters.
        let source = fs::read_to_string(dir.join("main.shiki")).unwrap();
        let before = &source[..site[2].as_u64().unwrap() as usize];
        let line = before.rsplit('\n').next().unwrap();
        format!(
            "{}:{}: error[{}]: {}",
            before.matches('\n').count() + 1,
            line.chars().count() + 1,
            site[4].as_str().unwrap(),
            site[5].as_str().unwrap()
        )
    });
    Outcome {
        stdout: text(&output.stdout),
        success: failure.is_none(),
        failure,
    }
}

fn project(source: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("main.shiki"), source).unwrap();
    dir
}

fn compare(name: &str, dir: &Path, expected: &Outcome) {
    for target in targets() {
        let module = build(dir, target);
        assert_eq!(
            &execute(dir, target, &module),
            expected,
            "{name} on {target}"
        );
    }
}

/// The interpreter and every target agree on stdout, status and the whole
/// text of the failure.
fn same(name: &str, source: &str) -> Outcome {
    let dir = project(source);
    let expected = interpret(dir.path());
    compare(name, dir.path(), &expected);
    expected
}

/// For programs whose tasks race on the threads of the interpreter, or whose
/// time is too long for a real clock.
fn prints(name: &str, source: &str, stdout: &str, failure: Option<&str>) {
    let expected = Outcome {
        stdout: stdout.into(),
        success: failure.is_none(),
        failure: failure.map(String::from),
    };
    compare(name, project(source).path(), &expected);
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
    assert_eq!(out.stdout, "4\n5\n[16, 25]\nErr(\"timeout\")\n");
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
    let dir = project(
        "async fn main() -> Result[Unit, String] effects { Async, Console } {\n  let q: Channel[Int] = (await Channel.new[Int](1))?\n  println(await Channel.select([q]))\n  Ok(())\n}\n",
    );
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
