use serde_json::Value;
use std::{
    fs,
    path::PathBuf,
    process::{Command, Output},
};

fn shiki(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_shiki"))
        .args(args)
        .current_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
        .output()
        .unwrap()
}

fn fixtures(directory: &str) -> Vec<PathBuf> {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests")
        .join(directory);
    let mut paths: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .map(|p| p.unwrap().path())
        .filter(|p| p.extension().unwrap() == "shiki")
        .collect();
    paths.sort();
    assert!(!paths.is_empty());
    paths
}

#[test]
fn golden_output() {
    for path in fixtures("conformance") {
        let output = shiki(&["run", path.to_str().unwrap()]);
        assert!(
            output.status.success(),
            "{path:?} {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            output.stdout,
            fs::read(path.with_extension("stdout")).unwrap(),
            "{path:?}"
        );
        assert!(output.stderr.is_empty());
    }
}

#[test]
fn compile_fail() {
    for path in fixtures("compile-fail") {
        let output = shiki(&["check", "--format", "json", path.to_str().unwrap()]);
        assert_eq!(output.status.code(), Some(1), "{path:?}");
        assert!(output.stdout.is_empty());
        let json: Value = serde_json::from_slice(&output.stderr).unwrap();
        let source = fs::read_to_string(&path).unwrap();
        assert_eq!(json["schemaVersion"], 1);
        assert_eq!(
            json["code"],
            source.lines().next().unwrap().trim_start_matches("// "),
            "{path:?} {json}"
        );
        let span = &json["span"];
        let start = span["startByte"].as_u64().unwrap() as usize;
        let end = span["endByte"].as_u64().unwrap() as usize;
        assert!(source.get(start..end).is_some_and(|s| !s.is_empty()));
    }
}

#[test]
fn examples() {
    for (name, expected) in [
        ("hello", "Hello, Shiki!\n"),
        ("modules/main", "25\n"),
        (
            "constants/main",
            "3\n[\"empty\", \"batch full\", \"batch full\", \"partial\"]\n",
        ),
        ("traits", "42\n"),
        ("dyn_shapes", "(\"円\", 3)\n(\"長方形\", 6)\n9\n"),
        ("collections", "Some(2)\n2\n15\n"),
        ("map", "[2, 4, 6]\n[false, true, true]\n45\n"),
        ("tree", "8\n"),
        ("factorial", "3628800\n"),
        ("result", "42\n"),
        ("contracts", "42\n"),
        ("verified", "42\n"),
    ] {
        let path = format!("examples/{name}.shiki");
        let check = shiki(&["check", &path]);
        assert!(check.status.success() && check.stdout.is_empty());
        let run = shiki(&["run", &path]);
        assert!(
            run.status.success(),
            "{name} {}",
            String::from_utf8_lossy(&run.stderr)
        );
        assert_eq!(run.stdout, expected.as_bytes());
    }
}

#[test]
fn commands() {
    let test = shiki(&["test", "examples/factorial.shiki", "--format=json"]);
    assert!(test.status.success() && test.stderr.is_empty());
    assert_eq!(
        serde_json::from_slice::<Value>(&test.stdout).unwrap()["passed"],
        1
    );
    let doctor = shiki(&["doctor", "--format", "json"]);
    let manifest: Value = serde_json::from_slice(&doctor.stdout).unwrap();
    assert_eq!(manifest["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(
        shiki(&["prove", "examples/contracts.shiki", "--timeout-ms", "bad"])
            .status
            .code(),
        Some(2)
    );
    assert_eq!(shiki(&["run", "nonexistent.shiki"]).status.code(), Some(1));
}

#[test]
fn synchronous_main_result_sets_the_exit_status() {
    let dir = tempfile::tempdir().unwrap();
    let fail = dir.path().join("fail.shiki");
    let ok = dir.path().join("ok.shiki");
    fs::write(
        &fail,
        "fn main() -> Result[Unit, String] effects { Console } {\n  println(\"before\")\n  Err(\"boom\")\n}\n",
    )
    .unwrap();
    fs::write(
        &ok,
        "fn main() -> Result[Unit, String] effects { Console } { Ok(()) }\n",
    )
    .unwrap();
    let out = shiki(&["run", fail.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert_eq!(out.stdout, b"before\n");
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("error[SHK-R011]: boom"),
        "{out:?}"
    );
    let out = shiki(&["run", ok.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert!(out.stderr.is_empty(), "{out:?}");
}

#[test]
fn every_err_or_none_from_main_fails_the_run() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("main.shiki");
    for (source, code, message) in [
        (
            "fn main() -> Result[Unit, Int] { Err(3) }",
            1,
            "error[SHK-R011]: 3",
        ),
        (
            "fn main() -> Result[Int, String] { Err(\"bad\") }",
            1,
            "error[SHK-R011]: bad",
        ),
        (
            "enum E { Bad(Int), Worse }\nfn main() -> Result[Unit, E] { Err(Bad(4)) }",
            1,
            "error[SHK-R011]: Bad(4)",
        ),
        (
            "fn main() -> Option[Int] { None }",
            1,
            "error[SHK-R011]: main returned None",
        ),
        ("fn main() -> Option[Int] { Some(1) }", 0, ""),
        ("fn main() -> Result[Int, Int] { Ok(1) }", 0, ""),
        (
            "fn main() -> Int { 3 }",
            1,
            "error[SHK-T002]: main must return Unit, Result[T, E] or Option[T], not Int",
        ),
    ] {
        fs::write(&path, source).unwrap();
        let out = shiki(&["run", path.to_str().unwrap()]);
        assert_eq!(out.status.code(), Some(code), "{source}: {out:?}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains(message), "{source}: {stderr}");
        if code == 0 {
            assert!(stderr.is_empty(), "{source}: {stderr}");
        }
    }
    fs::write(&path, "fn main() -> Int { 3 }").unwrap();
    let out = shiki(&["check", path.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
}

#[test]
fn many_unknown_names_check_in_linear_time() {
    // Each hint searched every declared name, and each report scanned the
    // file from its start: 2000 such errors took over 4 s and 4000 over
    // 20 s in a release build (ADR 0212). This input takes about 2 s in a
    // debug build.
    let n = 1500;
    let mut source = String::new();
    for i in 0..n {
        source.push_str(&format!(
            "enum E{i} {{ Red, Green }}\nfn f{i}(count: Int) -> Int {{\n  let c = E{i}.Gren\n  cuont + {i}\n}}\n"
        ));
    }
    source.push_str("fn main() {}\n");
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("many.shiki");
    fs::write(&path, source).unwrap();
    let started = std::time::Instant::now();
    let out = Command::new(env!("CARGO_BIN_EXE_shiki"))
        .args(["check", path.to_str().unwrap()])
        .env("SHIKI_EXCERPT", "1")
        .output()
        .unwrap();
    let elapsed = started.elapsed();
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let stderr = String::from_utf8_lossy(&out.stderr);
    let last = 5 * (n - 1) + 1;
    for expected in [
        format!(
            "many.shiki:{}:11: error[SHK-N001]: unknown name 'E{}.Gren'; did you mean 'E{}.Green'?\n",
            last + 2,
            n - 1,
            n - 1
        ),
        format!(
            "many.shiki:{}:3: error[SHK-N001]: unknown name 'cuont'; did you mean 'count'?\n",
            last + 3
        ),
        format!("{} |   cuont + {}\n", last + 3, n - 1),
    ] {
        assert!(stderr.contains(&expected), "{expected}");
    }
    assert_eq!(stderr.matches("error[").count(), 2 * n);
    assert!(elapsed.as_secs() < 15, "{elapsed:?}");
}

#[test]
fn test_reports_every_failure_and_a_summary() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("t.shiki");
    fs::write(
        &file,
        "@test\nfn adds() { assert 1 + 1 == 3 }\n@test\nfn passes() { assert true }\n@test\nfn divides() { let z = 0\n let _ = 1 / z }\n",
    )
    .unwrap();
    let path = file.to_str().unwrap();
    let out = shiki(&["test", path]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert_eq!(
        String::from_utf8(out.stderr).unwrap(),
        format!(
            "test 'adds' failed\n{path}:2:20: error[SHK-R003]: assertion failed: left == right; left: 2, right: 3\n\
             test 'divides' failed\n{path}:7:10: error[SHK-R002]: division by zero\n\
             1 test(s) passed, 2 failed: adds, divides\n"
        )
    );
    let out = shiki(&["test", path, "--format", "json"]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    // Diagnostics are lines on stderr, and stdout is the summary alone.
    let mut lines: Vec<Value> = out
        .stderr
        .split(|b| *b == b'\n')
        .filter(|l| !l.is_empty())
        .map(|l| serde_json::from_slice(l).unwrap())
        .collect();
    lines.push(serde_json::from_slice(&out.stdout).unwrap());
    assert_eq!(lines.len(), 3);
    assert_eq!(lines[0]["test"], "adds");
    assert_eq!(lines[0]["code"], "SHK-R003");
    assert_eq!(lines[1]["test"], "divides");
    // ADR 0087 adds keys to the summary; the Edition 2026 keys are unchanged.
    for (key, value) in
        serde_json::json!({"schemaVersion":1,"passed":1,"failed":2,"failures":["adds","divides"]})
            .as_object()
            .unwrap()
    {
        assert_eq!(&lines[2][key], value, "{key}");
    }
    assert_eq!(lines[2]["skipped"], 0);
    assert_eq!(lines[2]["tests"].as_array().unwrap().len(), 3);
}

#[test]
fn usage_errors_name_the_problem() {
    let stderr = |args: &[&str]| {
        let out = shiki(args);
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        let text = String::from_utf8(out.stderr).unwrap();
        text.lines().next().unwrap().to_owned()
    };
    assert_eq!(
        stderr(&["chek", "examples/factorial.shiki"]),
        "error: unknown command 'chek'; did you mean 'check'?"
    );
    assert_eq!(
        stderr(&["check", "--profle", "typed", "examples/factorial.shiki"]),
        "error: unexpected option '--profle'; did you mean '--profile'?"
    );
    assert_eq!(
        stderr(&["check", "--profile", "strct", "examples/factorial.shiki"]),
        "error: invalid value 'strct' for '--profile'; expected one of 'typed', 'checked', 'verified' or 'strict'"
    );
    assert_eq!(
        stderr(&["check", "--format", "yaml", "examples/factorial.shiki"]),
        "error: invalid value 'yaml' for '--format'; expected 'json'"
    );
    let out = shiki(&["explain", "shk-n001"]);
    assert_eq!(
        String::from_utf8(out.stderr).unwrap(),
        "unknown diagnostic code shk-n001; did you mean 'SHK-N001'?\n"
    );
}

#[test]
fn policy_errors_list_valid_values() {
    let dir = tempfile::tempdir().unwrap();
    let policy = dir.path().join("policy.json");
    let run = |text: &str| {
        fs::write(&policy, text).unwrap();
        let out = shiki(&[
            "run",
            "examples/factorial.shiki",
            "--policy",
            policy.to_str().unwrap(),
        ]);
        assert_eq!(out.status.code(), Some(1));
        String::from_utf8(out.stderr).unwrap()
    };
    assert!(
        run(r#"{"files":{"root":".","allow":["write"]}}"#).ends_with(
            "error[SHK-I005]: invalid policy: unknown file permission 'write'; expected one of 'read', 'create' or 'modify'\n"
        )
    );
    assert!(
        run(r#"{"redd_root":"."}"#).ends_with("; did you mean 'read_root'?\n"),
        "unknown policy fields name the closest field"
    );
    // The policy file, not the program, is the subject of the diagnostic.
    let path = policy.to_str().unwrap();
    assert_eq!(
        run(r#"{"files":{"root":"missing","allow":["read"]}}"#),
        format!(
            "{path}: error[SHK-I005]: invalid policy: cannot open file root: No such file or directory (os error 2)\n"
        )
    );
    fs::remove_file(&policy).unwrap();
    let out = shiki(&["run", "examples/factorial.shiki", "--policy", path]);
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(
        String::from_utf8(out.stderr).unwrap(),
        format!(
            "{path}: error[SHK-I005]: cannot read policy: No such file or directory (os error 2)\n"
        )
    );
}

#[test]
fn denied_permissions_and_unsupported_run_options_say_what_to_pass() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("read.shiki");
    fs::write(
        &file,
        "async fn main() -> Result[Unit, String] effects { Async, Console, FileSystem } {\n  println((await Fs.read_text(\"x.txt\"))?)\n  Ok(())\n}\n",
    )
    .unwrap();
    let out = shiki(&["run", file.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&out.stderr).ends_with(
            "permission denied: Fs.read_text; pass --policy FILE with files.root and files.allow\n"
        ),
        "{out:?}"
    );
    fs::write(
        &file,
        "async fn main() -> Result[Unit, String] effects { Async, Console } {\n  println((await Cli.stdin())?)\n  Ok(())\n}\n",
    )
    .unwrap();
    let file = file.to_str().unwrap();
    let out = shiki(&["run", file]);
    assert!(
        String::from_utf8_lossy(&out.stderr)
            .ends_with("permission denied: Cli.stdin; pass --stdin to shiki run\n"),
        "{out:?}"
    );
    for (args, message) in [
        (
            vec!["run", file, "--target", "wasm", "--", "a", "b"],
            "error: program arguments after -- are only supported by the interpreter, js, native and wasip2 targets\n",
        ),
        (
            vec!["run", file, "--stdin", "--target", "native"],
            "error: --stdin is only supported by shiki run on the interpreter target\n",
        ),
        (
            vec!["run", file, "--stdin", "--target", "js"],
            "error: --stdin is only supported by shiki run on the interpreter target\n",
        ),
    ] {
        let out = shiki(&args);
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        assert_eq!(
            String::from_utf8(out.stderr).unwrap(),
            format!("{message}run `shiki --help` for usage\n"),
            "{args:?}"
        );
    }
}

#[test]
fn usage_errors_are_short_and_bare_shiki_prints_the_usage() {
    let out = shiki(&["test", "--bogus"]);
    assert_eq!(out.status.code(), Some(2));
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(
        stderr.starts_with("error: unexpected option '--bogus'"),
        "{stderr}"
    );
    assert!(stderr.lines().count() <= 3, "{stderr}");
    let out = shiki(&["run", "--seed", "1"]);
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(
        stderr.starts_with("error: invalid arguments for shiki run\nusage:\n  shiki run"),
        "{stderr}"
    );
    assert!(stderr.lines().count() <= 10, "{stderr}");
    let out = shiki(&[]);
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8(out.stderr).unwrap().lines().count() > 40);
    let out = shiki(&["--help"]);
    assert_eq!(out.status.code(), Some(0));
    assert!(String::from_utf8(out.stdout).unwrap().lines().count() > 40);
}

#[test]
fn plot_help_names_external_tools() {
    let out = shiki(&["plot", "--help"]);
    assert!(out.status.success());
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("pdf, eps, png    Inkscape 1.x as `inkscape` on PATH."));
    assert!(text.contains("plot.publication"));
}

/// ADR 0081: `shiki run` receives SIGTERM through Signal.next, exits with the
/// conventional status and removes the temporary entries it created.
#[cfg(unix)]
#[test]
fn sigterm_reaches_the_program_and_temporary_entries_are_removed() {
    use std::io::{BufRead, BufReader};
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("work")).unwrap();
    let policy = dir.path().join("policy.json");
    fs::write(
        &policy,
        r#"{"files":{"root":"work","allow":["read","create","modify"],"temp":".tmp"},"signals":["interrupt","terminate"]}"#,
    )
    .unwrap();
    let main = dir.path().join("main.shiki");
    fs::write(
        &main,
        r#"import std.sys
async fn main() effects { Async, Console, FileSystem, Process } {
  let d = (await Fs.create_temp_dir("run-")).unwrap_or("")
  println(await Fs.write_text(d + "/partial.txt", "x"))
  println(await sys.listen_signals())
  println("ready")
  let name = (await sys.wait_for_shutdown()).unwrap_or("")
  println(name)
  await Cli.exit(sys.exit_status(name))
}"#,
    )
    .unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_shiki"))
        .args(["run", main.to_str().unwrap(), "--policy"])
        .arg(&policy)
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut next = || lines.next().unwrap().unwrap();
    assert_eq!([next(), next(), next()], ["Ok(())", "Ok(())", "ready"]);
    let area = dir.path().join("work/.tmp");
    assert!(area.join("run-1/partial.txt").is_file());
    let sent = Command::new("kill")
        .args(["-TERM", &child.id().to_string()])
        .status()
        .unwrap();
    assert!(sent.success());
    let status = child.wait().unwrap();
    assert_eq!(next(), "terminate");
    assert_eq!(status.code(), Some(143));
    assert_eq!(fs::read_dir(&area).unwrap().count(), 0);
}

/// A second signal of the same kind while the first is undelivered restores
/// the default action, so a program that never waits can still be stopped.
#[cfg(unix)]
#[test]
fn a_repeated_signal_ends_a_program_that_does_not_wait() {
    use std::io::{BufRead, BufReader};
    use std::os::unix::process::ExitStatusExt;
    let dir = tempfile::tempdir().unwrap();
    let policy = dir.path().join("policy.json");
    fs::write(&policy, r#"{"signals":["terminate"]}"#).unwrap();
    let main = dir.path().join("main.shiki");
    fs::write(
        &main,
        r#"async fn main() effects { Async, Clock, Console, Process } {
  println(await Signal.listen())
  let mut n = 0
  while n < 300 {
    let _ = await Task.sleep(100)
    n += 1
  }
  println("not stopped")
}"#,
    )
    .unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_shiki"))
        .args(["run", main.to_str().unwrap(), "--policy"])
        .arg(&policy)
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    assert_eq!(lines.next().unwrap().unwrap(), "Ok(())");
    let pid = child.id().to_string();
    let term = || Command::new("kill").args(["-TERM", &pid]).status().unwrap();
    assert!(term().success());
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert!(
        child.try_wait().unwrap().is_none(),
        "the first one is queued"
    );
    assert!(term().success());
    let status = child.wait().unwrap();
    assert_eq!(status.signal(), Some(15));
    assert!(lines.next().is_none());
}

// Host directories are reported only as absolute paths; a relative or empty
// HOME or TMPDIR is an error instead of a path that resolves elsewhere
// (review P2#7).
#[cfg(unix)]
#[test]
fn host_directories_must_be_absolute_paths() {
    let dir = tempfile::tempdir().unwrap();
    let policy = dir.path().join("policy.json");
    fs::write(&policy, r#"{"system":["cwd","home_dir","temp_dir"]}"#).unwrap();
    let main = dir.path().join("main.shiki");
    fs::write(
        &main,
        "async fn main() effects { Async, Console, Environment } {\n  println(await Sys.home_dir())\n  println(await Sys.temp_dir())\n  println((await Sys.cwd()).is_ok())\n}\n",
    )
    .unwrap();
    let run = |home: &str, tmp: &str| {
        let output = Command::new(env!("CARGO_BIN_EXE_shiki"))
            .args(["run", main.to_str().unwrap(), "--policy"])
            .arg(&policy)
            .env("HOME", home)
            .env("TMPDIR", tmp)
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap()
    };
    assert_eq!(
        run("relative/home", "tmp"),
        "Err(\"home directory is not an absolute path\")\n\
         Err(\"temporary directory is not an absolute path\")\ntrue\n"
    );
    assert_eq!(
        run("/srv/home", ""),
        "Ok(Some(\"/srv/home\"))\nErr(\"temporary directory is not an absolute path\")\ntrue\n"
    );
}

#[test]
fn prove_and_fmt_handle_serde_annotated_structs_and_enums() {
    let dir = tempfile::tempdir().unwrap();
    let main = dir.path().join("serde_prove.shiki");
    let src = r#"@derive(Eq, Default)
@serde(rename_all = "camelCase", allow_unknown_fields)
struct Packet {
  @serde(rename = "pkt-id") id: Int,
  @serde(default = 1) retries: Int,
  @serde(skip) local_tag: Int,
  @serde(skip_if_none) note: Option[String],
}

@serde(rename_all = "snake_case", unit = "string")
enum Mode {
  Fast,
  @serde(rename = "safe_mode")
  Safe,
}

fn check_packet(p: Packet) -> Int
  requires p.id >= 0
  ensures result >= 0
{
  p.id
}

fn mode_code(m: Mode) -> Int
  ensures result >= 0
{
  match m {
    Fast => 1,
    Safe => 2,
  }
}

fn main() {}
"#;
    fs::write(&main, src).unwrap();
    // `shiki fmt --check` should succeed (or `shiki fmt` should be idempotent).
    let fmt1 = Command::new(env!("CARGO_BIN_EXE_shiki"))
        .args(["fmt", main.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(fmt1.status.success(), "{fmt1:?}");
    let fmt2 = Command::new(env!("CARGO_BIN_EXE_shiki"))
        .args(["fmt", "--check", main.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(fmt2.status.success(), "{fmt2:?}");
    // `shiki prove` must not panic on `@serde(...)` structs and enums (whether Z3 is installed or not).
    let prove = Command::new(env!("CARGO_BIN_EXE_shiki"))
        .args(["prove", main.to_str().unwrap(), "--format", "json"])
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&prove.stdout);
    assert!(
        serde_json::from_str::<serde_json::Value>(&stdout).is_ok(),
        "prove produced non-JSON or panicked: status={:?} stdout={stdout} stderr={}",
        prove.status,
        String::from_utf8_lossy(&prove.stderr)
    );
}

#[test]
fn a_closed_stdout_pipe_ends_every_command_quietly() {
    use std::io::Read;
    use std::process::Stdio;
    let dir = tempfile::tempdir().unwrap();
    let many = dir.path().join("many.shiki");
    fs::write(
        &many,
        "fn main() effects { Console } { for i in 0..<100000 { println(i) } }\n",
    )
    .unwrap();
    let many = many.to_str().unwrap();
    for args in [
        vec!["run", many],
        vec!["debug", many],
        vec!["debug", many, "--format", "json"],
        vec!["doc", "examples/ndarray.shiki"],
        vec!["doctor"],
    ] {
        let mut child = Command::new(env!("CARGO_BIN_EXE_shiki"))
            .args(&args)
            .current_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdout = child.stdout.take().unwrap();
        let mut byte = [0];
        stdout.read_exact(&mut byte).unwrap();
        drop(stdout);
        let out = child.wait_with_output().unwrap();
        assert_eq!(out.status.code(), Some(0), "{args:?}: {out:?}");
        assert!(out.stderr.is_empty(), "{args:?}: {out:?}");
    }
}

#[test]
fn plain_directories_check_and_test_every_file() {
    let dir = tempfile::tempdir().unwrap();
    let tests = dir.path().join("tests");
    fs::create_dir_all(tests.join("account")).unwrap();
    fs::write(
        tests.join("basic.shiki"),
        "@test fn one() { assert 1 == 1 }\n",
    )
    .unwrap();
    fs::write(
        tests.join("account/deposit.shiki"),
        "fn main() effects { Console } { println(1) }\n@test fn adds() { assert 1 + 1 == 2 }\n@test fn fails() { assert 1 == 2 }\n",
    )
    .unwrap();
    let path = tests.to_str().unwrap();
    let out = shiki(&["test", path]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.ends_with("2 test(s) passed, 1 failed: account.deposit.fails\n"),
        "{stderr}"
    );
    let out = shiki(&["test", "--filter", "account.deposit.adds", path]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert!(String::from_utf8_lossy(&out.stderr).ends_with("1 test(s) passed; 2 skipped\n"));
    let out = shiki(&["check", path]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    fs::write(tests.join("broken.shiki"), "fn f() -> Int { true }\n").unwrap();
    let out = shiki(&["check", path]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(String::from_utf8_lossy(&out.stderr).contains("broken.shiki:1:"));
    let out = shiki(&["run", path]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert_eq!(
        String::from_utf8_lossy(&out.stderr),
        format!("{path}: error[SHK-I004]: directory has no shiki.toml; pass a file\n")
    );
}

#[test]
fn missing_solvers_and_tools_are_named_with_how_to_get_them() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("p.shiki");
    fs::write(
        &file,
        "fn f(x: Int, y: Int) -> Int\n  requires x > 0 && y > x\n  ensures result > x\n{\n  y * 2 - x\n}\nfn main() {}\n",
    )
    .unwrap();
    // An empty PATH hides every external tool.
    let empty = dir.path().join("empty");
    fs::create_dir(&empty).unwrap();
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_shiki"))
            .args(args)
            .env("PATH", &empty)
            .output()
            .unwrap()
    };
    let out = run(&["prove", file.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(1));
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("z3 not found on PATH; install Z3 (e.g. apt install z3)"),
        "{stdout}"
    );
    assert!(!stdout.contains("os error"), "{stdout}");
    let doctor = run(&["doctor", "--format", "json"]);
    let report: Value = serde_json::from_slice(&doctor.stdout).unwrap();
    let names: Vec<_> = report["environment"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| {
            assert_eq!(t["status"], "missing", "{t}");
            t["name"].as_str().unwrap().to_owned()
        })
        .collect();
    assert_eq!(
        names,
        [
            "z3",
            "cvc5",
            if cfg!(target_env = "msvc") {
                "clang"
            } else {
                "cc"
            },
            "node",
            "wasmtime",
        ]
    );
    assert!(!report["features"].as_array().unwrap().is_empty());
    let text = String::from_utf8(run(&["doctor"]).stdout).unwrap();
    assert!(
        text.contains(
            "environment:\n  z3: missing (shiki prove needs it; install Z3 (e.g. apt install z3))\n"
        ),
        "{text}"
    );
}

#[test]
fn build_errors_name_the_requested_output_not_a_staging_file() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("nodir");
    for (target, name) in [("js", "x.js"), ("wasm", "x.wasm"), ("native", "x.bin")] {
        let output = missing.join(name);
        let result = shiki(&[
            "build",
            "examples/hello.shiki",
            "--target",
            target,
            "-o",
            output.to_str().unwrap(),
        ]);
        assert!(!result.status.success(), "{target}");
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert!(
            stderr.contains(&format!(
                "cannot write {}: directory {} does not exist",
                output.display(),
                missing.display()
            )),
            "{target}: {stderr}"
        );
        assert!(!stderr.contains("nodir/.tmp"), "{stderr}");
    }
    assert!(!missing.exists());
}

/// A build renames its staged output over the requested path, so it never
/// writes to a path that is not a regular file: `-o /dev/null` used to
/// replace the device with a file.
#[cfg(unix)]
#[test]
fn build_never_replaces_an_output_that_is_not_a_regular_file() {
    let dir = tempfile::tempdir().unwrap();
    let fifo = dir.path().join("pipe.js");
    assert!(
        std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap()
            .success()
    );
    let folder = dir.path().join("folder.js");
    fs::create_dir(&folder).unwrap();
    for output in [&fifo, &folder] {
        let result = shiki(&[
            "build",
            "examples/hello.shiki",
            "--target",
            "js",
            "-o",
            output.to_str().unwrap(),
        ]);
        assert!(!result.status.success());
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert!(
            stderr.contains(&format!(
                "cannot write {}: not a regular file",
                output.display()
            )),
            "{stderr}"
        );
    }
    use std::os::unix::fs::FileTypeExt;
    assert!(fs::symlink_metadata(&fifo).unwrap().file_type().is_fifo());
    assert!(folder.is_dir());
}

/// `shiki check --policy` checks literal Db calls against the policy's
/// databases and statements (ADR 0210).
#[test]
fn check_with_a_policy_validates_database_calls() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("app.shiki");
    fs::write(
        &file,
        "struct User { id: Int, name: String }\n\nasync fn main() -> Result[Unit, String] effects { Async, Console, Database } {\n  let users: Array[User] = (await Db.query(\"app\", \"user_by_id\", (7, 8)))?\n  println(users)\n  Ok(())\n}\n",
    )
    .unwrap();
    let policy = dir.path().join("policy.json");
    fs::write(
        &policy,
        r#"{"databases": {"app": {"driver": "sqlite", "path": "app.db", "statements": {"user_by_id": "SELECT id, name FROM users WHERE id = ?"}}}}"#,
    )
    .unwrap();
    let (file, policy) = (file.to_str().unwrap(), policy.to_str().unwrap());
    let out = shiki(&["check", file, "--policy", policy]);
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("error[SHK-I006]: statement 'user_by_id' of database 'app' takes 1 parameter, but the call passes 2"),
        "{stderr}"
    );
    // Without the policy the program checks as before.
    assert!(shiki(&["check", file]).status.success());

    // `--all --policy` must not silently ignore the policy and must report
    // every database mismatch (as well as invalid policies).
    let multi = dir.path().join("multi.shiki");
    fs::write(
        &multi,
        concat!(
            "struct User { id: Int, name: String }\n",
            "async fn main() -> Result[Unit, String] effects { Async, Database } {\n",
            "  let _a: Array[User] = await Db.query(\"app\", \"user_by_id\", (7, 8))?\n",
            "  let _b: Array[User] = await Db.query(\"app\", \"missing_stmt\", 1)?\n",
            "  Ok(())\n",
            "}\n",
        ),
    )
    .unwrap();
    let multi_str = multi.to_str().unwrap();
    let out = shiki(&["check", multi_str, "--all", "--policy", policy]);
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("takes 1 parameter, but the call passes 2")
            && stderr.contains("statement 'missing_stmt' is not approved for database 'app'"),
        "expected both SHK-I006 diagnostics from --all --policy, got:\n{stderr}"
    );
    let missing_policy = dir.path().join("nope.json");
    let out = shiki(&[
        "check",
        multi_str,
        "--all",
        "--policy",
        missing_policy.to_str().unwrap(),
    ]);
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("error[SHK-I005]"), "{stderr}");

    // `--all --policy --format json` emits every SHK-I006 as a JSON line.
    let out = shiki(&[
        "check", multi_str, "--all", "--policy", policy, "--format", "json",
    ]);
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    let lines: Vec<serde_json::Value> = stderr
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(lines.len(), 2, "{stderr}");
    assert!(lines.iter().all(|v| v["code"] == "SHK-I006"), "{stderr}");

    // Missing/invalid policy + type error reports both SHK-I005 and the type error.
    let bad = dir.path().join("bad.shiki");
    fs::write(&bad, "fn main() { let x: Int = \"oops\" }\n").unwrap();
    let out = shiki(&[
        "check",
        bad.to_str().unwrap(),
        "--all",
        "--policy",
        missing_policy.to_str().unwrap(),
    ]);
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("error[SHK-I005]") && stderr.contains("error[SHK-T001]"),
        "{stderr}"
    );
}

#[test]
fn runtime_trap_reports_backtrace_when_enabled() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("trace.shiki");
    fs::write(
        &file,
        concat!(
            "fn boom(x: Int) -> Int {\n",
            "  100 / x\n",
            "}\n",
            "fn middle(n: Int) -> Int {\n",
            "  let f = fn(k: Int) -> Int { boom(k) }\n",
            "  f(n)\n",
            "}\n",
            "fn main() effects { Console } {\n",
            "  println(middle(0))\n",
            "}\n",
        ),
    )
    .unwrap();
    let file_str = file.to_str().unwrap();

    // Piped default stays single-line (cross-target compatible).
    let piped = Command::new(env!("CARGO_BIN_EXE_shiki"))
        .args(["run", file_str])
        .output()
        .unwrap();
    assert!(!piped.status.success());
    let piped_err = String::from_utf8_lossy(&piped.stderr);
    assert!(!piped_err.contains("stack backtrace:"), "{piped_err}");

    // SHIKI_BACKTRACE=1 emits frames from innermost trap to main.
    let traced = Command::new(env!("CARGO_BIN_EXE_shiki"))
        .env("SHIKI_BACKTRACE", "1")
        .args(["run", file_str])
        .output()
        .unwrap();
    assert!(!traced.status.success());
    let traced_err = String::from_utf8_lossy(&traced.stderr);
    assert!(
        traced_err.contains("stack backtrace:\n")
            && traced_err.contains("0: boom at ")
            && traced_err.contains("1: <closure> at ")
            && traced_err.contains("2: middle at ")
            && traced_err.contains("3: main at "),
        "{traced_err}"
    );

    // JSON mode with SHIKI_BACKTRACE=1 includes structured backtrace frames.
    let traced_json = Command::new(env!("CARGO_BIN_EXE_shiki"))
        .env("SHIKI_BACKTRACE", "1")
        .args(["run", file_str, "--format", "json"])
        .output()
        .unwrap();
    assert!(!traced_json.status.success());
    let v: serde_json::Value = serde_json::from_slice(&traced_json.stderr).unwrap();
    assert_eq!(v["code"], "SHK-R002");
    let frames = v["backtrace"].as_array().expect("backtrace array");
    assert_eq!(frames.len(), 4);
    assert_eq!(frames[0]["function"], "boom");
    assert_eq!(frames[1]["function"], "<closure>");
    assert_eq!(frames[2]["function"], "middle");
    assert_eq!(frames[3]["function"], "main");

    // Deep recursion caps the backtrace and reports omitted frame count.
    let rec = dir.path().join("rec.shiki");
    fs::write(
        &rec,
        "fn rec(n: Int) -> Int { rec(n + 1) }\nfn main() { let _ = rec(0) }\n",
    )
    .unwrap();
    let rec_out = Command::new(env!("CARGO_BIN_EXE_shiki"))
        .env("SHIKI_BACKTRACE", "1")
        .args(["run", rec.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(!rec_out.status.success());
    let rec_err = String::from_utf8_lossy(&rec_out.stderr);
    assert!(
        rec_err.contains("error[SHK-R005]") && rec_err.contains("more frame(s) omitted"),
        "{rec_err}"
    );

    // Method & associated-const frames keep their owner name (`Sq.area`, `Sq.MAX`).
    let method_file = dir.path().join("methods.shiki");
    fs::write(
        &method_file,
        concat!(
            "trait Lim { const MAX: Int }\n",
            "struct Sq { side: Int }\n",
            "impl Lim for Sq { const MAX: Int = 1 / 0 }\n",
            "impl Sq { fn area(self: Self) -> Int { Sq.MAX } }\n",
            "fn main() effects { Console } { println(Sq { side: 2 }.area()) }\n",
        ),
    )
    .unwrap();
    let method_out = Command::new(env!("CARGO_BIN_EXE_shiki"))
        .env("SHIKI_BACKTRACE", "1")
        .args(["run", method_file.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(!method_out.status.success());
    let method_err = String::from_utf8_lossy(&method_out.stderr);
    assert!(
        method_err.contains("0: Sq.MAX at ")
            && method_err.contains("1: Sq.area at ")
            && method_err.contains("2: main at "),
        "{method_err}"
    );

    // Dependency package frames keep their dependency alias + module + function name.
    let dep_root = dir.path().join("dep");
    fs::create_dir_all(dep_root.join("src")).unwrap();
    fs::write(
        dep_root.join("shiki.toml"),
        "[package]\nname = \"dep\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    fs::write(
        dep_root.join("src/inner.shiki"),
        "pub fn boom(n: Int) -> Int { 1 / n }\n",
    )
    .unwrap();
    fs::write(
        dep_root.join("src/lib.shiki"),
        "import inner\npub fn run_it(n: Int) -> Int { inner.boom(n) }\n",
    )
    .unwrap();
    let app_root = dir.path().join("app");
    fs::create_dir_all(app_root.join("src")).unwrap();
    fs::write(
        app_root.join("shiki.toml"),
        format!(
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\n[dependencies]\ndep = {{ path = \"{}\" }}\n",
            dep_root.display()
        ),
    )
    .unwrap();
    fs::write(
        app_root.join("src/main.shiki"),
        "import dep\nfn main() effects { Console } { println(dep.run_it(0)) }\n",
    )
    .unwrap();
    let dep_out = Command::new(env!("CARGO_BIN_EXE_shiki"))
        .env("SHIKI_BACKTRACE", "1")
        .args(["run", app_root.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(!dep_out.status.success());
    let dep_err = String::from_utf8_lossy(&dep_out.stderr);
    assert!(
        dep_err.contains("0: dep.inner.boom at ")
            && dep_err.contains("1: dep.run_it at ")
            && dep_err.contains("2: main at "),
        "{dep_err}"
    );

    // `shiki test` also prints backtraces when SHIKI_BACKTRACE=1.
    let test_file = dir.path().join("bt_test.shiki");
    fs::write(
        &test_file,
        "fn helper(n: Int) -> Int { 10 / n }\n@test fn bt() { let _ = helper(0) }\n",
    )
    .unwrap();
    let test_out = Command::new(env!("CARGO_BIN_EXE_shiki"))
        .env("SHIKI_BACKTRACE", "1")
        .args(["test", test_file.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(!test_out.status.success());
    let test_err = String::from_utf8_lossy(&test_out.stderr);
    assert!(
        test_err.contains("stack backtrace:\n") && test_err.contains("0: helper at "),
        "{test_err}"
    );

    // `shiki doc` lists associated constants under constants, not functions.
    let doc_file = dir.path().join("assoc_doc.shiki");
    fs::write(
        &doc_file,
        concat!(
            "pub trait Lim { const MAX: Int }\n",
            "pub struct Counter {}\n",
            "impl Counter { pub const ZERO: Int = 0 }\n",
            "impl Lim for Counter { const MAX: Int = 100 }\n",
        ),
    )
    .unwrap();
    let doc_out = shiki(&["doc", doc_file.to_str().unwrap(), "--format", "json"]);
    assert!(
        doc_out.status.success(),
        "{}",
        String::from_utf8_lossy(&doc_out.stderr)
    );
    let doc_json: serde_json::Value = serde_json::from_slice(&doc_out.stdout).unwrap();
    let const_names: Vec<&str> = doc_json["constants"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["name"].as_str().unwrap())
        .collect();
    assert!(
        const_names.contains(&"Counter.ZERO") && const_names.contains(&"Counter.MAX"),
        "{doc_json}"
    );
    assert!(
        doc_json["functions"].as_array().unwrap().is_empty(),
        "{doc_json}"
    );
    let zero_sig = doc_json["constants"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == "Counter.ZERO")
        .unwrap()["signature"]
        .as_str()
        .unwrap();
    assert_eq!(zero_sig, "pub const ZERO: Int");

    // Blanket impl whose bound trait has no implementers still builds cleanly on JS.
    let bljs = dir.path().join("bljs.shiki");
    fs::write(
        &bljs,
        concat!(
            "trait Show2 { fn show2(self: Self) -> String }\n",
            "trait Banner { fn banner(self: Self) -> String }\n",
            "impl[T: Show2] Banner for T { fn banner(self: Self) -> String { \"[\" + self.show2() + \"]\" } }\n",
            "fn main() effects { Console } { println(\"ok\") }\n",
        ),
    )
    .unwrap();
    let js_out = dir.path().join("bljs.mjs");
    let js_build = shiki(&[
        "build",
        bljs.to_str().unwrap(),
        "--target",
        "js",
        "-o",
        js_out.to_str().unwrap(),
    ]);
    assert!(
        js_build.status.success(),
        "{}",
        String::from_utf8_lossy(&js_build.stderr)
    );
}

#[test]
fn version_flag_preserves_plain_output_and_supports_verbose_and_json() {
    let expected_plain = format!("shiki {}\n", env!("CARGO_PKG_VERSION"));
    for flag in ["--version", "-V"] {
        let out = shiki(&[flag]);
        assert!(out.status.success(), "{flag}: {out:?}");
        assert_eq!(String::from_utf8(out.stdout).unwrap(), expected_plain);
        assert!(out.stderr.is_empty(), "{flag}: {:?}", out.stderr);
    }

    for args in [
        &["--version", "--verbose"][..],
        &["-V", "-v"],
        &["--verbose", "--version"],
    ] {
        let out = shiki(args);
        assert!(out.status.success(), "{args:?}: {out:?}");
        let stdout = String::from_utf8(out.stdout).unwrap();
        assert!(stdout.starts_with(&expected_plain), "{stdout}");
        assert!(stdout.contains("commit: "), "{stdout}");
        assert!(stdout.contains("stage2-embedded: false\n"), "{stdout}");
        assert!(stdout.contains("primary-pipeline: stage0\n"), "{stdout}");
        assert!(stdout.contains("target: "), "{stdout}");
        assert!(out.stderr.is_empty(), "{args:?}: {:?}", out.stderr);
    }

    for args in [
        &["--version", "--json"][..],
        &["--version", "--verbose", "--json"],
        &["--version", "--format", "json"],
        &["--version", "--format=json"],
        &["--version", "--verbose", "--format", "json"],
        &["-V", "--json"],
    ] {
        let out = shiki(args);
        assert!(out.status.success(), "{args:?}: {out:?}");
        assert!(out.stderr.is_empty(), "{args:?}: {:?}", out.stderr);
        let meta: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(meta["version"], env!("CARGO_PKG_VERSION"));
        let commit = meta["commit"].as_str().unwrap();
        assert!(!commit.is_empty(), "{meta}");
        assert!(
            commit == "unknown"
                || (commit.len() == 40
                    && commit
                        .bytes()
                        .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))),
            "unexpected commit value: {commit}"
        );
        assert_eq!(meta["stage2Embedded"], false);
        assert_eq!(meta["primaryPipeline"], "stage0");
        assert!(
            meta["target"].as_str().is_some_and(|t| !t.is_empty()),
            "{meta}"
        );
    }

    // --frontend stage0 combines cleanly with --version --json
    let out = shiki(&["--frontend", "stage0", "--version", "--json"]);
    assert!(out.status.success(), "{out:?}");
    let meta: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(meta["primaryPipeline"], "stage0");

    // Invalid combinations exit with usage status 2
    for invalid in [
        &["--verbose"][..],
        &["--json"],
        &["--version", "check"],
        &["--version", "--all"],
        &["--version", "--watch"],
    ] {
        let out = shiki(invalid);
        assert_eq!(out.status.code(), Some(2), "{invalid:?}: {out:?}");
    }
}

#[test]
fn doctor_warns_about_stage0_build_and_checks_wasmtime_version() {
    let dir = tempfile::tempdir().unwrap();
    let empty = dir.path().join("empty");
    fs::create_dir(&empty).unwrap();

    // Stage 0 warning in text and JSON
    let text_out = Command::new(env!("CARGO_BIN_EXE_shiki"))
        .arg("doctor")
        .env("PATH", &empty)
        .output()
        .unwrap();
    assert!(text_out.status.success(), "{text_out:?}");
    let stdout = String::from_utf8(text_out.stdout).unwrap();
    assert!(stdout.contains("stage2 embedded: false\n"), "{stdout}");
    assert!(
        stdout.contains("warning: Stage 0 build without embedded Stage 2 compiler"),
        "{stdout}"
    );

    let json_out = Command::new(env!("CARGO_BIN_EXE_shiki"))
        .args(["doctor", "--format", "json"])
        .env("PATH", &empty)
        .output()
        .unwrap();
    assert!(json_out.status.success(), "{json_out:?}");
    let report: Value = serde_json::from_slice(&json_out.stdout).unwrap();
    assert_eq!(report["stage2Embedded"], false);
    assert_eq!(report["primaryPipeline"], "stage0");
    assert!(
        report["commit"].as_str().is_some_and(|c| !c.is_empty()),
        "{report}"
    );
    let warnings = report["warnings"].as_array().unwrap();
    assert!(
        warnings
            .iter()
            .any(|w| w.as_str().is_some_and(|s| s.contains("Stage 0 build"))),
        "{report}"
    );
    let wasmtime = report["environment"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "wasmtime")
        .unwrap();
    assert_eq!(wasmtime["status"], "missing");
    assert!(
        wasmtime["detail"].as_str().unwrap().contains("51"),
        "{wasmtime}"
    );

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for (case_dir, version_str, expected_status) in [
            ("unknown", "wasmtime unknown", "unknown"),
            (
                "outdated-50",
                "wasmtime 50.9.0 (old 2025-12-01)",
                "outdated",
            ),
            (
                "outdated-rc",
                "wasmtime 51.0.0-rc.1 (pre 2026-01-01)",
                "outdated",
            ),
            ("found-51", "wasmtime 51.0.0 (rel 2026-01-01)", "found"),
            ("found-52", "wasmtime 52.0.0 (new 2026-06-01)", "found"),
        ] {
            let bin_dir = dir.path().join(case_dir);
            fs::create_dir_all(&bin_dir).unwrap();
            let shim = bin_dir.join("wasmtime");
            fs::write(&shim, format!("#!/bin/sh\necho '{version_str}'\n")).unwrap();
            let mut perms = fs::metadata(&shim).unwrap().permissions();
            perms.set_mode(0o755);
            fs::set_permissions(&shim, perms).unwrap();

            let out = Command::new(env!("CARGO_BIN_EXE_shiki"))
                .args(["doctor", "--format", "json"])
                .env("PATH", &bin_dir)
                .output()
                .unwrap();
            assert!(out.status.success(), "{case_dir}: {out:?}");
            let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
            let row = doc["environment"]
                .as_array()
                .unwrap()
                .iter()
                .find(|t| t["name"] == "wasmtime")
                .unwrap();
            assert_eq!(row["status"], expected_status, "{case_dir}: {row}");
            assert!(
                row["detail"].as_str().unwrap().contains(version_str),
                "{case_dir}: {row}"
            );
            if matches!(expected_status, "outdated" | "unknown") {
                assert!(
                    row["detail"].as_str().unwrap().contains("51.0.0"),
                    "{case_dir}: {row}"
                );
            }
        }
    }
}
