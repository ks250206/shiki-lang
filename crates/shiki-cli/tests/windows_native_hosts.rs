//! Windows Native Core policy and ABI checks (ADR 0449).
#![cfg(windows)]

#[path = "selfhost/stage1.rs"]
mod stage1;

use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::OnceLock,
};

fn build(dir: &Path, source: &str) -> Output {
    static COMPILER: OnceLock<(tempfile::TempDir, PathBuf)> = OnceLock::new();
    let (_, exe) = COMPILER.get_or_init(|| {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("stage1.exe");
        stage1::build(&exe);
        (dir, exe)
    });
    fs::write(dir.join("main.shiki"), source).unwrap();
    Command::new(exe)
        .current_dir(dir)
        .args([
            "build",
            "main.shiki",
            "--target",
            "native",
            "--pipeline",
            "core",
            "-o",
            "app.exe",
        ])
        .output()
        .unwrap()
}

fn program(source: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let output = build(dir.path(), source);
    assert!(output.status.success(), "{output:?}");
    dir
}

fn run(dir: &Path, policy: Value) -> Command {
    let path = dir.join("許可.json");
    fs::write(&path, policy.to_string()).unwrap();
    let mut cmd = Command::new(dir.join("app.exe"));
    cmd.current_dir(dir).arg("--policy").arg(path);
    cmd
}

fn stdout(cmd: &mut Command) -> String {
    let output = cmd.output().unwrap();
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn environment_reads_only_granted_names() {
    use std::os::windows::ffi::OsStringExt;

    let dir = program(
        r#"async fn main() effects { Async, Console, Environment } {
  println(await Env.get("式"))
  println(await Env.get("EMPTY"))
  println(await Env.get("ABSENT"))
  println(await Env.get("SECRET"))
  println(await Env.list())
}"#,
    );
    let policy = json!({"environment": ["式", "ABSENT", "EMPTY", "式"]});
    let out = stdout(
        run(dir.path(), policy.clone())
            .env("式", "値=🌊")
            .env("EMPTY", "")
            .env_remove("ABSENT")
            .env("SECRET", "hidden"),
    );
    assert_eq!(
        out,
        "Ok(Some(\"値=🌊\"))\nOk(Some(\"\"))\nOk(None)\nErr(\"permission denied: Env.get\")\nOk([(\"EMPTY\", \"\"), (\"式\", \"値=🌊\")])\n"
    );
    let denied = stdout(&mut run(dir.path(), json!({})));
    assert_eq!(
        denied,
        "Err(\"permission denied: Env.get\")\n".repeat(4)
            + "Err(\"permission denied: Env.list\")\n"
    );
    let malformed = std::ffi::OsString::from_wide(&[0xd800]);
    let invalid = stdout(run(dir.path(), policy.clone()).env("式", malformed));
    assert!(invalid.starts_with("Err(\"environment value is not UTF-8\")\n"));
    assert!(invalid.ends_with("Err(\"environment value is not UTF-8\")\n"));
    let large = stdout(run(dir.path(), policy).env("式", "界".repeat(22000)));
    assert!(large.starts_with("Err(\"environment value exceeds 64 KiB\")\n"));
    assert!(large.ends_with("Err(\"environment list exceeds 64 KiB\")\n"));
}

#[test]
fn random_limits_and_uuid_bits() {
    let dir = program(
        r#"async fn main() effects { Async, Console, Random } {
  println(await Random.bytes(-1))
  println(await Random.bytes(0))
  println((await Random.bytes(65536)).map(fn(b: Array[Int]) { b.len() }))
  println(await Random.bytes(65537))
  match await Uuid.v4() { Ok(s) => println(s), Err(e) => println(e) }
}"#,
    );
    let denied = stdout(&mut run(dir.path(), json!({})));
    assert_eq!(
        denied,
        "Err(\"permission denied: Random.bytes\")\n".repeat(4) + "permission denied: Uuid.v4\n"
    );
    let out = stdout(&mut run(dir.path(), json!({"random": true})));
    let limit = "Err(\"expected a random byte count of 0..65536\")";
    let uuid = out
        .strip_prefix(&format!("{limit}\nOk([])\nOk(65536)\n{limit}\n"))
        .unwrap()
        .trim_end();
    assert_eq!(uuid.len(), 36);
    for (i, b) in uuid.bytes().enumerate() {
        match i {
            8 | 13 | 18 | 23 => assert_eq!(b, b'-'),
            14 => assert_eq!(b, b'4'),
            19 => assert!(b"89ab".contains(&b)),
            _ => assert!(b.is_ascii_hexdigit() && !b.is_ascii_uppercase()),
        }
    }
}

#[test]
fn system_facts_require_individual_grants() {
    let dir = program(
        r#"async fn main() effects { Async, Console, Environment } {
  match await Sys.platform() {
    Ok(p) => {
      println(p.os)
      println(p.arch)
      println(p.family)
      println(p.cpu_count > 0)
    },
    Err(e) => println(e),
  }
  println((await Sys.hostname()).map(fn(s: String) { s.len() > 0 }))
  println((await Sys.pid()).map(fn(n: Int) { n > 0 }))
  match await Sys.cwd() { Ok(s) => println(s), Err(e) => println(e) }
  println(await Sys.home_dir())
  match await Sys.temp_dir() { Ok(s) => println(s), Err(e) => println(e) }
}"#,
    );
    let partial = stdout(&mut run(dir.path(), json!({"system": ["pid"]})));
    assert_eq!(
        partial,
        "permission denied: Sys.platform\nErr(\"permission denied: Sys.hostname\")\nOk(true)\npermission denied: Sys.cwd\nErr(\"permission denied: Sys.home_dir\")\npermission denied: Sys.temp_dir\n"
    );
    let policy = json!({"system": ["platform", "hostname", "pid", "cwd", "home_dir", "temp_dir"]});
    let cwd = dir.path().join("作業");
    fs::create_dir(&cwd).unwrap();
    let out = stdout(
        run(dir.path(), policy)
            .current_dir(&cwd)
            .env("USERPROFILE", &cwd)
            .env("TMP", &cwd),
    );
    let rows: Vec<_> = out.lines().collect();
    assert_eq!(
        &rows[..6],
        [
            "windows",
            std::env::consts::ARCH,
            "windows",
            "true",
            "Ok(true)",
            "Ok(true)"
        ]
    );
    assert_eq!(
        Path::new(rows[6]).canonicalize().unwrap(),
        cwd.canonicalize().unwrap()
    );
    assert!(rows[7].starts_with("Ok(Some(") && rows[7].contains("作業"));
    assert_eq!(
        Path::new(rows[8]).canonicalize().unwrap(),
        cwd.canonicalize().unwrap()
    );
}

#[test]
fn dns_hostname_and_cpu_count_match_the_interpreter() {
    let dir = program(
        r#"async fn main() -> Result[Unit, String] effects { Async, Console, Environment } {
  let platform = await Sys.platform()?
  println(platform.cpu_count)
  println(await Sys.hostname()?)
  Ok(())
}"#,
    );
    // COMPUTERNAME can be overridden and need not equal the DNS hostname.
    let fake = "invalid hostname";
    let native = stdout(
        run(dir.path(), json!({"system": ["platform", "hostname"]})).env("COMPUTERNAME", fake),
    );
    let interpreted = stdout(
        Command::new(env!("CARGO_BIN_EXE_shiki"))
            .current_dir(dir.path())
            .args(["run", "main.shiki", "--policy", "許可.json"])
            .env("COMPUTERNAME", fake),
    );
    let mut facts = native.lines();
    assert!(facts.next().unwrap().parse::<u32>().unwrap() > 0);
    assert!(
        facts
            .next()
            .is_some_and(|name| !name.is_empty() && name != fake)
    );
    assert!(native == interpreted, "Windows system facts differ");
}

#[test]
fn process_and_signal_are_rejected_before_linking() {
    for call in [
        r#"Process.run("tool", [])"#,
        r#"Process.spawn("tool", [], "", [], "")"#,
        "Signal.listen()",
        "Signal.next()",
    ] {
        let dir = tempfile::tempdir().unwrap();
        let out = build(
            dir.path(),
            &format!(
                "async fn main() effects {{ Async, Console, Process }} {{ println(await {call}) }}"
            ),
        );
        assert!(
            !out.status.success() && !dir.path().join("app.exe").exists(),
            "{call}"
        );
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(
            err.contains("SHK-B001") && err.contains("native host operation"),
            "{call}: {out:?}"
        );
    }
}
