//! ADR 0352. Stage 2 runs tasks on worker threads and lowers `std.sync` and
//! the synchronization primitives for `--target native --pipeline core`.
//! Every program has a finite run time, must print what the reference
//! interpreter prints for one and several workers, and must leave no task,
//! waiter, handle, message or timer behind. The move analysis reports the
//! same uses as `crates/shiki-interpreter/tests/affine.rs`.
#![cfg(not(target_family = "wasm"))]
#[path = "selfhost/stage1.rs"]
mod stage1;
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    sync::OnceLock,
    time::{Duration, Instant},
};

macro_rules! fixtures {
    ($($name:literal),* $(,)?) => {
        &[$(($name, include_str!(concat!("fixtures/", $name, ".shiki")))),*]
    };
}

const PROGRAMS: &[(&str, &str)] = fixtures![
    "native_sync/ownership",
    "native_sync/stress",
    "native_sync/moves",
    "native_sync/nested",
    "native_sync/retry",
    "native_sync/providers",
    "native_sync/cancellation",
    "native_sync/loops",
    "native_sync/once",
    "native_sync/bursts",
    "channels",
    "rendezvous",
    "locks",
    "channel-chain",
    "sync-445",
];

const LIMIT: Duration = Duration::from_secs(60);

fn compiler() -> &'static Path {
    static STAGE: OnceLock<(tempfile::TempDir, PathBuf)> = OnceLock::new();
    &STAGE
        .get_or_init(|| {
            let dir = tempfile::tempdir().unwrap();
            let exe = dir.path().join("stage1.exe");
            stage1::build(&exe);
            (dir, exe)
        })
        .1
}

// A hang is a failure, not a stuck test run.
fn finish(mut cmd: Command) -> Output {
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let pipe = |mut from: Box<dyn std::io::Read + Send>| {
        std::thread::spawn(move || {
            let mut out = vec![];
            from.read_to_end(&mut out).unwrap();
            out
        })
    };
    let out = pipe(Box::new(child.stdout.take().unwrap()));
    let err = pipe(Box::new(child.stderr.take().unwrap()));
    let start = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if start.elapsed() > LIMIT {
            child.kill().unwrap();
            child.wait().unwrap();
            panic!("{cmd:?} did not finish in {LIMIT:?}");
        }
        std::thread::sleep(Duration::from_millis(2));
    };
    Output {
        status,
        stdout: out.join().unwrap(),
        stderr: err.join().unwrap(),
    }
}

fn stage(dir: &Path, args: &[&str]) -> Command {
    let mut cmd = Command::new(compiler());
    cmd.current_dir(dir).args(args);
    cmd
}

fn build(dir: &Path, name: &str, exe: &str, cc: Option<&Path>) {
    let trace = dir.join(format!("{exe}.trace"));
    let source = format!("{name}.shiki");
    let mut cmd = stage(
        dir,
        &[
            "build",
            &source,
            "--target",
            "native",
            "--pipeline",
            "core",
            "-o",
            exe,
        ],
    );
    if let Some(cc) = cc {
        cmd.arg("--cc").arg(cc);
    }
    let o = cmd.env("SHIKI_PIPELINE_TRACE", &trace).output().unwrap();
    assert!(o.status.success(), "{name}: {o:?}");
    let route = fs::read_to_string(trace).unwrap();
    for key in ["\"frontend\":\"stage2\"", "\"actualRoute\":\"core\""] {
        assert!(route.contains(key), "{name}: {route}");
    }
}

fn native(dir: &Path, exe: &str, workers: Option<usize>, args: &[&str]) -> Output {
    let mut cmd = Command::new(dir.join(exe));
    cmd.current_dir(dir)
        .args(args)
        .env("SHIKI_NATIVE_COUNTS", "1")
        .env("ASAN_OPTIONS", "detect_leaks=1:abort_on_error=0")
        .env("UBSAN_OPTIONS", "halt_on_error=1:print_stacktrace=1");
    match workers {
        Some(n) => cmd.env("SHIKI_ASYNC_WORKERS", n.to_string()),
        None => cmd.env_remove("SHIKI_ASYNC_WORKERS"),
    };
    finish(cmd)
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn count(stderr: &str, key: &str) -> u64 {
    let at = stderr
        .find(&format!("{key}="))
        .unwrap_or_else(|| panic!("{key} in {stderr}"));
    stderr[at + key.len() + 1..]
        .split(|c: char| !c.is_ascii_digit())
        .next()
        .unwrap()
        .parse()
        .unwrap()
}

/// Nothing outlives the program: neither memory nor host objects.
fn balanced(name: &str, stderr: &str) {
    let [alloc, free, retain, release] =
        ["alloc_count", "free_count", "retain_count", "release_count"].map(|k| count(stderr, k));
    assert_eq!(alloc, free, "{name}: {stderr}");
    assert_eq!(release, retain + alloc, "{name}: {stderr}");
    // Only this program needs no executor, so it has no such counters.
    if name.starts_with("moves") {
        assert!(!stderr.contains("async_workers="), "{name}: {stderr}");
        return;
    }
    for key in [
        "live_tasks",
        "live_waiters",
        "live_handles",
        "live_messages",
        "live_timers",
    ] {
        assert_eq!(count(stderr, key), 0, "{name}: {stderr}");
    }
}

// Standard error without the counters.
fn diagnostics(stderr: &[u8]) -> String {
    text(stderr)
        .lines()
        .filter(|l| {
            !l.contains("alloc_count=")
                && !l.contains("retain_count=")
                && !l.contains("async_workers=")
                && !l.contains("host_open_count=")
                && !l.starts_with("parallel_")
        })
        .map(|l| format!("{l}\n"))
        .collect()
}

fn interpreter(dir: &Path, name: &str) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_shiki"));
    cmd.current_dir(dir).args(["run", &format!("{name}.shiki")]);
    finish(cmd)
}

// ASan and UBSan, when the host C compiler can link them. The runtime and
// the adapter are C; the archive is built without instrumentation, but its
// allocations still go through the checked allocator.
fn sanitizer(dir: &Path) -> Option<PathBuf> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    let wrapper = dir.join("cc-san");
    fs::write(
        &wrapper,
        "#!/bin/sh\nexec cc -fsanitize=address,undefined -fno-sanitize-recover=undefined -fno-omit-frame-pointer \"$@\"\n",
    )
    .unwrap();
    {
        #[cfg(unix)]
        use std::os::unix::fs::PermissionsExt;
        #[cfg(unix)]
        fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o755)).unwrap();
    }
    fs::write(dir.join("probe.c"), "int main(void) { return 0; }\n").unwrap();
    let probe = Command::new(&wrapper)
        .current_dir(dir)
        .args(["probe.c", "-o", "probe.exe"])
        .output()
        .ok()?;
    let runs = probe.status.success()
        && Command::new(dir.join("probe.exe"))
            .status()
            .is_ok_and(|s| s.success());
    runs.then_some(wrapper)
}

// #933 and #995. Both repeated ready awaits and suspended channel
// operations reuse poll frames. The receiver keeps a cell across awaits.
#[test]
fn poll_chunks_follow_concurrency() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(
        dir.join("polls.shiki"),
        r#"async fn send(c: Channel[Int]) -> Result[Unit, String] effects { Async } {
  for i in 0..<512 { await Channel.send(c, i)? }
  await Channel.close(c)
}
async fn drain(c: Channel[Int]) -> Result[Int, String] effects { Async, State } {
  let sum = Cell.new(0)
  while true {
    match await Channel.recv(c)? {
      Some(x) => sum.set(sum.get() + x),
      None => break,
    }
  }
  Ok(sum.get())
}
async fn main() -> Result[Unit, String] effects { Async, State, Console } {
  let m = await Mutex.new(0)?
  let a = await Atomic.new(0)?
  for _ in 0..<256 {
    let _ = await Mutex.with(m, fn(v: Int) -> (Int, Int) { (v + 1, v) })?
    let _ = await Atomic.fetch_add(a, 1)?
  }
  let c = await Channel.new[Int](16)?
  let (sent, sum) = await Task.zip(send(c), drain(c))
  sent?
  println((sum?, await Atomic.load(a)?))
  Ok(())
}
"#,
    )
    .unwrap();
    build(dir, "polls", "polls.exe", None);
    for workers in [1, 4] {
        let mut cmd = Command::new(dir.join("polls.exe"));
        cmd.env("SHIKI_ASYNC_WORKERS", workers.to_string())
            .env("SHIKI_NATIVE_COUNTS", "full");
        let out = finish(cmd);
        assert!(out.status.success(), "{out:?}");
        assert_eq!(text(&out.stdout), "(130816, 256)\n");
        let log = text(&out.stderr);
        balanced("polls", &log);
        assert!(count(&log, "chunk_count") < 16, "{log}");
    }
}

#[test]
fn programs_match_the_interpreter_for_any_worker_count() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let san = sanitizer(dir);
    for (path, source) in PROGRAMS {
        let name = path.rsplit('/').next().unwrap();
        // Core has no Debug specifier. This fixture uses it only to report a
        // failed send.
        fs::write(
            dir.join(format!("{name}.shiki")),
            source.replace("{:?}", "{}"),
        )
        .unwrap();
        let exe = format!("{name}.exe");
        build(dir, name, &exe, None);
        let expected = interpreter(dir, name);
        let checked = san.as_ref().map(|cc| {
            let exe = format!("{name}-san.exe");
            build(dir, name, &exe, Some(cc));
            exe
        });
        for exe in [Some(exe), checked].into_iter().flatten() {
            for workers in [1, 4] {
                let label = format!("{exe}, {workers} workers");
                let o = native(dir, &exe, Some(workers), &[]);
                assert_eq!(text(&o.stdout), text(&expected.stdout), "{label}: {o:?}");
                assert_eq!(diagnostics(&o.stderr), text(&expected.stderr), "{label}");
                assert_eq!(o.status.code(), expected.status.code(), "{label}");
                balanced(&label, &text(&o.stderr));
            }
        }
    }
}

fn check(dir: &Path, source: &str) -> String {
    fs::write(dir.join("main.shiki"), source).unwrap();
    let o = finish(stage(dir, &["check", "main.shiki"]));
    text(&o.stderr) + &text(&o.stdout)
}

/// A request to stop that arrives while a task is being resumed still runs the
/// cleanups of the task and of the coroutine it awaits.
#[test]
fn a_cancelled_task_unwinds_at_every_await() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(
        dir.join("unwinding.shiki"),
        include_str!("fixtures/native_sync/unwinding.shiki"),
    )
    .unwrap();
    build(dir, "unwinding", "unwinding.exe", None);
    for workers in [1, 2, 4] {
        for _ in 0..3 {
            let o = native(dir, "unwinding.exe", Some(workers), &[]);
            assert!(o.status.success(), "{o:?}");
            let out = text(&o.stdout);
            let lines = |s: &str| out.lines().filter(|l| *l == s).count();
            // On a slow host a player can be stopped before it starts.
            assert!(lines("+hop") > 0, "{workers} workers");
            for name in ["play", "hop"] {
                let [entered, left] = ["+", "-"].map(|sign| lines(&format!("{sign}{name}")));
                assert_eq!(entered, left, "{name}, {workers} workers");
            }
            assert_eq!(lines("+finished"), 0);
            balanced("unwinding", &text(&o.stderr));
        }
    }
}

/// Issue #1239. A context that nothing can cancel enters functions without the
/// runtime. A deadline turns that off, so both runs of one program must end
/// with the same report: in `main` before and after other tasks, in a sole
/// child, next to siblings, and inside the scopes that can cancel it.
#[test]
fn failures_of_tasks_report_the_same_frames_on_every_entry_path() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(
        dir.join("frames.shiki"),
        include_str!("fixtures/native_sync/frames.shiki"),
    )
    .unwrap();
    build(dir, "frames", "frames.exe", None);
    let run = |args: &[&str], workers: &str, deadline: bool| {
        let mut cmd = Command::new(dir.join("frames.exe"));
        cmd.current_dir(dir)
            .arg("--")
            .args(args)
            .env("SHIKI_ASYNC_WORKERS", workers)
            .env("SHIKI_BACKTRACE", "full")
            .env("SHIKI_NATIVE_COUNTS", "1");
        if deadline {
            cmd.env("SHIKI_NATIVE_TIMEOUT_MS", "1000000");
        }
        finish(cmd)
    };
    for place in ["before", "after", "sole", "sibling", "timeout", "select"] {
        for (failure, code) in [("deep", "SHK-R005"), ("zero", "SHK-R002")] {
            for workers in ["1", "4"] {
                let label = format!("{failure} {place}, {workers} workers");
                let [fast, slow] = [false, true].map(|d| run(&[place, failure], workers, d));
                let report = diagnostics(&fast.stderr);
                assert_eq!(fast.status.code(), Some(1), "{label}: {fast:?}");
                assert!(
                    report.contains(&format!("error[{code}]")),
                    "{label}: {report}"
                );
                assert_eq!(report, diagnostics(&slow.stderr), "{label}");
                assert_eq!(text(&fast.stdout), text(&slow.stdout), "{label}");
                let frames = report.matches(" at ").count();
                if failure == "deep" {
                    assert!(
                        report.contains("more frame(s) omitted"),
                        "{label}: {report}"
                    );
                    assert_eq!(frames, 32, "{label}: {report}");
                } else {
                    assert!(report.contains("divide"), "{label}: {report}");
                    assert!(report.contains("nested"), "{label}: {report}");
                }
                balanced(&label, &text(&fast.stderr));
            }
        }
    }
    // The deadline itself still ends main, also when it only computes.
    let mut cmd = Command::new(dir.join("frames.exe"));
    cmd.current_dir(dir)
        .args(["--", "after", "endless"])
        .env("SHIKI_NATIVE_TIMEOUT_MS", "100");
    let out = finish(cmd);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(text(&out.stderr).contains("error[SHK-R009]"), "{out:?}");
}

/// The interpreter asks for a copyable argument of every method. Stage 2 asks
/// only where the method copies the value, so the output is fixed here.
#[test]
fn a_method_can_hand_on_an_affine_value() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(
        dir.join("generic.shiki"),
        include_str!("fixtures/native_sync/generic.shiki"),
    )
    .unwrap();
    build(dir, "generic", "generic.exe", None);
    let o = native(dir, "generic.exe", Some(2), &[]);
    let receipts = "[10, 20, 30, 4]\n".repeat(2);
    assert_eq!(text(&o.stdout), format!("41\n1\nc\n(7, 7)\n{receipts}"));
    balanced("generic", &text(&o.stderr));
}

/// Tasks open files, create temporary entries and run child processes at the
/// same time. No descriptor of one child reaches another, a broken pipe ends
/// no program, and every resource is released.
#[cfg(unix)]
#[test]
fn tasks_share_the_host_resources() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let [cat, nothing] = ["cat", "true"].map(|name| {
        ["/bin", "/usr/bin"]
            .map(|bin| format!("{bin}/{name}"))
            .into_iter()
            .find(|path| Path::new(path).is_file())
            .unwrap()
    });
    fs::write(
        dir.join("resources.shiki"),
        include_str!("fixtures/native_sync/resources.shiki")
            .replace("/bin/cat", &cat)
            .replace("/bin/true", &nothing),
    )
    .unwrap();
    fs::write(
        dir.join("policy.json"),
        format!(
            r#"{{"files": {{"root": ".", "allow": ["read", "create", "modify"], "temp": "tmp"}},
            "spawns": [{{"argv": ["{cat}"], "stdin": true}}, {{"argv": ["{nothing}"], "stdin": true}}]}}"#
        ),
    )
    .unwrap();
    let args = ["--policy", "policy.json"];
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_shiki"));
    cmd.current_dir(dir)
        .args(["run", "resources.shiki"])
        .args(args);
    let expected = finish(cmd);
    assert!(expected.status.success(), "{expected:?}");
    build(dir, "resources", "resources.exe", None);
    let mut programs = vec!["resources.exe"];
    if let Some(cc) = sanitizer(dir) {
        build(dir, "resources", "resources-san.exe", Some(&cc));
        programs.push("resources-san.exe");
    }
    for exe in programs {
        for workers in [1, 4, 16] {
            let label = format!("{exe}, {workers} workers");
            let o = native(dir, exe, Some(workers), &args);
            assert_eq!(text(&o.stdout), text(&expected.stdout), "{label}: {o:?}");
            assert_eq!(diagnostics(&o.stderr), "", "{label}");
            assert!(o.status.success(), "{label}: {o:?}");
            let stderr = text(&o.stderr);
            balanced(&label, &stderr);
            let [opened, dropped] =
                ["host_open_count", "host_drop_count"].map(|k| count(&stderr, k));
            assert!(opened >= 12 && opened == dropped, "{label}: {stderr}");
        }
    }
}

/// `Task.sleep` accepts what the policy's `timeout_ms` allows, but always
/// 10 seconds (ADR 0136). The program performs no other host operation.
#[test]
fn a_policy_raises_the_sleep_limit() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(
        dir.join("sleep.shiki"),
        "async fn main() effects { Async, Clock, Console } {\n  for ms in [10001, 12500, 12501] { println(await Task.timeout(100, Task.sleep(ms))) }\n}\n",
    )
    .unwrap();
    build(dir, "sleep", "sleep.exe", None);
    let timeout = "Err(\"timeout\")\n";
    let refused = |limit: &str| {
        format!("Ok(Err(\"duration exceeds {limit}; raise timeout_ms in the policy\"))\n")
    };
    for (policy, expected) in [
        ("{}", refused("10 seconds").repeat(3)),
        ("{\"timeout_ms\":5}", refused("10 seconds").repeat(3)),
        (
            "{\"timeout_ms\":12500}",
            timeout.repeat(2) + &refused("12500 ms"),
        ),
        ("{\"timeout_ms\":600000}", timeout.repeat(3)),
    ] {
        fs::write(dir.join("policy.json"), policy).unwrap();
        let args = ["--policy", "policy.json"];
        let o = native(dir, "sleep.exe", Some(2), &args);
        assert_eq!(text(&o.stdout), expected, "{policy}: {o:?}");
        balanced("sleep", &text(&o.stderr));
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_shiki"));
        cmd.current_dir(dir).args(["run", "sleep.shiki"]).args(args);
        assert_eq!(text(&finish(cmd).stdout), expected, "interpreter: {policy}");
    }
}

/// What could hide a reference cycle from the ownership graph, or run on
/// another thread, is no message, however deeply it is nested. The adapter
/// refuses the same values in `crates/shiki-rt/tests/tasks.c`.
#[test]
fn opaque_values_are_no_messages() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let library = "struct Hook { run: fn() -> Int }\nstruct Shared { cell: Cell[Int] }\nstruct Open { reader: Channel[Int] }\n";
    let mut wrong = vec![];
    for (body, refused) in [
        ("let c = await Channel.new[fn() -> Int](1)?", true),
        ("let c = await Channel.new[Hook](1)?", true),
        ("let c = await Channel.new[Option[Hook]](1)?", true),
        ("let c = await Channel.new[Shared](1)?", true),
        ("let c = await Channel.new[(Int, Cell[Int])](1)?", true),
        ("let c = await Channel.new[Array[Shared]](1)?", true),
        ("let m = await Mutex.new(Hook { run: fn() { 1 } })?", true),
        ("let m = await Mutex.new(Cell.new(1))?", true),
        (
            "let w = await Watch.new(Shared { cell: Cell.new(1) })?",
            true,
        ),
        ("let w = await Broadcast.new[Hook](1)?", true),
        ("let c = await Channel.new[Open](1)?", false),
        ("let c = await Channel.new[Channel[Int]](1)?", false),
        ("let m = await Mutex.new((1, \"a\"))?", false),
        ("let m = await Mutex.new()?", false),
        ("let a = await Atomic.new(1)?", false),
    ] {
        let source = format!(
            "{library}async fn main() -> Result[Unit, String] effects {{ Async, State }} {{\n  {body}\n  Ok(())\n}}\n"
        );
        let out = check(dir, &source);
        let message = out.contains("error[SHK-T007]: ") && out.contains("does not implement Send");
        if message != refused || !refused && !out.is_empty() {
            wrong.push(format!("{body}: {out}"));
        }
        fs::write(dir.join("main.shiki"), &source).unwrap();
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_shiki"));
        cmd.current_dir(dir).args(["check", "main.shiki"]);
        let reference = text(&finish(cmd).stderr);
        assert_eq!(
            reference.contains("does not implement Send"),
            refused,
            "{body}: {reference}"
        );
    }
    // A generic function needs the bound, also for a payload that only the
    // send determines.
    for (bound, refused) in [("T", true), ("T: Send", false)] {
        let out = check(
            dir,
            &format!(
                "async fn put[{bound}](c: Channel[T], x: T) -> Bool effects {{ Async }} {{ (await Channel.send(c, x)).is_ok() }}\nfn main() {{}}\n"
            ),
        );
        if out.contains("error[SHK-T007]: ") != refused {
            wrong.push(format!("{bound}: {out}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The arguments and the result of a grouped task cross threads. A `Cell` or
/// a function with captures does not, and both checkers name the same place.
#[test]
fn children_receive_only_transferable_values() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let library = r#"async fn read(c: Cell[Int]) -> Int effects { Async, State } { c.get() }
async fn add(n: Int, c: Cell[Int]) -> Int effects { Async, State } { c.get() + n }
async fn cell(n: Int) -> Cell[Int] effects { Async, State } { Cell.new(n) }
async fn call(f: fn(Int) -> Int) -> Int effects { Async } { f(1) }
async fn work(n: Int) -> Int effects { Async } { n }
async fn run(f: async fn(Int) -> Int effects { Async }) -> Int effects { Async } { await f(1) }
"#;
    let mut wrong = vec![];
    for (body, refused) in [
        ("Task.join([read(c), work(1)])", true),
        ("Task.zip(work(1), Task.timeout(5, read(c)))", true),
        ("Task.select(work(1), add(1, c))", true),
        ("Task.all([1, 2], 2, fn(n) { add(n, c) })", true),
        ("Task.all([c], 1, read)", true),
        ("Task.zip(cell(1), work(1))", true),
        ("Task.zip(call(fn(n) { n + 1 }), work(1))", true),
        ("Task.zip(Console.capture(read(c)), work(1))", true),
        ("Task.zip(Console.capture(work(2)), work(1))", false),
        ("Task.zip(run(work), work(1))", false),
        ("Task.all([1, 2], 2, work)", false),
        // The task that waits for a single call keeps its cell.
        ("read(c)", false),
        ("Task.timeout(1000, read(c))", false),
    ] {
        let source = format!(
            "{library}async fn main() effects {{ Async, State }} {{
  let c = Cell.new(1)
  let _ = await {body}
}}
"
        );
        let out = check(dir, &source);
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_shiki"));
        cmd.current_dir(dir).args(["check", "main.shiki"]);
        let reference = text(&finish(cmd).stderr);
        assert_eq!(reference.is_empty(), !refused, "{body}: {reference}");
        let same = if refused {
            let (place, _) = reference.split_once(": error").unwrap();
            out.contains(&format!("{place}: error[SHK-T007]: "))
        } else {
            out.is_empty()
        };
        if !same {
            wrong.push(format!("{body}: {out}, not {reference}"));
        }
    }
    assert!(
        wrong.is_empty(),
        "{}",
        wrong.join(
            "
"
        )
    );
}

/// The body of a `Task.all` worker closure is the task of one item. It has no
/// function of its own to return from.
#[test]
fn a_worker_closure_cannot_leave_its_caller() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let library = "async fn work(n: Int) -> Int effects { Async } { n }\nfn half(n: Int) -> Result[Int, String] { if n % 2 == 0 { Ok(n / 2) } else { Err(\"odd\") } }\n";
    for (worker, code) in [
        ("fn(x: Int) { work(half(x)?) }", "SHK-T005"),
        ("fn(x: Int) { work(return Ok(())) }", "SHK-T005"),
        ("fn(x: Int) { let h = half(x)?\n work(h) }", "SHK-E002"),
        (
            "fn(x: Int) { if x == 1 { return Ok(()) }\n work(x) }",
            "SHK-E002",
        ),
        (
            "fn(x: Int) { work([x].iter().map(fn(y: Int) { return y }).sum()) }",
            "",
        ),
        ("fn(x: Int) { work(half(x).unwrap_or(0)) }", ""),
    ] {
        let source = format!(
            "{library}async fn main() -> Result[Unit, String] effects {{ Async, Console }} {{\n  println(await Task.all([2, 3], 2, {worker}))\n  Ok(())\n}}\n"
        );
        fs::write(dir.join("main.shiki"), &source).unwrap();
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_shiki"));
        cmd.current_dir(dir).args(["check", "main.shiki"]);
        for out in [check(dir, &source), text(&finish(cmd).stderr)] {
            if code.is_empty() {
                assert_eq!(out, "", "{worker}");
            } else {
                assert!(out.contains(code), "{worker}: {out}");
            }
        }
    }
}

const LIB: &str = "affine struct Ticket { n: Int }
fn spend(t: Ticket) -> Int { t.n }
fn issue() -> Ticket { Ticket { n: 1 } }
fn copy[T](x: T) -> (T,T) { (x,x) }
affine struct Wrapper { t: Ticket, n: Int }
affine struct Box[T] { item: T }
affine enum Slot[T] { Full(T), Vacant }
fn take(s: Slot[Box[Ticket]]) -> Int { match s { Full(b) => spend(b.item), Vacant => 0 } }
trait Seat { fn seat(self: Self) -> Int }
impl Seat for Ticket { fn seat(self: Self) -> Int { self.n } }
";

/// Each misuse stops the check with SHK-T013 and never reaches the bundled
/// runner, whose own check would hide a missing analysis.
#[test]
fn moved_values_are_diagnosed() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let mut wrong = vec![];
    for (body, reason) in [
        ("let a = t; spend(t);", "value already moved"),
        ("let a = (t, t)", "value already moved"),
        (
            "let a = (t, 0); spend(a.0); println(a.1)",
            "value already moved",
        ),
        (
            "let a = Some(t); println(a.is_some()); println(a)",
            "value already moved",
        ),
        (
            "let a = None; println(a); let b: Option[Ticket] = a",
            "value already moved",
        ),
        ("if true { spend(t); }; spend(t);", "value already moved"),
        (
            "match true { true => { spend(t); }, false => () }; spend(t);",
            "value already moved",
        ),
        (
            "while spend(t) == 0 {}",
            "a loop cannot consume an outer handle",
        ),
        (
            "for i in 0..<2 { spend(t); }",
            "a loop cannot consume an outer handle",
        ),
        (
            "let f = fn() { spend(t) }",
            "closures cannot capture handles",
        ),
        (
            "match Some(t) { Some(v) if spend(v) == 0 => (), _ => () }",
            "a loop or guard cannot consume an outer handle",
        ),
        ("let it = [t]", "type argument must be copyable"),
        (
            "let a = copy(t)",
            "generic function arguments must be copyable",
        ),
        (
            "let f = copy; let a = f(Some(t))",
            "generic function arguments must be copyable",
        ),
        (
            "let a = (0..<2).map(fn(i: Int) { issue() })",
            "type argument must be copyable",
        ),
        (
            "let copy = Some(t).filter(fn(a: Ticket) { spend(a) == 1 })",
            "Option.filter requires a reusable payload",
        ),
        (
            "if let Some(a) = Some(t) { spend(a); spend(a); }",
            "value already moved",
        ),
        (
            "while let Some(a) = Some(t) { spend(a); break }",
            "a loop cannot consume an outer handle",
        ),
        (
            "let u = Ticket { n: 2, ..t }; let k = spend(t)",
            "value already moved",
        ),
        ("let u = Ticket { n: spend(t), ..t }", "value already moved"),
        ("spend(t); println(t.n)", "value already moved"),
        (
            "let f = fn() -> Int { t.n }",
            "closures cannot capture handles",
        ),
        (
            "let w = Wrapper { t, n: 1 }; let k = w.t; println(w.n)",
            "value already moved",
        ),
        (
            "let w = Wrapper { t, n: 1 }; spend(w.t); spend(w.t);",
            "value already moved",
        ),
        (
            "let box = Box { item: t }; let _ = box.item; println(box)",
            "value already moved",
        ),
        (
            "let s = Full(Box { item: t }); if false { take(s); }; take(s);",
            "value already moved",
        ),
        (
            "let vacant = Vacant; println(vacant); take(vacant);",
            "value already moved",
        ),
        (
            "let x: dyn Seat = t",
            "a trait object cannot hold an affine value",
        ),
        (
            "match t { all @ Ticket { n } => println(n) }",
            "that also binds its parts must be copyable",
        ),
        (
            "let mut m = t; for i in 0..<2 { spend(m); }",
            "'m' is moved in an iteration of this loop",
        ),
        (
            "let mut m = t; for i in 0..<2 { if spend(m) > 0 { m = issue() } }",
            "'m' is moved in an iteration of this loop",
        ),
        (
            "let mut m = t; for i in 0..<2 { spend(m); if i > 0 { continue }; m = issue() }",
            "'m' is moved in an iteration of this loop",
        ),
        (
            "let mut m = t; while true { spend(m); }",
            "'m' is moved in an iteration of this loop",
        ),
        (
            "let mut m = t; for a in 0..<2 { for b in 0..<2 { spend(m); }; m = issue() }",
            "'m' is moved in an iteration of this loop",
        ),
        (
            "let mut m = t; for i in 0..<2 { spend(m); break }; spend(m);",
            "value already moved",
        ),
        (
            "let mut m = t; while spend(m) > 0 { m = issue() }; spend(m);",
            "value already moved",
        ),
        (
            "let mut m = t; match 1 { _ if spend(m) > 0 => (), _ => () }",
            "a loop or guard cannot consume an outer handle",
        ),
        ("let mut m = t; spend(m); m.n = 2", "value already moved"),
        (
            "let mut m = t; defer { let x = spend(m) }; m = issue(); let b = spend(m)",
            "value already moved",
        ),
        (
            "let mut m = t; let a = spend(m); defer { m = issue() }; let b = spend(m)",
            "value already moved",
        ),
        (
            "let mut m = t; let a = spend(m); let ok = false && { m = issue(); true }; let b = spend(m)",
            "value already moved",
        ),
    ] {
        let out = check(
            dir,
            &format!("{LIB}fn main() effects {{ Console }} {{ let t = issue(); {body} }}"),
        );
        if !(out.contains("error[SHK-T013]: ") && out.contains(reason)) {
            wrong.push(format!("{body}: {out}"));
        }
    }
    for (item, reason) in [
        (
            "struct Bag { inner: Option[Ticket] }",
            "use an affine struct to store this field",
        ),
        (
            "enum Sack { Wrap(Ticket) }",
            "use an affine enum to store this payload",
        ),
        (
            "fn f(t: Ticket) requires spend(t) == 1\n{}",
            "contracts cannot consume handles",
        ),
        (
            "fn f() -> Ticket ensures spend(result) == 1\n{ issue() }",
            "contracts cannot consume handles",
        ),
        (
            "fn f(xs: Array[Ticket]) {}",
            "type argument must be copyable",
        ),
        (
            "fn f(xs: Mutex[Ticket]) {}",
            "type argument must be copyable",
        ),
        (
            "affine enum Outer[A,B] { Hide(Inside[B,A]), Empty }\naffine struct Inside[X,Y] { next: Option[Outer[Y,X]], x: X, ys: Array[Y] }\nfn f(x: Outer[Ticket, Int]) {}",
            "type argument must be copyable",
        ),
        // The iterator of a generator can run again from the start.
        (
            "generator fn once(t: Ticket) -> Iterator[Int] { yield 0\n yield spend(t) }",
            "a generator cannot take a handle",
        ),
        (
            "generator fn once(t: Option[Box[Ticket]]) -> Iterator[Int] { yield 0 }",
            "a generator cannot take a handle",
        ),
        (
            "generator fn once() -> Iterator[Int] { let t = issue()\n yield 0\n yield spend(t) }",
            "'t' cannot live across yield",
        ),
        (
            "generator fn once() -> Iterator[Int] { let mut t = issue()\n for i in 0..<3 { yield i\n spend(t);\n t = issue() } }",
            "'t' cannot live across yield",
        ),
        (
            "generator fn once() -> Iterator[Int] { match Some(issue()) { Some(t) => { yield 1\n yield spend(t) }, None => () } }",
            "'t' cannot live across yield",
        ),
        // Only the methods that copy a value refuse an affine argument.
        (
            "impl[T] Box[T] { fn dup(self: Box[T]) -> (T, T) { let x = self.item\n (x, x) } }\nfn f() { let b = Box { item: issue() }.dup() }",
            "Box.dup requires a copyable T: Ticket is affine",
        ),
        (
            "impl[T] Box[T] { fn dup(self: Box[T]) -> (T, T) { let x = self.item\n (x, x) }\n fn both(self: Box[T]) -> (T, T) { self.dup() } }\nfn f() { let b = Box { item: issue() }.both() }",
            "Box.dup requires a copyable T: Ticket is affine",
        ),
        (
            "impl[T] Box[T] { fn list(self: Box[T]) -> Int { let xs = [self.item]\n xs.len() } }\nfn f() { let b = Box { item: issue() }.list() }",
            "Box.list requires a copyable T: Ticket is affine",
        ),
        (
            "impl[T] Box[T] { fn twin(self: Box[T]) -> (T, T) { copy(self.item) } }\nfn f() { let b = Box { item: issue() }.twin() }",
            "Box.twin requires a copyable T: Ticket is affine",
        ),
        (
            "impl[T] Box[T] { fn with[U](self: Box[T], x: U) -> (T, U) { (self.item, x) } }\nfn f() { let b = Box { item: 1 }.with(issue()) }",
            "generic function arguments must be copyable",
        ),
    ] {
        let out = check(dir, &format!("{LIB}{item}\nfn main() {{}}"));
        if !(out.contains("error[SHK-T013]: ") && out.contains(reason)) {
            wrong.push(format!("{item}: {out}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    // The defining module owns construction.
    fs::write(
        dir.join("vault.shiki"),
        "module vault\npub affine enum S[T] { Wrap(T), Closed }\npub fn open() -> S[Int] { Wrap(42) }\n",
    )
    .unwrap();
    for (value, ok) in [
        ("vault.open()", true),
        ("vault.Wrap(1)", false),
        ("vault.Closed", false),
    ] {
        let out = check(
            dir,
            &format!(
                "import vault\nfn main() effects {{ Console }} {{\n  let s: vault.S[Int] = {value}\n  match s {{ vault.Wrap(n) => println(n), vault.Closed => () }}\n}}\n"
            ),
        );
        assert_eq!(out.contains("error[SHK-N004]: "), !ok, "{value}: {out}");
    }
}

/// A message sent on a channel is no longer the sender's.
#[test]
fn a_native_build_rejects_a_message_used_after_its_send() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    for (body, moved) in [
        (
            "  let j = Job { id: 7 }\n  (await Channel.send(c, j))?\n  println(j.id)",
            "j.id",
        ),
        (
            "  let j = Job { id: 7 }\n  println(await Channel.try_send(c, j))\n  println(j.id)",
            "j.id",
        ),
        (
            "  let j = Job { id: 7 }\n  println(await Task.timeout(5, Channel.send(c, j)))\n  println(j.id)",
            "j.id",
        ),
        (
            "  let j = Job { id: 7 }\n  for _ in 0..<2 {\n    (await Channel.send(c, j))?\n  }",
            "j))?",
        ),
    ] {
        let source = format!(
            "affine struct Job {{ id: Int }}\nasync fn main() -> Result[Unit, String] effects {{ Async, Clock, Console }} {{\n  let c = await Channel.new[Job](1)?\n{body}\n  Ok(())\n}}\n"
        );
        fs::write(dir.join("main.shiki"), &source).unwrap();
        let at = source.rfind(moved).unwrap();
        let (line, column) = (
            source[..at].matches('\n').count() + 1,
            at - source[..at].rfind('\n').unwrap(),
        );
        let expected = format!("main.shiki:{line}:{column}: error[SHK-T013]: ");
        for pipeline in ["core", "auto"] {
            let o = finish(stage(
                dir,
                &[
                    "build",
                    "main.shiki",
                    "--target",
                    "native",
                    "--pipeline",
                    pipeline,
                    "-o",
                    "main.exe",
                ],
            ));
            let stderr = text(&o.stderr);
            assert!(!o.status.success(), "{body}");
            assert!(stderr.contains(&expected), "{body}: {stderr}");
            assert!(!dir.join("main.exe").exists());
        }
    }
}

/// What Native Core still lacks stops with a reason instead of the bundled
/// runner.
#[test]
fn unsupported_forms_are_named() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    for (source, expected) in [
        (
            "fn main() effects { Console } {\n  println(Simd[F32, 4].splat(1.0))\n}\n",
            "Simd",
        ),
        (
            "generator fn bad() -> Iterator[Int] {\n  defer { assert false }\n  yield 1\n}\nfn main() effects { Console } { let it = bad(); println(it.first()) }\n",
            "defer across yield in a Native generator",
        ),
        (
            "async fn main() -> Result[Unit, String] effects { Async, Console, Clock } {\n  defer { let _ = await Task.sleep(1) }\n  Ok(())\n}\n",
            "await in a cleanup",
        ),
    ] {
        fs::write(dir.join("main.shiki"), source).unwrap();
        let o = finish(stage(
            dir,
            &[
                "build",
                "main.shiki",
                "--target",
                "native",
                "--pipeline",
                "core",
                "-o",
                "main.exe",
            ],
        ));
        let stderr = text(&o.stderr);
        assert!(!o.status.success(), "{source}");
        assert!(
            stderr.contains("SHK-B001") && stderr.contains(expected),
            "{expected}: {stderr}"
        );
    }
}

/// The compiler, the object emitter and the C adapter number the operations
/// by position.
#[test]
fn operation_tables_agree() {
    let names = shiki_interpreter::native_codegen::TASK_HOST;
    let lowering = include_str!("../../../compiler/shapes.shiki");
    let (_, table) = lowering
        .split_once("pub const TASK_OPERATIONS: Array[String] = [")
        .unwrap();
    let table: Vec<_> = table
        .split_once("\n]")
        .unwrap()
        .0
        .split('"')
        .skip(1)
        .step_by(2)
        .collect();
    assert_eq!(table, names);
    let adapter = include_str!("../../shiki-rt/c/tasks.c");
    let (_, table) = adapter.split_once("enum TaskOp {").unwrap();
    let table: Vec<_> = table
        .split_once('}')
        .unwrap()
        .0
        .split(',')
        .map(str::trim)
        .collect();
    // The C names abbreviate three members.
    let constants: Vec<_> = names
        .iter()
        .map(|name| match *name {
            "Channel.select_from" => "CHANNEL_SELECT".into(),
            "Atomic.fetch_add" => "ATOMIC_ADD".into(),
            "Atomic.compare_exchange" => "ATOMIC_EXCHANGE".into(),
            name => name.replace('.', "_").to_uppercase(),
        })
        .chain(["TASK_OPS".to_owned()])
        .collect();
    assert_eq!(table, constants);
}

/// Waits always end: a group in which nothing can run reports a deadlock,
/// a deadline cancels the rest, and a lost sibling releases its waiter.
#[test]
fn waits_are_bounded() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let source = "
async fn wait(c: Channel[Int]) -> Result[Option[Int], String] effects { Async } { await Channel.recv(c) }
async fn hold(m: Mutex, c: Channel[Int]) -> Result[Result[Option[Int], String], String] effects { Async } { await Mutex.with(m, wait(c)) }
async fn spin() -> Int effects { Async } {
  while true {}
  0
}
async fn give(ms: Int) -> Result[Option[Int], String] effects { Async, Clock } {
  await Task.sleep(ms)?
  Ok(Some(ms))
}
async fn main() -> Result[Unit, String] effects { Async, Clock, Console } {
  let c = await Channel.new[Int](1)?
  let m = await Mutex.new()?
  println(await wait(c))
  println(await Task.join(wait(c), wait(c)))
  // Which holder gets the lock first, and so how each one fails, may vary.
  println((await Task.join(hold(m, c), hold(m, c))).len())
  println(await Task.timeout(30, hold(m, c)))
  println(await Task.timeout(30, spin()))
  println(await Task.select(wait(c), give(5)))
  println(await Task.timeout(5000, hold(m, c)))
  Ok(())
}
";
    fs::write(dir.join("bounded.shiki"), source).unwrap();
    build(dir, "bounded", "bounded.exe", None);
    let expected = interpreter(dir, "bounded");
    for workers in [1, 2, 8] {
        let start = Instant::now();
        let o = native(dir, "bounded.exe", Some(workers), &[]);
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "{:?}",
            start.elapsed()
        );
        assert_eq!(text(&o.stdout), text(&expected.stdout), "{workers}: {o:?}");
        assert_eq!(o.status.code(), expected.status.code(), "{workers}");
        balanced("bounded", &text(&o.stderr));
    }
}

/// Issue #614. Data-parallel sections inside tasks: siblings share one budget,
/// a time limit stops every thread of a section, and the next section on the
/// same worker starts clean.
#[test]
fn sections_in_tasks_share_the_cpus_and_stop_on_request() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let source = "
fn spin(x: Int) -> Int {
  while x >= 0 {}
  x
}
fn work(x: Int) -> Int {
  let mut v = x
  for i in 0..<300 { v = (v * 1103515 + i) % 2147483647 }
  v
}
async fn stuck() -> Int effects { Async } { (0..<4096).collect().par_map(spin).len() }
async fn sum(n: Int) -> Int effects { Async } {
  (0..<20000).collect().par_map(fn(x: Int) { work(x + n) }).par_reduce(n, fn(a: Int, b: Int) { (a * 31 + b) % 1000003 })
}
async fn nap(ms: Int) -> Int effects { Async, Clock } {
  let _ = await Task.sleep(ms)
  ms
}
async fn main() effects { Async, Clock, Console } {
  for i in 0..<5 {
    println(await Task.timeout(20, stuck()))
    println(await Task.timeout(20, Task.join(stuck(), stuck(), nap(1))))
    println(await sum(i))
  }
  println(await Task.join(sum(1), sum(2), sum(3), nap(2)))
}
";
    fs::write(dir.join("sections.shiki"), source).unwrap();
    build(dir, "sections", "sections.exe", None);
    let checked = sanitizer(dir).map(|cc| {
        build(dir, "sections", "sections-san.exe", Some(&cc));
        "sections-san.exe"
    });
    let mut expected = None;
    for exe in [Some("sections.exe"), checked].into_iter().flatten() {
        for (workers, threads) in [(1, "1"), (1, "4"), (4, "2"), (4, "4")] {
            let mut cmd = Command::new(dir.join(exe));
            cmd.current_dir(dir)
                .env("SHIKI_NATIVE_COUNTS", "1")
                .env("SHIKI_ASYNC_WORKERS", workers.to_string())
                .env("SHIKI_DATA_THREADS", threads);
            let start = Instant::now();
            let o = finish(cmd);
            let label = format!("{exe}: {workers} workers, {threads} threads");
            assert!(o.status.success(), "{label}: {o:?}");
            assert!(start.elapsed() < Duration::from_secs(20), "{label}");
            let out = text(&o.stdout);
            assert_eq!(
                out.matches("Err(\"timeout\")").count(),
                10,
                "{label}: {out}"
            );
            assert_eq!(expected.get_or_insert(out.clone()), &out, "{label}");
            let stderr = text(&o.stderr);
            balanced(&label, &stderr);
            for line in stderr.lines() {
                let Some(line) = line.strip_prefix("parallel_workers=") else {
                    continue;
                };
                let used: u32 = line.split(' ').next().unwrap().parse().unwrap();
                assert!(used <= threads.parse().unwrap(), "{label}: {stderr}");
            }
        }
    }
}

fn symbols(exe: &Path) -> Option<String> {
    let o = Command::new("nm").arg(exe).output().ok()?;
    o.status.success().then(|| text(&o.stdout))
}

/// ADR 0352: only a program with tasks links the host archive.
#[test]
fn pure_programs_link_no_task_host() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    for (name, source, hosted) in [
        (
            "pure",
            "fn main() effects { Console } {\n  println((0..<100).collect().par_map(fn(i: Int) { i * i }).len())\n}\n",
            false,
        ),
        (
            "tasks",
            "async fn one() -> Int effects { Async } { 1 }\nasync fn main() effects { Async, Console } {\n  println(await Task.join(one(), one()))\n}\n",
            true,
        ),
    ] {
        fs::write(dir.join(format!("{name}.shiki")), source).unwrap();
        build(dir, name, name, None);
        let o = native(dir, name, None, &[]);
        assert!(o.status.success(), "{o:?}");
        assert_eq!(text(&o.stderr).contains("async_workers="), hosted, "{o:?}");
        let Some(table) = symbols(&dir.join(name)) else {
            continue;
        };
        assert_eq!(table.contains("shiki_host_"), hosted, "{name}");
        assert_eq!(table.contains("shiki_rt_task"), hosted, "{name}");
        // The archive is Rust code, the compute runtime is C.
        assert_eq!(table.contains("rust_"), hosted, "{name}");
    }
}

/// LangArena's Matmul::T4, T8 and T16 differ only in their task limit.
#[test]
fn langarena_matmul_uses_its_workers() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../benchmarks/langarena");
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::create_dir(dir.join("bench")).unwrap();
    for file in ["main.shiki", "policy.json"] {
        fs::copy(root.join(file), dir.join(file)).unwrap();
    }
    for entry in fs::read_dir(root.join("bench")).unwrap() {
        let path = entry.unwrap().path();
        fs::copy(&path, dir.join("bench").join(path.file_name().unwrap())).unwrap();
    }
    // The rows of upstream's test.js finish before the last task starts.
    let config: Vec<_> = ["T4", "T8", "T16"]
        .map(|name| {
            format!(
                r#"{{"name": "Matmul::{name}", "checksum": 508146750, "n": 400, "iterations": 1}}"#
            )
        })
        .into();
    fs::write(dir.join("rows.js"), format!("[{}]", config.join(", "))).unwrap();
    build(dir, "main", "arena.exe", None);
    for (name, workers) in [("T4", 4), ("T8", 8), ("T16", 16)] {
        let filter = format!("Matmul::{name}");
        let args = ["--policy", "policy.json", "--", "rows.js", &filter];
        let o = native(dir, "arena.exe", Some(workers), &args);
        let stdout = text(&o.stdout);
        assert!(o.status.success(), "{o:?}");
        assert!(stdout.contains(&format!("{filter}: OK ")), "{stdout}");
        let stderr = text(&o.stderr);
        // How many run at once depends on the machine, never more than asked.
        let peak = count(&stderr, "async_workers");
        assert!((2..=workers as u64).contains(&peak), "{stderr}");
        assert!(count(&stderr, "async_threads") > 1, "{stderr}");
        balanced(&filter, &stderr);
    }
}
