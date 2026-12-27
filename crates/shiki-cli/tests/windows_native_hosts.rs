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
fn windows_file_grants_and_limits() {
    let dir = program(
        r#"async fn main() effects { Async, FileSystem, Console } {
  println(await Fs.read_text("data"))
  println((await Fs.write_bytes("made", [0,1,2,3])).is_ok())
  println((await Fs.append_text("data", "x")).is_ok())
  println((await Fs.replace_text("new", "x")).is_ok())
  println((await Fs.create_temp_file("t", "")).is_ok())
  assert (await Fs.write_bytes("long", [1,2,3,4,5])).is_err()
  assert (await Fs.write_text("large", "abcde")).is_err()
  assert (await Fs.replace_text("data", "abcde")).is_err()
  assert (await Fs.write_at("data", 4, [1])).is_err()
}"#,
    );
    let root = dir.path().join("files");
    for bits in 0..8 {
        fs::create_dir(&root).unwrap();
        fs::write(root.join("data"), "abc").unwrap();
        let permissions: Vec<_> = ["read", "create", "modify"]
            .into_iter()
            .enumerate()
            .filter_map(|(i, name)| (bits & (1 << i) != 0).then_some(name))
            .collect();
        let mut policy = json!({"file_limit":4});
        if bits != 0 {
            policy["files"] = json!({"root":"files","allow":permissions,"temp":"tmp"});
        }
        let text = stdout(&mut run(dir.path(), policy));
        let read = if bits & 1 != 0 {
            "Ok(\"abc\")"
        } else {
            "Err(\"permission denied: Fs.read_text\")"
        };
        let both = bits & 6 == 6;
        assert_eq!(
            text.lines().collect::<Vec<_>>().join(" "),
            format!("{read} {} {} {both} {both}", bits & 2 != 0, bits & 4 != 0)
        );
        assert!(!root.join("long").exists() && !root.join("large").exists());
        assert_eq!(
            fs::read_to_string(root.join("data")).unwrap(),
            if bits & 4 != 0 { "abcx" } else { "abc" }
        );
        fs::remove_dir_all(&root).unwrap();
    }
    for name in ["read", "create", "modify"] {
        fs::create_dir(dir.path().join(name)).unwrap();
        fs::write(dir.path().join(name).join("data"), "abc").unwrap();
    }
    let legacy =
        json!({"file_limit":4,"read_root":"read","create_root":"create","modify_root":"modify"});
    assert_eq!(
        stdout(&mut run(dir.path(), legacy))
            .lines()
            .collect::<Vec<_>>(),
        ["Ok(\"abc\")", "true", "true", "false", "false"]
    );
    assert!(dir.path().join("create/made").exists());
    assert_eq!(fs::read(dir.path().join("modify/data")).unwrap(), b"abcx");
    for invalid in [
        json!({"file_limit":0}),
        json!({"file_limit":67108865}),
        json!({"modify_root":"missing"}),
        json!({"files":{"root":"read","allow":["read"]},"create_root":"create"}),
    ] {
        assert_eq!(run(dir.path(), invalid).status().unwrap().code(), Some(2));
    }
}

#[test]
fn windows_concurrent_replacement() {
    use std::{process::Stdio, thread, time::Duration};
    let dir = program(
        r#"import std.bytes
async fn main() -> Result[Unit, String] effects { Async, FileSystem, Console } {
  let role = (await Cli.args()?)[0]
  let a = "ab".repeat(4096)
  let b = "XYZ".repeat(4096)
  await Fs.write_text(role, "")?
  for i in 0..<100000 {
    if (await Fs.exists("start"))? { break }
  }
  assert (await Fs.exists("start"))?
  if role == "reader" {
    for i in 0..<1500 {
      let value = await Fs.read_text("shared")?
      assert value == "initial" || value == a || value == b
    }
  } else {
    let data = bytes.utf8(b)?
    for i in 0..<100 {
      if role == "text1" || role == "text2" {
        await Fs.replace_text("shared", a)?
      } else {
        await Fs.replace_bytes("shared", data)?
      }
    }
  }
  println("ok")
  Ok(())
}"#,
    );
    let files = dir.path().join("files");
    fs::create_dir(&files).unwrap();
    fs::write(files.join("shared"), "initial").unwrap();
    let roles = ["text1", "text2", "bytes1", "bytes2", "reader"];
    fs::write(dir.path().join("policy.json"), files_policy().to_string()).unwrap();
    let children = roles.map(|role| {
        Command::new(dir.path().join("app.exe"))
            .current_dir(dir.path())
            .args(["--policy", "policy.json", role])
            .env("SHIKI_ASYNC_WORKERS", "1")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    });
    for _ in 0..1000 {
        if roles.iter().all(|role| files.join(role).exists()) {
            break;
        }
        thread::sleep(Duration::from_millis(5));
    }
    fs::write(files.join("start"), "").unwrap();
    let outputs = children.map(|child| child.wait_with_output().unwrap());
    for (role, output) in roles.into_iter().zip(outputs) {
        assert!(
            output.status.success() && output.stdout == b"ok\n",
            "{role} {output:?}"
        );
    }
    let value = fs::read_to_string(files.join("shared")).unwrap();
    assert!(value == "ab".repeat(4096) || value == "XYZ".repeat(4096));
    assert_eq!(fs::read_dir(files).unwrap().count(), roles.len() + 2);
}

#[test]
fn windows_rollback_and_read_only_files() {
    use std::os::windows::fs::OpenOptionsExt;
    let dir = program(
        r#"async fn main() -> Result[Unit, String] effects { Async, FileSystem, Console } {
  assert (await Fs.replace_text("locked", "changed")).is_err()
  assert (await Fs.replace_text("readonly", "changed")).is_err()
  await Fs.remove("readonly")?
  await Fs.replace_text("long", "done")?
  assert (await Fs.read_text("alias"))? == "old"
  let a = await Fs.append_writer("log")?
  let b = await Fs.append_writer("log")?
  await Io.write(a, "123")?
  await Io.write(b, "456")?
  await Io.flush(a)?
  assert (await Io.flush(b)).is_err()
  await Io.close(a)?
  assert (await Fs.write_text("tmp", "x")) == Err("file already exists: tmp")
  let t = await Fs.create_temp_file("COM", "")?
  assert t == "tmp/COM11"
  let w = await Fs.create_writer("deferred")?
  defer { let _ = await Io.close(w) }
  await Io.write(w, "done")?
  println("ok")
  Ok(())
}"#,
    );
    let files = dir.path().join("files");
    fs::create_dir(&files).unwrap();
    fs::create_dir_all(files.join("tmp/COM10")).unwrap();
    for entry in ["locked", "readonly", "long", ".shiki-0000000000000001.tmp"] {
        fs::write(files.join(entry), "old").unwrap();
    }
    fs::hard_link(files.join("long"), files.join("alias")).unwrap();
    fs::write(files.join("log"), "").unwrap();
    let file = files.join("readonly");
    let mut permissions = fs::metadata(&file).unwrap().permissions();
    permissions.set_readonly(true);
    fs::set_permissions(file, permissions).unwrap();
    let _guard = fs::OpenOptions::new()
        .read(true)
        .share_mode(3)
        .open(files.join("locked"))
        .unwrap();
    let mut policy = files_policy();
    policy["file_limit"] = json!(4);
    assert_eq!(stdout(&mut run(dir.path(), policy)).trim(), "ok");
    assert_eq!(fs::read(files.join("deferred")).unwrap(), b"done");
    assert_eq!(fs::read(files.join("log")).unwrap(), b"123");
    assert_eq!(fs::read(files.join("locked")).unwrap(), b"old");
    assert_eq!(
        fs::read(files.join(".shiki-0000000000000001.tmp")).unwrap(),
        b"old"
    );
    assert_eq!(
        fs::read_dir(&files)
            .unwrap()
            .filter(|e| e
                .as_ref()
                .unwrap()
                .file_name()
                .to_string_lossy()
                .ends_with(".tmp"))
            .count(),
        1
    );
}

#[test]
fn windows_directory_and_growth_limits() {
    let dir = program(
        r#"async fn main() -> Result[Unit, String] effects { Async, FileSystem, Console } {
  assert (await Fs.list("many"))?.len() == 16384
  await Fs.write_text("many/extra", "")?
  assert (await Fs.list("many")) == Err("directory exceeds 16384 entries")
  assert (await Fs.read_bytes("large")).is_err()
  await Fs.write_at("large", 1, [65])?
  assert (await Fs.write_at("large", 67108865, [65])).is_err()
  assert (await Fs.write_at("large", 67108866, [])).is_err()
  let r = await Fs.open_reader("large")?
  assert (await Fs.read_at(r, 1, 1))? == [65]
  println("ok")
  Ok(())
}"#,
    );
    let files = dir.path().join("files");
    let many = files.join("many");
    fs::create_dir_all(&many).unwrap();
    for i in 0..16384 {
        fs::File::create(many.join(i.to_string())).unwrap();
    }
    fs::File::create(files.join("large"))
        .unwrap()
        .set_len(67108865)
        .unwrap();
    let mut policy = files_policy();
    policy["file_limit"] = json!(67108864);
    assert_eq!(stdout(&mut run(dir.path(), policy)).trim(), "ok");
}

#[test]
fn windows_cleanup_on_unwind() {
    let dir = program(
        r#"async fn main() -> Result[Unit, String] effects { Async, FileSystem, Console } {
  let dir = await Fs.create_temp_dir("run")?
  let file = await Fs.create_writer(dir + "/file")?
  let how = (await Cli.args()?)[0]
  defer { let _ = await Io.close(file) }
  await Io.write(file, "data")?
  if how == "error" { return Err("expected error") }
  if how == "exit" { await Cli.exit(9) }
  assert how != "trap"
  Ok(())
}"#,
    );
    let files = dir.path().join("files");
    fs::create_dir(&files).unwrap();
    for how in ["ok", "exit", "trap", "error"] {
        let output = run(dir.path(), files_policy()).arg(how).output().unwrap();
        if how == "exit" {
            assert_eq!(output.status.code(), Some(9), "{output:?}");
        } else if how != "error" {
            assert_eq!(output.status.success(), how == "ok", "{output:?}");
        }
        assert_eq!(fs::read_dir(files.join("tmp")).unwrap().count(), 0, "{how}");
    }
}

fn files_policy() -> Value {
    json!({"files": {"root": "files", "allow": ["read", "create", "modify"], "temp": "tmp"}})
}

#[test]
fn windows_file_operations_and_lifetimes() {
    let dir = program(
        r#"async fn main() -> Result[Unit, String] effects { Async, FileSystem, Console } {
  await Fs.create_dir("d")?
  await Fs.write_text("d/item", "old\n")?
  assert (await Fs.write_text("d/item", "oops")).is_err()
  let lines = await Fs.lines("d/item")?
  await Fs.replace_text("d/item", "new")?
  assert (await Fs.next(lines))? == Some("old")
  await Fs.close(lines)?
  await Fs.append_text("d/item", "!\n")?
  let r = await Fs.open_reader("d/item")?
  await Fs.write_at("d/item", 1, [69])?
  assert (await Fs.write_at("d/item", 6, [1])).is_err()
  assert (await Fs.write_at("d/item", -1, [])).is_err()
  assert (await Fs.read_at(r, 0, 3))? == [110, 69, 119]
  assert (await Fs.position(r))? == 0
  assert (await Fs.seek(r, "start", 1))? == 1
  await Fs.remove("d/item")?
  await Fs.write_bytes("d/item", [0, 255, 10])?
  assert (await Io.read_line(r))? == Some("Ew!")
  await Io.close(r)?
  await Fs.replace_bytes("d/item", [1, 2])?
  await Fs.write_at("d/item", 2, [3])?
  assert (await Fs.read_bytes("d/item"))? == [1, 2, 3]
  assert (await Fs.metadata("d/item"))?.size == 3
  assert (await Fs.metadata("."))?.kind == "directory"
  await Fs.rename("d/item", "d/item")?
  await Fs.rename("d/item", "d/ITEM")?
  assert (await Fs.list("d"))? == ["ITEM"]
  await Fs.rename("d/ITEM", "out")?
  await Fs.create_dir("empty")?
  await Fs.rename("d", "empty")?
  assert (await Fs.rename("empty", "empty/child")).is_err()
  await Fs.remove("empty")?
  let w = await Fs.create_writer("log")?
  await Io.write(w, "A")?
  await Io.flush(w)?
  await Fs.rename("log", "rotated")?
  await Io.write(w, "B")?
  await Io.close(w)?
  await Io.close(w)?
  let a = await Fs.append_writer("rotated")?
  await Io.write(a, "C")?
  await Io.close(a)?
  assert (await Fs.read_text("rotated"))? == "ABC"
  await Fs.write_text("列.csv", "x,y\n")?
  let csv = await Fs.csv("列.csv", ',', '"')?
  assert (await Fs.next_record(csv))? == Some([Some("x"), Some("y")])
  await Fs.close_records(csv)?
  assert (await Fs.list("."))? == ["out", "rotated", "列.csv"]
  println("ok")
  Ok(())
}"#,
    );
    fs::create_dir(dir.path().join("files")).unwrap();
    assert_eq!(stdout(&mut run(dir.path(), files_policy())).trim(), "ok");
}

#[test]
fn windows_temporary_entries() {
    let dir = program(
        r#"async fn main() -> Result[Unit, String] effects { Async, FileSystem, Console } {
  let d = await Fs.create_temp_dir("d")?
  defer { let _ = await Fs.remove_temp(d) }
  await Fs.write_text(d + "/child", "data")?
  let t = await Fs.create_temp_file("t", ".txt")?
  await Fs.replace_text(t, "text")?
  assert (await Fs.read_text(t))? == "text"
  let a = await Fs.append_writer(t)?
  await Fs.remove_temp(t)?
  assert !(await Fs.exists(t))?
  await Io.close(a)?
  assert (await Fs.remove_temp("tmp")).is_err()
  let other = await Fs.create_temp_file("auto", "")?
  await Fs.replace_bytes(other, [1])?
  println("ok")
  Ok(())
}"#,
    );
    let files = dir.path().join("files");
    let area = files.join("tmp");
    fs::create_dir(&files).unwrap();
    for how in ["native", "manual", "interpreter"] {
        if how == "manual" {
            fs::create_dir(&area).unwrap();
        }
        if how == "interpreter" {
            let result = Command::new(env!("CARGO_BIN_EXE_shiki"))
                .current_dir(dir.path())
                .args(["run", "main.shiki", "--policy", "許可.json"])
                .output()
                .unwrap();
            assert!(result.status.success() && area.is_dir(), "{result:?}");
        }
        assert_eq!(stdout(&mut run(dir.path(), files_policy())).trim(), "ok");
        assert_eq!(fs::read_dir(&area).unwrap().count(), 0, "{how}");
        fs::remove_dir(&area).unwrap();
    }
}

#[test]
fn windows_guest_paths_and_reparse_points() {
    let dir = program(
        r#"async fn main() -> Result[Unit, String] effects { Async, FileSystem, Console } {
  assert (await Fs.exists("link"))?
  assert (await Fs.metadata("link"))?.kind == "symlink"
  assert (await Fs.metadata("link/")).is_err()
  assert (await Fs.list("link")).is_err()
  assert (await Fs.remove("link")).is_err()
  for path in ["..", "../out", "/x", "\\x", "C:x", "D:/x", "\\\\server\\share", "\\\\?\\C:\\x", "\\\\.\\NUL", "a:b", "a::$DATA", "CON", "nul.txt", "COM1", "LPT²", "AUX", "prn", "x.", "x ", "link/new", "link/keep"] {
    assert (await Fs.exists(path)).is_err()
    assert (await Fs.read_text(path)).is_err()
    assert (await Fs.write_text(path, "x")).is_err()
    assert (await Fs.create_dir(path)).is_err()
    assert (await Fs.replace_text(path, "x")).is_err()
    assert (await Fs.write_at(path, 0, [1])).is_err()
    assert (await Fs.append_text(path, "x")).is_err()
    assert (await Fs.create_writer(path)).is_err()
    assert (await Fs.append_writer(path)).is_err()
    assert (await Fs.rename("local", path)).is_err()
    assert (await Fs.rename(path, "local")).is_err()
    assert (await Fs.remove(path)).is_err()
  }
  assert (await Fs.remove(".")).is_err()
  assert (await Fs.rename("local", ".")) == Err("cannot modify the granted root")
  assert (await Fs.create_temp_dir("x")).is_err()
  println("ok")
  Ok(())
}"#,
    );
    let files = dir.path().join("files");
    let outside = dir.path().join("outside");
    fs::create_dir(&files).unwrap();
    fs::create_dir(&outside).unwrap();
    fs::write(files.join("local"), "safe").unwrap();
    fs::write(outside.join("keep"), "safe").unwrap();
    let status = Command::new("cmd")
        .current_dir(dir.path())
        .args(["/d", "/c", "mklink", "/J", "files\\link", "outside"])
        .output()
        .unwrap();
    assert!(status.status.success(), "{status:?}");
    let mut policy = files_policy();
    policy["files"]["temp"] = json!("link");
    for workers in ["1", "4"] {
        assert_eq!(
            stdout(run(dir.path(), policy.clone()).env("SHIKI_ASYNC_WORKERS", workers)).trim(),
            "ok"
        );
    }
    assert_eq!(fs::read_dir(&outside).unwrap().count(), 1);
    assert_eq!(fs::read_dir(&files).unwrap().count(), 2);
    assert_eq!(fs::read(outside.join("keep")).unwrap(), b"safe");
    assert_eq!(fs::read(files.join("local")).unwrap(), b"safe");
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
