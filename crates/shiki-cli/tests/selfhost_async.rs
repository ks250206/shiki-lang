//! ADR 0351. Stage 1 lowers suspending `async fn`, async trait methods and
//! `generator fn` to Core state machines for `--target native --pipeline
//! core`. Each executable must match the reference interpreter byte for
//! byte, balance its allocations, and stay clean under ASan and UBSan. A
//! build succeeds only after `compiler/verify.shiki` and the Rust
//! `ir::verify` (run by `verify_native_counted` before and after every pass)
//! accept the state machine.
#![cfg(not(target_family = "wasm"))]
#[path = "selfhost/stage1.rs"]
mod stage1;
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

macro_rules! fixtures {
    ($($name:literal),* $(,)?) => {
        &[$(($name, include_str!(concat!("fixtures/native_async/", $name, ".shiki")))),*]
    };
}

const FIXTURES: &[(&str, &str)] = fixtures![
    "values",
    "temps",
    "traits",
    "recursive",
    "errors",
    "cancel",
    "failure",
    "combinators",
    "generators",
    "liveness",
    "nested",
    "guards",
    "relay",
    "host",
];

// Fixtures that read files run under this policy, in both runs.
const POLICY: &[&str] = &["--policy", "reader.json"];

fn build(stage: &Path, dir: &Path, name: &str, exe: &str, cc: Option<&Path>) {
    let mut cmd = Command::new(stage);
    cmd.current_dir(dir).args([
        "build",
        &format!("{name}.shiki"),
        "--target",
        "native",
        "--pipeline",
        "core",
        "-o",
        exe,
    ]);
    if let Some(cc) = cc {
        cmd.arg("--cc").arg(cc);
    }
    let o = cmd.output().unwrap();
    assert!(o.status.success(), "{name}: {o:?}");
}

fn reference(dir: &Path, name: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_shiki"))
        .current_dir(dir)
        .args(["run", &format!("{name}.shiki")])
        .args(POLICY)
        .output()
        .unwrap()
}

fn native(dir: &Path, exe: &str, counts: bool) -> Output {
    let mut cmd = Command::new(dir.join(exe));
    cmd.current_dir(dir)
        .args(POLICY)
        .env_remove("SHIKI_NATIVE_COUNTS")
        .env("ASAN_OPTIONS", "detect_leaks=1:abort_on_error=0")
        .env("UBSAN_OPTIONS", "halt_on_error=1:print_stacktrace=1");
    if counts {
        cmd.env("SHIKI_NATIVE_COUNTS", "1");
    }
    cmd.output().unwrap()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

// `alloc_count=A free_count=F` and `retain_count=R release_count=L`.
fn counts(stderr: &str) -> [u64; 4] {
    let mut out = [u64::MAX; 4];
    for (i, key) in [
        "alloc_count=",
        "free_count=",
        "retain_count=",
        "release_count=",
    ]
    .iter()
    .enumerate()
    {
        let at = stderr
            .find(key)
            .unwrap_or_else(|| panic!("{key} in {stderr}"));
        let rest = &stderr[at + key.len()..];
        let end = rest
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(rest.len());
        out[i] = rest[..end].parse().unwrap();
    }
    out
}

fn same(name: &str, actual: &Output, expected: &Output) {
    assert_eq!(
        text(&actual.stdout),
        text(&expected.stdout),
        "{name} stdout"
    );
    assert_eq!(
        text(&actual.stderr),
        text(&expected.stderr),
        "{name} stderr"
    );
    assert_eq!(
        actual.status.code(),
        expected.status.code(),
        "{name} status"
    );
}

// Use ASan and UBSan when the host C compiler can link them.
fn sanitizer(dir: &Path) -> Option<std::path::PathBuf> {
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
        use std::os::unix::fs::PermissionsExt;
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

#[test]
fn coroutines_match_the_interpreter() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let stage = dir.join("stage1.exe");
    stage1::build(&stage);
    let san = sanitizer(dir);
    fs::write(dir.join("reader.json"), r#"{"read_root":"."}"#).unwrap();
    for (name, source) in FIXTURES.iter().copied().chain([
        (
            "buffered_failure",
            include_str!("fixtures/native_async/buffered_failure.shiki"),
        ),
        (
            "select_cleanup",
            include_str!("fixtures/native_async/select_cleanup.shiki"),
        ),
    ]) {
        fs::write(dir.join(format!("{name}.shiki")), source).unwrap();
        let exe = format!("{name}.exe");
        build(&stage, dir, name, &exe, None);
        let expected = reference(dir, name);
        let actual = native(dir, &exe, false);
        if name == "buffered_failure" {
            // The documented difference: the same lines, the trapping
            // child's cleanup first.
            let mut a: Vec<_> = text(&actual.stdout).lines().map(str::to_owned).collect();
            assert_eq!(
                a,
                ["start 9", "cleanup boom", "cleanup 9", "main done"],
                "{name}"
            );
            let mut e: Vec<_> = text(&expected.stdout).lines().map(str::to_owned).collect();
            a.sort();
            e.sort();
            assert_eq!(a, e, "{name}");
            assert_eq!(text(&actual.stderr), text(&expected.stderr), "{name}");
            assert_eq!(actual.status.code(), expected.status.code(), "{name}");
        } else if name == "select_cleanup" {
            // The losing child's cleanup runs once in both. Its trap stops
            // the native program; the interpreter keeps the cancellation.
            assert_eq!(text(&actual.stdout), "loser defer\nmain done\n", "{name}");
            assert!(
                text(&actual.stderr).contains("error[SHK-R003]: assertion failed"),
                "{name}: {}",
                text(&actual.stderr)
            );
            assert_eq!(actual.status.code(), Some(1), "{name}");
            assert_eq!(
                text(&expected.stdout),
                "loser defer\n(0, 1)\nmain done\n",
                "{name}"
            );
        } else {
            same(name, &actual, &expected);
        }
        let counted = native(dir, &exe, true);
        let [alloc, free, retain, release] = counts(&text(&counted.stderr));
        assert_eq!(alloc, free, "{name}: {}", text(&counted.stderr));
        assert_eq!(release, retain + alloc, "{name}: {}", text(&counted.stderr));
        if let Some(cc) = &san {
            let checked = format!("{name}-san.exe");
            build(&stage, dir, name, &checked, Some(cc));
            let run = native(dir, &checked, false);
            assert_eq!(text(&run.stdout), text(&actual.stdout), "{name} sanitized");
            assert_eq!(text(&run.stderr), text(&actual.stderr), "{name} sanitized");
            assert_eq!(run.status.code(), actual.status.code(), "{name} sanitized");
        }
    }
}

/// Unsupported coroutine forms stop before code generation with SHK-B001
/// and the reason (ADR 0351). A `Stream` generator stops in the checker.
#[test]
fn rejected_coroutines_report_their_site() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let stage = dir.join("stage1.exe");
    stage1::build(&stage);
    const CHILD: &str = "async fn work(n: Int) -> Int effects { Async, Clock, Console } {\n  await Task.sleep(5)\n  n\n}\n\n";
    let closure = format!(
        "{CHILD}async fn via_closure(n: Int) -> Int effects {{ Async, Clock, Console }} {{\n  let say = fn(t: String) effects {{ Console }} {{ println(t) }}\n  await Task.sleep(1)\n  say(\"closure\")\n  n\n}}\n\nasync fn main() effects {{ Async, Clock, Console }} {{\n  println(await Task.join([work(1), via_closure(2)]))\n}}\n"
    );
    let call = format!(
        "fn shout(t: String) effects {{ Console }} {{ println(t) }}\n\n{CHILD}async fn via_call(n: Int) -> Int effects {{ Async, Clock, Console }} {{\n  await Task.sleep(1)\n  shout(\"direct\")\n  n\n}}\n\nasync fn main() effects {{ Async, Clock, Console }} {{\n  println(await Task.join([work(1), via_call(2)]))\n}}\n"
    );
    let quiet_child = |decl: &str, call: &str| {
        format!(
            r#"{decl}
{CHILD}async fn child() -> Int effects {{ Async, Clock, Console }} {{
  await Task.sleep(1)
  {call}
}}

async fn main() effects {{ Async, Clock, Console }} {{
  println(await Task.join([work(1), child()]))
}}
"#
        )
    };
    let handler = quiet_child(
        "effect Ask() -> Int",
        r#"Ask.handle(fn() effects { Ask } { Ask() }, fn() effects { Console } { println("handler"); 2 })"#,
    );
    let body = quiet_child(
        "effect Ask() -> Int",
        r#"Ask.handle(fn() effects { Ask, Console } { println("body"); Ask() }, fn() { 2 })"#,
    );
    let open_row = quiet_child(
        "fn apply[E](f: fn() -> Int effects { | E }) -> Int effects { | E } { f() }",
        r#"apply(fn() effects { Console } { println("callback"); 2 })"#,
    );
    let stdout = quiet_child(
        "",
        r#"let out = (await Io.stdout()).unwrap()
  let _ = await Io.write(out, "direct")
  2"#,
    );
    let writer = quiet_child(
        r#"async fn send[W: Writer](out: W) -> Int effects { Async } {
  let _ = await Io.write(out, "generic")
  2
}"#,
        "let out = (await Io.stdout()).unwrap()\n  await send(out)",
    );
    for (source, code, expected) in [
        (
            "async fn work(n: Int) -> Int effects { Async, Clock } {\n  await Task.sleep(n)\n  n\n}\n\nasync fn main() effects { Async, Clock, Console } {\n  println(await Task.timeout(5, Task.join([work(1), work(2)])))\n}\n",
            "SHK-B001",
            "nested task combinator in a Native coroutine",
        ),
        (
            "async fn work(n: Int) -> Int effects { Async, Clock } ensures result > 0 {\n  await Task.sleep(1)\n  n\n}\n\nasync fn main() effects { Async, Clock, Console } {\n  println(await work(1))\n}\n",
            "SHK-B001",
            "ensures in a Native coroutine",
        ),
        // The interpreter runs this cleanup when an unfinished iterator is
        // dropped; a native frame cannot.
        (
            "generator fn bad() -> Iterator[Int] {\n  defer { assert false }\n  yield 1\n}\n\nfn main() effects { Console } {\n  println(bad().first())\n}\n",
            "SHK-B001",
            "defer across yield in a Native generator",
        ),
        // Console output that would bypass a buffered child's relay.
        (
            closure.as_str(),
            "SHK-B001",
            "Console output of a closure in a task-group child",
        ),
        (
            call.as_str(),
            "SHK-B001",
            "Console output of a synchronous call in a task-group child",
        ),
        (
            handler.as_str(),
            "SHK-B001",
            "Console output of a closure in a task-group child",
        ),
        (
            body.as_str(),
            "SHK-B001",
            "Console output of a closure in a task-group child",
        ),
        (
            open_row.as_str(),
            "SHK-B001",
            "Console output of a synchronous call in a task-group child",
        ),
        (
            stdout.as_str(),
            "SHK-B001",
            "Io.write to stdout in a task-group child",
        ),
        (
            writer.as_str(),
            "SHK-B001",
            "Io.write to stdout in a task-group child",
        ),
        (
            "generator fn g() -> Stream[Int] {\n  yield 1\n}\n\nfn main() effects { Console } {\n  let s = g()\n  println(s.next())\n}\n",
            "SHK-T001",
            "generator fn must declare an Iterator[T] result",
        ),
    ] {
        fs::write(dir.join("main.shiki"), source).unwrap();
        let o = Command::new(&stage)
            .current_dir(dir)
            .args([
                "build",
                "main.shiki",
                "--target",
                "native",
                "--pipeline",
                "core",
                "-o",
                "main.exe",
            ])
            .output()
            .unwrap();
        assert!(!o.status.success(), "{source}");
        let stderr = text(&o.stderr);
        assert!(
            stderr.contains(code) && stderr.contains(expected),
            "{stderr}"
        );
        if let Some((before, _)) = source.split_once("Io.write(") {
            let line = before.lines().count();
            let column = before.lines().last().unwrap().len() + 1;
            assert!(
                stderr.contains(&format!("main.shiki:{line}:{column}:")),
                "{stderr}"
            );
        }
    }
}
