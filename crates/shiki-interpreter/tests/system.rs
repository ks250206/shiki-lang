//! ADR 0081: host facts, temporary entries inside the file root, process
//! signals and graceful HTTP shutdown.
use serde_json::{Value, json};
use shiki_interpreter::{Policy, check};
use shiki_syntax::load;
use std::{fs, path::Path};

fn policy(dir: &Path, grant: Value) -> Result<Policy, String> {
    let file = dir.join("policy.json");
    fs::write(&file, grant.to_string()).unwrap();
    Policy::load(file.to_str().unwrap())
}

fn execute(src: &str, policy: &Policy) -> (String, Result<(), String>) {
    let program = load(src, |_, _| Err(std::io::ErrorKind::NotFound.into())).unwrap();
    let mut out = vec![];
    let result = check(&program)
        .unwrap()
        .run_with(&mut out, policy)
        .map_err(|d| d.message);
    (String::from_utf8(out).unwrap(), result)
}

fn run(src: &str, policy: &Policy) -> String {
    let (out, result) = execute(src, policy);
    result.unwrap();
    out
}

fn main_with(effects: &str, body: &str) -> String {
    format!(
        "import std.sys\nasync fn main() effects {{ Async, Console, {effects} }} {{\n{body}\n}}"
    )
}

fn entries(dir: &Path) -> Vec<String> {
    let mut names: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

const FACTS: &str = r#"match await Sys.platform() {
  Ok(p) => {
    println(p.os)
    println(p.arch)
    println(p.family)
    println(p.cpu_count > 0)
    println(sys.is_unix(p) != sys.is_windows(p))
  },
  Err(e) => println(e),
}
println(await Sys.pid())
println(await Sys.cwd())
println(await Sys.home_dir())
println(await Sys.temp_dir())
println((await Sys.hostname()).map(fn(h: String) { h.len() > 0 }))"#;

#[test]
fn every_host_fact_needs_its_own_grant() {
    let dir = tempfile::tempdir().unwrap();
    let src = main_with("Environment", FACTS);
    let denied = run(&src, &policy(dir.path(), json!({})).unwrap());
    for op in [
        "Sys.platform",
        "Sys.pid",
        "Sys.cwd",
        "Sys.home_dir",
        "Sys.temp_dir",
        "Sys.hostname",
    ] {
        assert!(
            denied.contains(&format!("permission denied: {op}")),
            "{denied}"
        );
    }
    // One grant opens exactly one fact.
    let pid_only = run(
        &src,
        &policy(dir.path(), json!({"system": ["pid"]})).unwrap(),
    );
    assert!(pid_only.contains(&format!("Ok({})", std::process::id())));
    assert_eq!(pid_only.matches("permission denied").count(), 5);

    let all = json!({"system": ["platform", "hostname", "pid", "cwd", "home_dir", "temp_dir"]});
    let out = run(&src, &policy(dir.path(), all).unwrap());
    let utf8 = |p: std::path::PathBuf| p.into_os_string().into_string().unwrap();
    let home = match std::env::home_dir().filter(|p| !p.as_os_str().is_empty()) {
        Some(p) => format!("Ok(Some(\"{}\"))", utf8(p)),
        None => "Ok(None)".into(),
    };
    let expected = [
        std::env::consts::OS.to_string(),
        std::env::consts::ARCH.into(),
        std::env::consts::FAMILY.into(),
        "true".into(),
        "true".into(),
        format!("Ok({})", std::process::id()),
        format!("Ok(\"{}\")", utf8(std::env::current_dir().unwrap())),
        home,
        format!("Ok(\"{}\")", utf8(std::env::temp_dir())),
        "Ok(true)".into(),
    ];
    assert_eq!(out, expected.join("\n") + "\n");
}

#[test]
fn policy_lists_reject_unknown_and_duplicate_names() {
    let dir = tempfile::tempdir().unwrap();
    let load = |grant| policy(dir.path(), grant).err().unwrap_or_default();
    let unknown = load(json!({"system": ["platfrom"]}));
    assert!(
        unknown.contains("unknown system fact 'platfrom'; did you mean 'platform'?"),
        "{unknown}"
    );
    assert!(load(json!({"system": ["pid", "pid"]})).contains("duplicate system fact 'pid'"));
    let signal = load(json!({"signals": ["terminat"]}));
    assert!(
        signal.contains("unknown signal 'terminat'; did you mean 'terminate'?"),
        "{signal}"
    );
    assert!(load(json!({"signals": ["hangup", "hangup"]})).contains("duplicate signal 'hangup'"));
    assert!(load(json!({"sytem": []})).contains("did you mean 'system'?"));
    fs::create_dir(dir.path().join("work")).unwrap();
    for bad in ["../outside", "/tmp", "a\\b", "c:d", ""] {
        let message = load(json!({"files": {"root": "work", "allow": ["read"], "temp": bad}}));
        assert!(
            message.contains("files.temp must be a relative path inside files.root"),
            "{bad}: {message}"
        );
    }
    assert!(policy(dir.path(), json!({"system": [], "signals": []})).is_ok());
}

#[test]
fn absolute_host_paths_never_reach_the_file_root() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("work")).unwrap();
    let grant = json!({
        "files": {"root": "work", "allow": ["read", "create", "modify"]},
        "system": ["cwd", "temp_dir", "home_dir"],
    });
    let src = main_with(
        "Environment, FileSystem",
        r#"let cwd = (await Sys.cwd()).unwrap_or("")
let tmp = (await Sys.temp_dir()).unwrap_or("")
println(await Fs.exists(cwd))
println(await Fs.list(tmp))
println(await Fs.write_text(tmp + "/escape.txt", "x"))"#,
    );
    let out = run(&src, &policy(dir.path(), grant).unwrap());
    assert_eq!(
        out.matches("expected a relative path inside the granted directory")
            .count(),
        3,
        "{out}"
    );
    assert!(!std::env::temp_dir().join("escape.txt").exists());
}

fn temp_policy(dir: &Path, temp: &str) -> Policy {
    fs::create_dir_all(dir.join("work")).unwrap();
    policy(
        dir,
        json!({"files": {"root": "work", "allow": ["read", "create", "modify"], "temp": temp}}),
    )
    .unwrap()
}

#[test]
fn temporary_entries_live_in_the_temp_area_and_work_with_fs() {
    let dir = tempfile::tempdir().unwrap();
    let policy = temp_policy(dir.path(), "./scratch/run");
    let src = main_with(
        "FileSystem",
        r#"let d = (await Fs.create_temp_dir("job-")).unwrap_or("")
println(d)
println(await Fs.write_text(d + "/part.txt", "in dir"))
println(await Fs.read_text(d + "/part.txt"))
let f = (await Fs.create_temp_file("data-", ".csv")).unwrap_or("")
println(f)
println(await Fs.read_text(f))
println(await Fs.write_text(f, "x"))
println(await Fs.replace_text(f, "a,b"))
println(await Fs.read_text(f))
println(await sys.create_temp_dir(""))
println(await Fs.list("scratch/run"))"#,
    );
    let out = run(&src, &policy);
    let lines: Vec<_> = out.lines().collect();
    assert_eq!(
        lines[..5],
        [
            "scratch/run/job-1",
            "Ok(())",
            "Ok(\"in dir\")",
            "scratch/run/data-2.csv",
            "Ok(\"\")"
        ]
    );
    // write_text never overwrites; the temporary file already exists.
    assert!(lines[5].starts_with("Err("), "{out}");
    assert_eq!(
        lines[6..],
        [
            "Ok(())",
            "Ok(\"a,b\")",
            "Ok(\"scratch/run/3\")",
            "Ok([\"3\", \"data-2.csv\", \"job-1\"])"
        ]
    );
    // Everything the run created is gone; the area itself stays.
    assert!(entries(&dir.path().join("work/scratch/run")).is_empty());
}

#[cfg(unix)]
#[test]
fn temporary_entries_are_private_and_created_exclusively() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let dir = tempfile::tempdir().unwrap();
    let policy = temp_policy(dir.path(), ".tmp");
    let area = dir.path().join("work/.tmp");
    fs::create_dir(&area).unwrap();
    // Existing entries and symbolic links at a candidate name are skipped,
    // never opened or replaced.
    fs::create_dir(area.join("job-1")).unwrap();
    fs::write(dir.path().join("secret.txt"), "keep").unwrap();
    symlink(dir.path().join("secret.txt"), area.join("job-2")).unwrap();
    let src = main_with(
        "Clock, FileSystem",
        r#"let d = (await Fs.create_temp_dir("job-")).unwrap_or("")
let f = (await Fs.create_temp_file("job-", "")).unwrap_or("")
println(d)
println(f)
println(await Fs.create_temp_dir("a/b"))
println(await Fs.create_temp_file("x", "\n"))
println((await Fs.create_temp_dir("0123456789012345678901234567890123456789012345678901234567890123456789")).is_err())
println(await Fs.write_text("names.txt", d + " " + f))
println(await Task.sleep(400))"#,
    );
    // Observe the modes while the entries exist; the run removes them.
    let watcher = std::thread::spawn({
        let root = dir.path().join("work");
        move || {
            for _ in 0..4000 {
                if let Ok(names) = fs::read_to_string(root.join("names.txt"))
                    && let Some((d, f)) = names.split_once(' ')
                {
                    let mode = |p: &str| fs::metadata(root.join(p)).unwrap().permissions().mode();
                    return (mode(d) & 0o777, mode(f) & 0o777);
                }
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            panic!("entries never appeared");
        }
    });
    let out = run(&src, &policy);
    assert_eq!(watcher.join().unwrap(), (0o700, 0o600));
    let lines: Vec<_> = out.lines().collect();
    assert_eq!(lines[..2], [".tmp/job-3", ".tmp/job-4"]);
    assert!(
        lines[2].starts_with("Err(\"temporary prefix must be"),
        "{out}"
    );
    assert!(
        lines[3].starts_with("Err(\"temporary suffix must be"),
        "{out}"
    );
    assert_eq!(lines[4..], ["true", "Ok(())", "Ok(())"]);
    assert_eq!(
        fs::read_to_string(dir.path().join("secret.txt")).unwrap(),
        "keep"
    );
    // Only the pre-existing entries remain after the run.
    assert_eq!(entries(&area), ["job-1", "job-2"]);

    // An area the host creates is private too.
    let policy = temp_policy(dir.path(), "fresh/nested");
    let out = run(
        &main_with("FileSystem", r#"println(await Fs.create_temp_dir(""))"#),
        &policy,
    );
    assert_eq!(out, "Ok(\"fresh/nested/1\")\n");
    let mode = |p: &str| {
        fs::metadata(dir.path().join("work").join(p))
            .unwrap()
            .permissions()
            .mode()
            & 0o777
    };
    assert_eq!((mode("fresh"), mode("fresh/nested")), (0o700, 0o700));
    assert!(entries(&dir.path().join("work/fresh/nested")).is_empty());
}

#[test]
fn remove_temp_accepts_only_registered_entries_and_removes_trees() {
    let dir = tempfile::tempdir().unwrap();
    let policy = temp_policy(dir.path(), ".tmp");
    fs::write(dir.path().join("work/keep.txt"), "keep").unwrap();
    let src = main_with(
        "FileSystem",
        r#"let d = (await Fs.create_temp_dir("tree-")).unwrap_or("")
println(await Fs.create_dir(d + "/nested"))
println(await Fs.write_text(d + "/nested/deep.txt", "x"))
println(await Fs.remove(d))
println(await Fs.remove_temp("keep.txt"))
println(await Fs.remove_temp("."))
println(await Fs.remove_temp(".tmp"))
println(await Fs.remove_temp("../work"))
println(await Fs.remove_temp(d))
println(await Fs.exists(d))
println((await Fs.remove_temp(d)).is_err())
let f = (await Fs.create_temp_file("gone-", "")).unwrap_or("")
println(await Fs.remove(f))
println(await sys.remove_temp(f))"#,
    );
    let out = run(&src, &policy);
    let lines: Vec<_> = out.lines().collect();
    assert_eq!(lines[0..3], ["Ok(())", "Ok(())", lines[2]]);
    assert!(
        lines[2].starts_with("Err("),
        "Fs.remove stays non-recursive: {out}"
    );
    let unregistered =
        "Err(\"expected a path returned by Fs.create_temp_dir or Fs.create_temp_file\")";
    assert_eq!(lines[3..6], [unregistered; 3]);
    assert!(lines[6].contains("relative path"), "{out}");
    assert_eq!(
        lines[7..],
        ["Ok(())", "Ok(false)", "true", "Ok(())", "Ok(())"]
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("work/keep.txt")).unwrap(),
        "keep"
    );
}

#[cfg(unix)]
#[test]
fn removing_a_temporary_tree_does_not_follow_links() {
    use std::os::unix::fs::symlink;
    let dir = tempfile::tempdir().unwrap();
    let policy = temp_policy(dir.path(), ".tmp");
    let target = dir.path().join("work/data");
    fs::create_dir(&target).unwrap();
    fs::write(target.join("precious.txt"), "keep").unwrap();
    let src = main_with(
        "Clock, FileSystem",
        r#"let d = (await Fs.create_temp_dir("t")).unwrap_or("")
println(await Fs.write_text("name.txt", d))
println(await Task.sleep(300))
println(await Fs.remove_temp(d))"#,
    );
    // Plant a link to a directory outside the temporary area while the run
    // holds the temporary directory.
    let planter = std::thread::spawn({
        let root = dir.path().join("work");
        let target = target.clone();
        move || {
            for _ in 0..5000 {
                if let Ok(name) = fs::read_to_string(root.join("name.txt")) {
                    symlink(&target, root.join(name).join("link")).unwrap();
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            panic!("temporary directory never appeared");
        }
    });
    assert_eq!(run(&src, &policy), "Ok(())\nOk(())\nOk(())\n");
    planter.join().unwrap();
    assert!(!dir.path().join("work/.tmp/t1").exists());
    assert_eq!(
        fs::read_to_string(target.join("precious.txt")).unwrap(),
        "keep"
    );
}

#[test]
fn defer_and_the_end_of_main_clean_up_even_after_failures() {
    let dir = tempfile::tempdir().unwrap();
    let policy = temp_policy(dir.path(), ".tmp");
    let area = dir.path().join("work/.tmp");
    let src = r#"import std.sys
async fn scoped() -> Result[Unit, String] effects { Async, Console, FileSystem } {
  let d = (await Fs.create_temp_dir("scoped-"))?
  defer { println(await Fs.remove_temp(d)) }
  println(await Fs.exists(d))
  Ok(())
}
async fn work(d: String) -> Result[Int, String] effects { Async, FileSystem } {
  (await Fs.write_text(d + "/x.txt", "x"))?
  Err("body failed")
}
async fn main() effects { Async, Console, FileSystem } {
  println(await scoped())
  println(await sys.with_temp_dir("body-", work))
  println(await Fs.list(".tmp"))
  let left = (await Fs.create_temp_dir("left-")).unwrap_or("")
  println(left)
  assert left == ""
}"#;
    let (out, result) = execute(src, &policy);
    assert_eq!(
        out,
        "Ok(true)\nOk(())\nOk(())\nErr(\"body failed\")\nOk([])\n.tmp/left-3\n"
    );
    assert!(result.is_err(), "the failed assertion ends main");
    assert!(entries(&area).is_empty(), "{:?}", entries(&area));
}

#[test]
fn temporary_entries_need_the_temp_area_and_both_permissions() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("work")).unwrap();
    let src = main_with(
        "FileSystem",
        r#"println(await Fs.create_temp_dir("x"))
println(await Fs.create_temp_file("x", ""))
println(await Fs.remove_temp("x1"))"#,
    );
    let denied = |grant| {
        let out = run(&src, &policy(dir.path(), grant).unwrap());
        assert_eq!(
            out,
            "Err(\"permission denied: Fs.create_temp_dir\")\n\
             Err(\"permission denied: Fs.create_temp_file\")\n\
             Err(\"permission denied: Fs.remove_temp\")\n"
        );
    };
    denied(json!({"files": {"root": "work", "allow": ["read", "create", "modify"]}}));
    denied(json!({"files": {"root": "work", "allow": ["read", "create"], "temp": "t"}}));
    denied(json!({"create_root": "work", "modify_root": "work", "read_root": "work"}));
    denied(json!({}));
    let modify_only = run(
        &src,
        &policy(
            dir.path(),
            json!({"files": {"root": "work", "allow": ["modify"], "temp": "t"}}),
        )
        .unwrap(),
    );
    assert!(modify_only.starts_with("Err(\"permission denied: Fs.create_temp_dir\")"));
    assert!(!dir.path().join("work/t").exists());
}

#[test]
fn signal_operations_are_denied_without_a_grant() {
    let src = main_with(
        "Process",
        "println(await Signal.listen())\nprintln(await Signal.next())\nprintln(await sys.wait_for_shutdown())",
    );
    assert_eq!(
        run(&src, &Policy::default()),
        "Err(\"permission denied: Signal.listen\")\nErr(\"permission denied: Signal.next\")\n\
         Err(\"permission denied: Signal.next\")\n"
    );
}

#[test]
fn exit_status_follows_the_shell_convention() {
    let src = r#"import std.sys
fn main() effects { Console } {
  println([sys.exit_status("interrupt"), sys.exit_status("terminate"), sys.exit_status("hangup"), sys.exit_status("other")])
  println(sys.signal_number("terminate"))
}"#;
    assert_eq!(
        run(src, &Policy::default()),
        "[130, 143, 129, 1]\nSome(15)\n"
    );
}

#[cfg(not(unix))]
#[test]
fn signals_fail_closed_where_the_os_has_none() {
    let src = main_with("Process", "println(await Signal.listen())");
    let dir = tempfile::tempdir().unwrap();
    let policy = policy(dir.path(), json!({"signals": ["interrupt"]})).unwrap();
    assert_eq!(
        run(&src, &policy),
        "Err(\"signal handling is not supported on this platform\")\n"
    );
}

fn address() -> String {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .to_string()
}

fn http_get(addr: &str, path: &str) -> String {
    use std::io::{Read, Write};
    let mut stream = std::net::TcpStream::connect(addr).unwrap();
    stream
        .set_read_timeout(Some(std::time::Duration::from_secs(30)))
        .unwrap();
    write!(
        stream,
        "GET {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n"
    )
    .unwrap();
    let mut reply = String::new();
    let _ = stream.read_to_string(&mut reply);
    reply
}

fn wait_for_listener(addr: &str) {
    for _ in 0..500 {
        if std::net::TcpStream::connect(addr).is_ok() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("server did not start");
}

#[test]
fn shutdown_lets_running_handlers_answer_and_refuses_new_connections() {
    let addr = address();
    let src = r#"
import std.http
import std.web

async fn slow(req: http.Request) -> Result[http.Response, String] effects { Async, Clock, Console } {
  println("started")
  defer { println("finished") }
  (await Task.sleep(400))?
  http.text(200, "done")
}
async fn stop_after(server: HttpServer) -> Result[Unit, String] effects { Async, Network, Clock } {
  (await Task.sleep(600))?
  (await Http.shutdown(server))?
  await Http.shutdown(server)
}
async fn main() -> Result[Unit, String] effects { Async, Network, Clock, Console } {
  let server = (await Http.listen("ADDR"))?
  let opts = web.ServeOptions { count: 0, limit: 4 }
  let results = (await Task.timeout(8000, Task.join(web.serve_concurrent(server, slow, opts), stop_after(server))))?
  println(results)
  (await Http.close(server))?
  await Http.close(server)
}"#
    .replace("ADDR", &addr);
    let policy: Policy = serde_json::from_value(json!({"listen": [addr]})).unwrap();
    let client = std::thread::spawn({
        let addr = addr.clone();
        move || {
            wait_for_listener(&addr);
            // Arrives before the shutdown and is still being handled after it.
            std::thread::sleep(std::time::Duration::from_millis(350));
            let reply = http_get(&addr, "/slow");
            std::thread::sleep(std::time::Duration::from_millis(500));
            let refused = std::net::TcpStream::connect(&addr).is_err();
            (reply, refused)
        }
    });
    let out = run(&src, &policy);
    let (reply, refused) = client.join().unwrap();
    assert!(reply.starts_with("HTTP/1.1 200"), "{reply}");
    assert!(reply.ends_with("done"), "{reply}");
    assert!(refused, "the listener is closed after shutdown");
    assert_eq!(
        out,
        "started\nfinished\n[Err(\"HTTP server closed\"), Ok(())]\n"
    );
}

/// Signals are process-wide. Every test that raises or waits for one holds
/// this lock, installs the handlers first and consumes each signal before
/// raising the same kind again (a second undelivered one ends the process by
/// design).
#[cfg(unix)]
static SIGNALS: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(unix)]
fn send(signum: i32) {
    unsafe extern "C" {
        fn raise(signum: std::ffi::c_int) -> std::ffi::c_int;
    }
    assert_eq!(unsafe { raise(signum) }, 0);
}

/// Take the signal lock with every handler installed and nothing pending.
#[cfg(unix)]
fn signals_ready(dir: &Path) -> (std::sync::MutexGuard<'static, ()>, Policy) {
    let guard = SIGNALS.lock().unwrap_or_else(|e| e.into_inner());
    let all = policy(
        dir,
        json!({"signals": ["interrupt", "terminate", "hangup"]}),
    )
    .unwrap();
    assert_eq!(
        run(
            &main_with("Clock, Process", "println(await Signal.listen())"),
            &all
        ),
        "Ok(())\n"
    );
    (guard, all)
}

#[cfg(unix)]
#[test]
fn granted_signals_are_queued_ordered_and_cancellable() {
    use std::{thread, time::Duration};
    let dir = tempfile::tempdir().unwrap();
    let (_lock, all) = signals_ready(dir.path());
    let only_interrupt = policy(dir.path(), json!({"signals": ["interrupt"]})).unwrap();
    let wait = |body: &str, policy: &Policy| run(&main_with("Clock, Process", body), policy);

    // Install the handlers; nothing is pending yet.
    assert_eq!(
        wait(
            "println(await Signal.listen())\nprintln(await Signal.listen())\nprintln(await Task.timeout(30, Signal.next()))",
            &all
        ),
        "Ok(())\nOk(())\nErr(\"timeout\")\n"
    );
    // Signals that arrive while nobody waits are kept, and several pending
    // kinds come out as terminate, interrupt, hangup.
    send(1);
    send(2);
    send(15);
    assert_eq!(
        wait(
            "println(await Signal.next())\nprintln(await Signal.next())\nprintln(await sys.next_signal())",
            &all
        ),
        "Ok(\"terminate\")\nOk(\"interrupt\")\nOk(\"hangup\")\n"
    );
    // A program only sees the kinds its policy grants.
    send(15);
    assert_eq!(
        wait(
            "println(await Task.timeout(50, Signal.next()))",
            &only_interrupt
        ),
        "Err(\"timeout\")\n"
    );
    assert_eq!(
        wait("println(await Signal.next())", &all),
        "Ok(\"terminate\")\n"
    );
    // A waiting task wakes up; wait_for_shutdown skips hangup.
    let sender = thread::spawn(move || {
        thread::sleep(Duration::from_millis(150));
        send(1);
        thread::sleep(Duration::from_millis(100));
        send(2);
    });
    assert_eq!(
        wait("println(await sys.wait_for_shutdown())", &all),
        "Ok(\"interrupt\")\n"
    );
    sender.join().unwrap();
    // Task.select cancels the wait as soon as the other task finishes.
    let started = std::time::Instant::now();
    assert_eq!(
        run(
            r#"async fn quick() -> Result[String, String] effects { Async, Clock } {
  (await Task.sleep(20))?
  Ok("slept")
}
async fn main() effects { Async, Console, Clock, Process } {
  println(await Task.select(quick(), Signal.next()))
}"#,
            &all
        ),
        "(0, Ok(\"slept\"))\n"
    );
    assert!(started.elapsed() < Duration::from_secs(2));

    // Graceful HTTP shutdown on SIGTERM.
    let addr = address();
    let server_policy: Policy =
        serde_json::from_value(json!({"listen": [addr], "signals": ["interrupt", "terminate"]}))
            .unwrap();
    let src = r#"
import std.http
import std.web

async fn slow(req: http.Request) -> Result[http.Response, String] effects { Async, Clock } {
  (await Task.sleep(500))?
  http.text(200, "done " + req.path)
}
async fn main() -> Result[Unit, String] effects { Async, Clock, Console, Network, Process } {
  let server = (await Http.listen("ADDR"))?
  println(await web.serve_until_signal(server, slow, web.serve_options(), 5000))
  Ok(())
}"#
    .replace("ADDR", &addr);
    let client = thread::spawn({
        let addr = addr.clone();
        move || {
            wait_for_listener(&addr);
            let request = thread::spawn({
                let addr = addr.clone();
                move || http_get(&addr, "/late")
            });
            thread::sleep(Duration::from_millis(200));
            send(15);
            request.join().unwrap()
        }
    });
    let out = run(&src, &server_policy);
    let reply = client.join().unwrap();
    assert!(reply.ends_with("done /late"), "{reply}");
    assert_eq!(out, "Ok(Some(\"terminate\"))\n");
}

/// The first request that reaches a fresh server, sent once it accepts.
fn request_when_ready(addr: &str, path: &str) -> std::thread::JoinHandle<String> {
    let (addr, path) = (addr.to_owned(), path.to_owned());
    std::thread::spawn(move || {
        wait_for_listener(&addr);
        http_get(&addr, &path)
    })
}

// A Task.timeout or a lost Task.select that ends a wait must not swallow a
// signal: the next Signal.next still returns it (review P1#2).
#[cfg(unix)]
#[test]
fn a_cancelled_signal_wait_leaves_the_signal_queued() {
    use std::{thread, time::Duration};
    let dir = tempfile::tempdir().unwrap();
    let (_lock, all) = signals_ready(dir.path());
    // Many 1 ms waits; the signal arrives while one of them is pending.
    let timeouts = r#"async fn main() effects { Async, Console, Clock, Process } {
  let mut got = "none"
  let mut i = 0
  while i < 300 && got == "none" {
    match await Task.timeout(1, Signal.next()) {
      Ok(Ok(name)) => { got = name },
      _ => (),
    }
    i += 1
  }
  println(got)
  println(await Task.timeout(30, Signal.next()))
}"#;
    let sender = thread::spawn(|| {
        thread::sleep(Duration::from_millis(150));
        send(15);
    });
    assert_eq!(run(timeouts, &all), "terminate\nErr(\"timeout\")\n");
    sender.join().unwrap();
    // The losing branch of Task.select does not take the signal either.
    let selects = r#"async fn nap() -> Result[String, String] effects { Async, Clock } {
  (await Task.sleep(1))?
  Ok("nap")
}
async fn main() effects { Async, Console, Clock, Process } {
  let mut got = "none"
  let mut i = 0
  while i < 300 && got == "none" {
    let (_, result) = await Task.select(nap(), Signal.next())
    match result {
      Ok(name) => if name != "nap" { got = name },
      Err(_) => (),
    }
    i += 1
  }
  println(got)
  println(await Task.timeout(30, Signal.next()))
}"#;
    let sender = thread::spawn(|| {
        thread::sleep(Duration::from_millis(150));
        send(2);
    });
    assert_eq!(run(selects, &all), "interrupt\nErr(\"timeout\")\n");
    sender.join().unwrap();
}

const SERVE: &str = r#"
import std.http
import std.web

async fn handle(req: http.Request) -> Result[http.Response, String] effects { Async, Clock } {
  if req.path == "/fail" { return Err("failed handler") }
  if req.path == "/long" {
    (await Task.sleep(10000))?
    (await Task.sleep(400))?
  }
  http.text(200, "done " + req.path)
}
async fn main() -> Result[Unit, String] effects { Async, Clock, Console, Network, Process } {
  let server = (await Http.listen("ADDR"))?
  println(await web.serve_until_signal(server, handle, web.serve_options(), GRACE))
  Ok(())
}"#;

fn serve_source(addr: &str, grace: u32) -> String {
    SERVE
        .replace("ADDR", addr)
        .replace("GRACE", &grace.to_string())
}

// A handler failure is reported after a graceful stop instead of being
// mistaken for the end of the server (review P1#5), and an idle server
// stops cleanly even without a grace period (review P2#6).
#[cfg(unix)]
#[test]
fn graceful_stops_keep_handler_failures_and_need_no_grace_when_idle() {
    use std::{thread, time::Duration};
    let dir = tempfile::tempdir().unwrap();
    let (_lock, _) = signals_ready(dir.path());
    let addr = address();
    let policy: Policy =
        serde_json::from_value(json!({"listen": [addr], "signals": ["interrupt", "terminate"]}))
            .unwrap();
    let failed = request_when_ready(&addr, "/fail");
    let sender = thread::spawn({
        let failed = failed;
        move || {
            let reply = failed.join().unwrap();
            send(15);
            reply
        }
    });
    let out = run(&serve_source(&addr, 5000), &policy);
    assert!(sender.join().unwrap().starts_with("HTTP/1.1 500"));
    assert_eq!(out, "Err(\"failed handler\")\n");
    for _ in 0..5 {
        let addr = address();
        let policy: Policy = serde_json::from_value(
            json!({"listen": [addr], "signals": ["interrupt", "terminate"]}),
        )
        .unwrap();
        let sender = thread::spawn({
            let addr = addr.clone();
            move || {
                wait_for_listener(&addr);
                thread::sleep(Duration::from_millis(20));
                send(2);
            }
        });
        assert_eq!(
            run(&serve_source(&addr, 0), &policy),
            "Ok(Some(\"interrupt\"))\n"
        );
        sender.join().unwrap();
    }
}

// Grace periods longer than ten seconds hold: neither the grace wait nor a
// handler's Task.sleep(10000) hits an implicit ten-second deadline (review
// P1#1). Takes about 10.5 s.
#[cfg(unix)]
#[test]
fn grace_periods_longer_than_ten_seconds_let_long_handlers_finish() {
    use std::{thread, time::Duration};
    let dir = tempfile::tempdir().unwrap();
    let (_lock, _) = signals_ready(dir.path());
    let addr = address();
    let policy: Policy = serde_json::from_value(json!({
        "listen": [addr],
        "signals": ["interrupt", "terminate"],
        "timeout_ms": 30000
    }))
    .unwrap();
    let long = request_when_ready(&addr, "/long");
    let sender = thread::spawn(|| {
        thread::sleep(Duration::from_millis(500));
        send(15);
    });
    let started = std::time::Instant::now();
    let out = run(&serve_source(&addr, 15000), &policy);
    sender.join().unwrap();
    let reply = long.join().unwrap();
    assert!(reply.starts_with("HTTP/1.1 200"), "{reply}");
    assert!(reply.ends_with("done /long"), "{reply}");
    assert_eq!(out, "Ok(Some(\"terminate\"))\n");
    assert!(started.elapsed() >= Duration::from_millis(10400));
}

// Invalid arguments, a denied signal grant and cancellation of the caller
// all close the server, so its address can be bound again at once (review
// P1#3).
#[cfg(unix)]
#[test]
fn serve_until_signal_closes_the_server_on_every_early_return() {
    // The cancelled call waits for signals while it runs.
    let dir = tempfile::tempdir().unwrap();
    let (_lock, _) = signals_ready(dir.path());
    let src = r#"
import std.http
import std.web

async fn hello(req: http.Request) -> Result[http.Response, String] effects { Async } {
  http.text(200, "hello")
}
async fn rebind() -> String effects { Async, Network } {
  match await Http.listen("ADDR") {
    Ok(server) => {
      let closed = await Http.close(server)
      "rebound"
    },
    Err(e) => e,
  }
}
async fn main() -> Result[Unit, String] effects { Async, Clock, Console, Network, Process } {
  let a = (await Http.listen("ADDR"))?
  println(await web.serve_until_signal(a, hello, web.serve_options(), -1))
  println(await rebind())
  let b = (await Http.listen("ADDR"))?
  println(await web.serve_until_signal(b, hello, web.ServeOptions { count: -1, limit: 1 }, 10))
  println(await rebind())
  let c = (await Http.listen("ADDR"))?
  println(await Task.timeout(200, web.serve_until_signal(c, hello, web.serve_options(), 10)))
  println(await rebind())
  Ok(())
}"#;
    let addr = address();
    let granted: Policy =
        serde_json::from_value(json!({"listen": [addr], "signals": ["interrupt", "terminate"]}))
            .unwrap();
    assert_eq!(
        run(&src.replace("ADDR", &addr), &granted),
        "Err(\"grace_ms must be in 0..600000\")\nrebound\n\
         Err(\"invalid serve options: count must be >= 0 and limit in 1..32\")\nrebound\n\
         Err(\"timeout\")\nrebound\n"
    );
    let denied = r#"
import std.http
import std.web

async fn hello(req: http.Request) -> Result[http.Response, String] effects { Async } {
  http.text(200, "hello")
}
async fn main() -> Result[Unit, String] effects { Async, Clock, Console, Network, Process } {
  let a = (await Http.listen("ADDR"))?
  println(await web.serve_until_signal(a, hello, web.serve_options(), 10))
  let b = (await Http.listen("ADDR"))?
  (await Http.close(b))?
  println("rebound")
  Ok(())
}"#;
    let addr = address();
    let listen_only: Policy = serde_json::from_value(json!({"listen": [addr]})).unwrap();
    assert_eq!(
        run(&denied.replace("ADDR", &addr), &listen_only),
        "Err(\"permission denied: Signal.listen\")\nrebound\n"
    );
}

// Http.shutdown returns after the listening socket is closed, and Http.drain
// reports when every connection has ended and every request is answered
// (review P2#6).
#[test]
fn shutdown_frees_the_address_and_drain_reports_unanswered_requests() {
    let addr = address();
    let src = r#"
import std.http
import std.web

async fn rebind() -> Result[Unit, String] effects { Async, Network } {
  let mut i = 0
  while i < 20 {
    let first = (await Http.listen("ADDR"))?
    (await Http.shutdown(first))?
    let second = (await Http.listen("ADDR"))?
    (await Http.close(second))?
    (await Http.close(first))?
    i += 1
  }
  Ok(())
}
async fn next(server: HttpServer) -> Result[web.Incoming, String] effects { Async, Network } {
  loop {
    match (await web.accept(server))? {
      Some(item) => return Ok(item),
      None => (),
    }
  }
}
async fn main() -> Result[Unit, String] effects { Async, Clock, Console, Network } {
  println(await rebind())
  let server = (await Http.listen("ADDR"))?
  println(await Http.drain(server, 0))
  let item = (await next(server))?
  (await Http.shutdown(server))?
  println(await Http.drain(server, 50))
  println(await Http.drain(server, 10001))
  (await web.respond(item, (http.text(200, "late"))?))?
  println(await Http.drain(server, 5000))
  await Http.close(server)
}"#
    .replace("ADDR", &addr);
    let policy: Policy = serde_json::from_value(json!({"listen": [addr]})).unwrap();
    let reply = {
        let request = std::thread::spawn({
            let addr = addr.clone();
            move || {
                // The rebinding loop runs first; wait for the last listener.
                std::thread::sleep(std::time::Duration::from_millis(300));
                wait_for_listener(&addr);
                http_get(&addr, "/held")
            }
        });
        let out = run(&src, &policy);
        assert_eq!(
            out,
            "Ok(())\nErr(\"HTTP server is still accepting; call Http.shutdown first\")\n\
             Ok(false)\nErr(\"duration exceeds 10 seconds\")\nOk(true)\n"
        );
        request.join().unwrap()
    };
    assert!(reply.ends_with("late"), "{reply}");
}

// Runs that share one policy keep separate temporary entries: one run
// finishing never removes what another is still using (review P1#4).
#[test]
fn concurrent_runs_sharing_a_policy_keep_their_own_temporaries() {
    let dir = tempfile::tempdir().unwrap();
    let policy = temp_policy(dir.path(), "tmp");
    let waiting = r#"async fn main() -> Result[Unit, String] effects { Async, Clock, Console, FileSystem } {
  let d = (await Fs.create_temp_dir("a-"))?
  (await Fs.write_text(d + "/keep.txt", "still here"))?
  let f = (await Fs.create_temp_file("a-", ".txt"))?
  let mut i = 0
  while !(await Fs.exists("b-done"))? && i < 1000 {
    (await Task.sleep(10))?
    i += 1
  }
  println(await Fs.read_text(d + "/keep.txt"))
  println(await Fs.exists(f))
  println(await Fs.remove_temp(d))
  Ok(())
}"#;
    let quick = r#"async fn main() -> Result[Unit, String] effects { Async, Console, FileSystem } {
  let d = (await Fs.create_temp_dir("b-"))?
  (await Fs.write_text(d + "/x.txt", "b"))?
  println(await Fs.remove_temp("tmp/a-1"))
  Ok(())
}"#;
    let tmp = dir.path().join("work/tmp");
    std::thread::scope(|scope| {
        let a = scope.spawn(|| run(waiting, &policy));
        for _ in 0..500 {
            if tmp.join("a-1/keep.txt").exists() && tmp.join("a-2.txt").exists() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(tmp.join("a-2.txt").exists(), "run A did not start");
        // Run B cannot remove A's entries, and finishing B leaves them alone.
        assert_eq!(
            run(quick, &policy),
            "Err(\"expected a path returned by Fs.create_temp_dir or Fs.create_temp_file\")\n"
        );
        assert!(!tmp.join("b-3").exists());
        assert!(tmp.join("a-1/keep.txt").exists());
        fs::write(dir.path().join("work/b-done"), "").unwrap();
        assert_eq!(a.join().unwrap(), "Ok(\"still here\")\nOk(true)\nOk(())\n");
    });
    assert!(entries(&tmp).is_empty());
}
