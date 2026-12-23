//! #685, ADR 0376. The programs and policies that `process_start.rs` runs on
//! the interpreter and `selfhost_process.rs` on both the interpreter and
//! Native Core. Each program ends by itself or is ended here, and none may
//! leave a process behind.
use std::{
    fs,
    io::{BufRead, BufReader},
    os::unix::fs::symlink,
    path::Path,
    process::{Child, Command, Output, Stdio},
    thread,
    time::{Duration, Instant},
};

pub const START: (&str, &str) = ("start", include_str!("../fixtures/process/start.shiki"));
pub const LIFETIME: (&str, &str) = (
    "lifetime",
    include_str!("../fixtures/process/lifetime.shiki"),
);
pub const ENDS: (&str, &str) = ("ends", include_str!("../fixtures/process/ends.shiki"));
const LIMIT: Duration = Duration::from_secs(90);
const FILES: &str = r#""files": {"root": ".", "allow": ["read", "create", "modify"]}"#;

/// One way to run a program that lies in the directory.
pub type Runner<'a> = &'a dyn Fn(&Path, &str) -> Command;

/// The same tree for every run: `runs` is the permitted directory.
pub fn tree(dir: &Path) {
    for old in ["runs", "outside"] {
        let _ = fs::remove_dir_all(dir.join(old));
    }
    fs::create_dir_all(dir.join("runs/real")).unwrap();
    fs::create_dir_all(dir.join("outside/deep")).unwrap();
    fs::write(dir.join("runs/plain.txt"), "plain\n").unwrap();
    fs::write(dir.join("runs/real/plain.txt"), "inner\n").unwrap();
    fs::write(dir.join("outside/secret.txt"), "secret\n").unwrap();
    symlink("../outside", dir.join("runs/escape")).unwrap();
    symlink("../outside/secret.txt", dir.join("runs/secret-link")).unwrap();
    symlink("real", dir.join("runs/inner")).unwrap();
}

pub fn command(run: Runner, dir: &Path, name: &str, policy: &str) -> Command {
    fs::write(dir.join("policy.json"), policy).unwrap();
    let mut cmd = run(dir, name);
    cmd.current_dir(dir)
        .args(["--policy", "policy.json"])
        .env("SHIKI_PARENT", "secret")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    cmd
}

/// A hang is a failure, not a stuck test run.
pub fn finish(mut child: Child) -> Output {
    let start = Instant::now();
    let out = child.stdout.take().unwrap();
    let err = child.stderr.take().unwrap();
    let read = |mut from: Box<dyn std::io::Read + Send>| {
        thread::spawn(move || {
            let mut bytes = vec![];
            from.read_to_end(&mut bytes).unwrap();
            bytes
        })
    };
    let (out, err) = (read(Box::new(out)), read(Box::new(err)));
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if start.elapsed() > LIMIT {
            child.kill().unwrap();
            panic!("no end after {LIMIT:?}");
        }
        thread::sleep(Duration::from_millis(5));
    };
    Output {
        status,
        stdout: out.join().unwrap(),
        stderr: err.join().unwrap(),
    }
}

pub fn start_policy() -> String {
    format!(
        r#"{{{FILES}, "timeout_ms": 20000,
"spawns": [{{"argv": ["/bin/echo", "spawned"]}}],
"starts": [
  {{"argv": ["/bin/sh", "-c", "yes 0123456789abcde | head -c 1048576; echo done >&2"], "output": {{"within": "runs"}}}},
  {{"argv": ["/bin/sh", "-c", "pwd; ls; echo ${{NAME-none}} ${{SHIKI_PARENT-none}}; exit 7"],
    "env": {{"NAME": "試料"}}, "cwd": {{"within": "runs"}}, "output": {{"within": "runs"}}}},
  {{"argv": ["/bin/cat", {{"within": "runs"}}], "output": {{"within": "runs"}}}},
  {{"argv": ["/bin/sh", "-c", "echo one; echo two >&2; echo three"], "output": {{"within": "runs"}}}},
  {{"argv": ["/bin/sh", "-c", "until [ -e go ]; do sleep 0.02; done; exit 5"], "cwd": {{"within": "runs"}}}},
  {{"argv": ["/bin/sh", "-c", "kill -9 $$"], "timeout_ms": 1000}},
  {{"argv": ["/bin/sleep", "0"]}},
  {{"argv": ["/bin/sleep", "0.01"], "timeout_ms": 86400000}},
  {{"argv": ["/bin/sleep", "31"], "timeout_ms": 300}},
  {{"argv": ["/bin/missing"]}}
]}}"#
    )
}

pub fn lifetime_policy() -> String {
    format!(
        r#"{{{FILES}, "timeout_ms": 20000, "spawns": [{{"argv": ["/bin/sleep", "60"]}}], "starts": [
  {{"argv": ["/bin/sh", "-c", "sleep 60 & echo $$ $! ready; wait"], "output": {{"within": "runs"}}, "timeout_ms": 3600000}},
  {{"argv": ["/bin/sh", "-c", "read a b c < \"$0\"; kill -0 $a || kill -0 $b", {{"within": "runs"}}]}}
]}}"#
    )
}

pub fn ends_policy(timeout: &str) -> String {
    format!(
        r#"{{{FILES}, "timeout_ms": 20000, "starts": [
  {{"argv": ["/bin/sh", "-c", "trap '' HUP INT TERM; sleep 60 & echo $$ $! ready; wait; sleep 60"],
    "output": {{"within": "runs"}}{timeout}}}]}}"#
    )
}

fn exists(pid: &str) -> bool {
    Command::new("/bin/kill")
        .args(["-0", pid])
        .stderr(Stdio::null())
        .status()
        .unwrap()
        .success()
}

/// Neither the child nor the process that it started is left.
pub fn no_process_left(file: &Path) {
    let text = fs::read_to_string(file).unwrap();
    let ids: Vec<_> = text.split_whitespace().take(2).collect();
    assert_eq!(ids.len(), 2, "{text}");
    let start = Instant::now();
    while ids.iter().any(|id| exists(id)) {
        assert!(start.elapsed() < Duration::from_secs(10), "{ids:?} is left");
        thread::sleep(Duration::from_millis(10));
    }
}

pub fn run(dir: &Path, runner: Runner, program: &str, policy: &str) -> Output {
    tree(dir);
    finish(command(runner, dir, program, policy).spawn().unwrap())
}

pub fn starts(dir: &Path, runner: Runner) -> String {
    let output = run(dir, runner, "start", &start_policy());
    assert!(output.status.success(), "{output:?}");
    let runs = dir.join("runs/new");
    assert_eq!(
        fs::read(runs.join("large.txt")).unwrap(),
        b"0123456789abcde\n".repeat(65536)
    );
    // Nothing outside the permitted directory was made or changed.
    let mut outside: Vec<_> = fs::read_dir(dir.join("outside"))
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    outside.sort();
    assert_eq!(outside, ["deep", "secret.txt"]);
    assert_eq!(
        fs::read_to_string(dir.join("outside/secret.txt")).unwrap(),
        "secret\n"
    );
    String::from_utf8(output.stdout).unwrap()
}

pub fn lifetimes(dir: &Path, runner: Runner) -> String {
    let output = run(dir, runner, "lifetime", &lifetime_policy());
    assert!(output.status.success(), "{output:?}");
    for file in fs::read_dir(dir.join("runs")).unwrap() {
        let file = file.unwrap();
        if file.file_type().unwrap().is_file() && file.file_name() != "plain.txt" {
            no_process_left(&file.path());
        }
    }
    String::from_utf8(output.stdout).unwrap()
}

/// The program ends in its own way, or a signal that it cannot handle ends it.
pub fn ends(dir: &Path, runner: Runner) {
    for (how, code) in [
        ("return", Some(0)),
        ("error", Some(1)),
        ("exit", Some(9)),
        ("trap", None),
        ("signal", None),
        ("group", None),
    ] {
        tree(dir);
        let mut cmd = command(runner, dir, "ends", &ends_policy(""));
        fs::write(dir.join("how"), how).unwrap();
        if how == "group" {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
        }
        let mut child = cmd.spawn().unwrap();
        let mut line = String::new();
        let mut out = BufReader::new(child.stdout.take().unwrap());
        out.read_line(&mut line).unwrap();
        assert_eq!(line, "ready\n", "{how}: {:?}", child.wait_with_output());
        let target = match how {
            "signal" => Some(child.id().to_string()),
            "group" => Some(format!("-{}", child.id())),
            _ => None,
        };
        if let Some(target) = target {
            // The child has its own group, so the terminal's or a job
            // control signal does not reach it either.
            let kill = Command::new("/bin/kill")
                .args(["-9", "--", &target])
                .status()
                .unwrap();
            assert!(kill.success());
        }
        child.stdout = Some(out.into_inner());
        let output = finish(child);
        match code {
            Some(code) => assert_eq!(output.status.code(), Some(code), "{how}: {output:?}"),
            None => assert!(!output.status.success(), "{how}: {output:?}"),
        }
        no_process_left(&dir.join("runs/pids"));
    }
    // Without its own limit an entry has the limit of the policy.
    for (policy, limit) in [
        (ends_policy("").replace("20000", "300"), 300),
        (ends_policy(", \"timeout_ms\": 400"), 400),
    ] {
        fs::write(dir.join("how"), "wait").unwrap();
        let start = Instant::now();
        let output = run(dir, runner, "ends", &policy);
        assert!(start.elapsed() >= Duration::from_millis(limit));
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(text.contains("process deadline exceeded"), "{text}");
        no_process_left(&dir.join("runs/pids"));
    }
}

/// The program does not start with a policy that says something else than its
/// author meant. The limit of 10 minutes holds wherever it held before.
pub fn invalid_policies(dir: &Path, runner: Runner) {
    let sleep = r#""argv": ["/bin/sleep", "0"]"#;
    for (valid, policy) in [
        (true, format!(r#"{{"starts": [{{{sleep}}}]}}"#)),
        (
            true,
            format!(r#"{{"starts": [{{{sleep}, "timeout_ms": 600001}}]}}"#),
        ),
        (
            true,
            format!(r#"{{"starts": [{{{sleep}, "timeout_ms": 604800000}}]}}"#),
        ),
        (
            false,
            format!(r#"{{"starts": [{{{sleep}, "timeout_ms": 604800001}}]}}"#),
        ),
        (
            false,
            format!(r#"{{"starts": [{{{sleep}, "timeout_ms": 0}}]}}"#),
        ),
        (
            false,
            format!(r#"{{"starts": [{{{sleep}, "timeout_ms": 1.5}}]}}"#),
        ),
        (
            false,
            format!(r#"{{"starts": [{{{sleep}, "stdin": true}}]}}"#),
        ),
        (
            false,
            format!(r#"{{"starts": [{{{sleep}, "cwd": {{"within": "missing"}}}}]}}"#),
        ),
        (
            false,
            format!(r#"{{"starts": [{{{sleep}, "cwd": {{"within": "runs/plain.txt"}}}}]}}"#),
        ),
        (
            false,
            format!(r#"{{"starts": [{{{sleep}, "cwd": {{"below": "runs"}}}}]}}"#),
        ),
        (
            false,
            format!(r#"{{"starts": [{{{sleep}, "output": "runs"}}]}}"#),
        ),
        (
            false,
            format!(r#"{{"starts": [{{{sleep}, "output": ["runs"]}}]}}"#),
        ),
        (
            false,
            format!(r#"{{"starts": [{{{sleep}, "output": null}}]}}"#),
        ),
        (
            false,
            format!(r#"{{"starts": [{{{sleep}, "timeout_ms": null}}]}}"#),
        ),
        (
            false,
            format!(r#"{{"starts": [{{{sleep}, "cwd": ["runs"]}}]}}"#),
        ),
        (
            false,
            format!(r#"{{"starts": [{{{sleep}, "cwd": "runs"}}]}}"#),
        ),
        (
            false,
            format!(r#"{{"starts": [{{{sleep}, "env": {{"A": "a\u0000b"}}}}]}}"#),
        ),
        (
            false,
            r#"{"starts": [{"argv": ["bin/sleep", "0"]}]}"#.into(),
        ),
        (false, r#"{"starts": [{"argv": ["sleep", "0"]}]}"#.into()),
        (
            false,
            r#"{"starts": [{"argv": ["/bin/cat", ["runs"]]}]}"#.into(),
        ),
        (false, r#"{"starts": [[["/bin/sleep", "0"]]]}"#.into()),
        (false, r#"{"starts": [{"argv": []}]}"#.into()),
        (
            false,
            r#"{"starts": [{"argv": [{"within": "runs"}]}]}"#.into(),
        ),
        (false, r#"{"starts": [["/bin/sleep", "0"]]}"#.into()),
        (false, r#"{"timeout_ms": 600001}"#.into()),
        (
            false,
            format!(r#"{{"timeout_ms": 600001, "starts": [{{{sleep}}}]}}"#),
        ),
        (
            false,
            format!(r#"{{"spawns": [{{{sleep}, "timeout_ms": 600001}}]}}"#),
        ),
        (
            false,
            format!(r#"{{"spawns": [{{{sleep}, "cwd": {{"within": "runs"}}}}]}}"#),
        ),
        (
            false,
            r#"{"spawns": [{"argv": ["/bin/cat", {"within": "runs"}]}]}"#.into(),
        ),
        (
            false,
            r#"{"processes": [["/bin/cat", {"within": "runs"}]]}"#.into(),
        ),
    ] {
        let output = run(dir, runner, "quiet", &policy);
        assert_eq!(output.status.success(), valid, "{policy}: {output:?}");
        assert_eq!(output.stdout.is_empty(), !valid, "{policy}: {output:?}");
        if !valid {
            let text = String::from_utf8_lossy(&output.stderr);
            assert!(text.contains("policy"), "{policy}: {text}");
        }
    }
}
pub const QUIET: (&str, &str) = (
    "quiet",
    "import std.process as process\nasync fn main() effects { Async, FileSystem, Process, Console } {\n  match await process.start(process.command(\"/bin/sleep\").with_arg(\"0\"), process.discard()) {\n    Ok(child) => println(await child.wait()),\n    Err(e) => println(e),\n  }\n}\n",
);

pub fn sources(dir: &Path) {
    for (name, text) in [START, LIFETIME, ENDS, QUIET] {
        fs::write(dir.join(name).with_extension("shiki"), text).unwrap();
    }
}
