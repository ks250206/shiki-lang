//! ADR 0326. Exercise the CLI boundary, including the embedded frontend's
//! handoff and the host checker used by the extended test runner.
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

fn cli(file: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_shiki"))
        .args(args)
        .arg(file)
        .output()
        .unwrap()
}

fn success(file: &Path, args: &[&str]) -> String {
    let out = cli(file, args);
    assert!(
        out.status.success(),
        "{args:?} {}: {}",
        file.display(),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

fn across_targets(file: &Path, expected: &str) {
    on_targets(file, expected, &["interpreter", "native", "js", "wasm"]);
}

fn on_targets(file: &Path, expected: &str, targets: &[&str]) {
    success(file, &["check"]);
    for target in targets {
        assert_eq!(
            success(file, &["run", "--target", target]),
            expected,
            "{target}"
        );
    }
}

fn run_source_across_targets(source: &str, expected: &str) {
    let d = tempfile::tempdir().unwrap();
    let file = d.path().join("main.shiki");
    fs::write(&file, source).unwrap();
    across_targets(&file, expected);
}

#[test]
fn fair_select_notifications_lag_and_cancellation() {
    across_targets(
        Path::new("tests/fixtures/sync-445.shiki"),
        include_str!("fixtures/sync-445.stdout"),
    );
}

/// Capacity 0 (ADR 0181). `selfhost_sync.rs` runs the same program on the
/// executor of Native AOT builds.
#[test]
fn rendezvous_channels() {
    on_targets(
        Path::new("tests/fixtures/rendezvous.shiki"),
        include_str!("fixtures/rendezvous.stdout"),
        &["interpreter", "native", "js"],
    );
}

/// Both tasks wait in vain at the same time. The receiver goes on and looks
/// for the message of the sender: it is delivered, or the sender reports the
/// deadlock, never both.
#[test]
fn a_deadlock_and_a_transfer_exclude_each_other() {
    let d = tempfile::tempdir().unwrap();
    let file = d.path().join("main.shiki");
    let source = r#"async fn search(empty: Channel[Int], c: Channel[Int]) -> Result[Option[Int], String] effects { Async } {
  let _ = await Channel.recv(empty)
  await Channel.try_recv(c)
}
async fn main() -> Result[Unit, String] effects { Async, Console } {
  let empty = (await Channel.new[Int](0))?
  let c = (await Channel.new[Int](0))?
  for i in 0..<8 {
    println(await Task.zip(search(empty, c), Channel.send(c, i)))
  }
  println(await Channel.try_recv(c))
  Ok(())
}"#;
    fs::write(&file, source).unwrap();
    for target in ["interpreter", "native", "js"] {
        let output = success(&file, &["run", "--target", target]);
        let lines: Vec<_> = output.lines().collect();
        assert_eq!((lines.len(), lines[8]), (9, "Ok(None)"), "{target}");
        for (i, line) in lines[..8].iter().enumerate() {
            let sent = format!("(Ok(Some({i})), Ok(()))");
            let failed =
                r#"(Ok(None), Err("deadlock: every task is waiting on a channel or lock"))"#;
            assert!(*line == sent || *line == failed, "{target}: {line}");
        }
    }
}

#[test]
fn finite_machine() {
    let file = Path::new("tests/fixtures/sync-445-core.shiki");
    let expected = include_str!("fixtures/sync-445-core.stdout");
    assert_eq!(success(file, &["run", "--pipeline", "core"]), expected);
    assert_eq!(success(file, &["run", "--target", "wasm-gc"]), expected);
}

#[test]
fn affine_payloads_move_only_through_channels() {
    let d = tempfile::tempdir().unwrap();
    let file = d.path().join("main.shiki");
    let source = r#"affine struct Unique { n: Int }
async fn main() -> Result[Unit, String] effects { Async, Console } {
  let c = (await Channel.new[Unique](1))?
  let v = Unique { n: 7 }
  println(await Channel.try_send(c, v))
  match (await Channel.try_recv(c))? {
    Some(item) => println(item.n),
    None => println(0),
  }
  Ok(())
}"#;
    fs::write(&file, source).unwrap();
    assert_eq!(success(&file, &["run"]), "Ok(true)\n7\n");
    for (operation, code) in [
        ("Watch.new(v)", "SHK-T007"),
        ("Broadcast.new[Unique](2)", "SHK-T007"),
        ("Channel.try_send(c, v)", "SHK-T013"),
    ] {
        fs::write(
            &file,
            source.replace(
                "  println(await Channel",
                &format!("  let _ = await {operation}\n  println(await Channel"),
            ),
        )
        .unwrap();
        let out = cli(&file, &["check"]);
        let message = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success() && message.contains(code),
            "{operation}: {message}"
        );
    }
}

#[test]
fn test_runner_and_deadlock() {
    let d = tempfile::tempdir().unwrap();
    let file = d.path().join("cases.shiki");
    fs::write(
        &file,
        r#"@test
async fn notifications() effects { Async } {
  let w = (await Watch.new(1)).unwrap()
  assert (await Watch.get(w)).unwrap() == 1
  let b = (await Broadcast.new[Int](1)).unwrap()
  let r = (await Broadcast.subscribe(b)).unwrap()
  assert (await Broadcast.try_recv(r)).unwrap() == None
}
"#,
    )
    .unwrap();
    success(&file, &["test"]);
    fs::write(
        &file,
        r#"async fn main() effects { Async, Console } {
  let w = (await Watch.new(1)).unwrap()
  println(await Watch.changed(w, 0))
  let b = (await Broadcast.new[Int](1)).unwrap()
  let r = (await Broadcast.subscribe(b)).unwrap()
  println(await Broadcast.recv(r))
}
"#,
    )
    .unwrap();
    assert_eq!(
        success(&file, &["run"]),
        "Err(\"deadlock: every task is waiting on a channel or lock\")\n".repeat(2)
    );
}

#[test]
fn subscriptions_are_opaque_and_not_equatable() {
    let d = tempfile::tempdir().unwrap();
    let file = d.path().join("main.shiki");
    let reject = |expr: &str, diagnostic: &str| {
        fs::write(
            &file,
            format!(
                r#"struct Holder {{ w: Watch[Int] }}
async fn main() -> Result[Unit, String] effects {{ Async }} {{
  let w = (await Watch.new(1))?
  let b = (await Broadcast.new[Int](1))?
  let r = (await Broadcast.subscribe(b))?
  let _ = {expr}
  Ok(())
}}"#
            ),
        )
        .unwrap();
        let out = cli(&file, &["check"]);
        let message = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success() && message.contains(diagnostic),
            "{expr}: {message}"
        );
    };
    for value in ["w", "b", "r", "Holder { w }"] {
        for op in ["==", "!="] {
            reject(&format!("{value} {op} {value}"), "SHK-T001");
        }
    }
    for (ty, var) in [
        ("Watch", "w"),
        ("Broadcast", "b"),
        ("BroadcastReceiver", "r"),
    ] {
        reject(&format!("{ty} {{ token: 0 }}"), "SHK-N001");
        reject(&format!("{var}.token"), "SHK-N001");
        reject(&format!("{ty} {{ ..{var} }}"), "SHK-N004");
    }
}

#[test]
fn subscriptions_can_be_copied_shared_and_captured_by_tasks() {
    run_source_across_targets(
        r#"async fn read(w: Watch[Int], b: Broadcast[Int], r: BroadcastReceiver[Int], n: Int) -> Result[Int, String] effects { Async } {
  let value = (await Watch.get(w))? + n
  (await Broadcast.send(b, value))?
  match (await Broadcast.recv(r))? {
    Item(x) => Ok(x),
    _ => Err("missing message"),
  }
}
async fn main() -> Result[Unit, String] effects { Async, Console } {
  let w = (await Watch.new(7))?
  let b = (await Broadcast.new[Int](1))?
  let r = (await Broadcast.subscribe(b))?
  let ch = (await Channel.new[Watch[Int]](1))?
  (await Channel.send(ch, w))?
  let copy = (await Channel.recv(ch))?.unwrap()
  println((await Watch.get(copy))?)
  let _ = (await Watch.new(w))?
  let _ = (await Watch.new(b))?
  let _ = (await Watch.new(r))?
  println(await Task.all([1], 1, fn(i) { read(w, b, r, i) }))
  println(await Broadcast.try_recv(r))
  Ok(())
}
"#,
        "7\n[Ok(8)]\nOk(None)\n",
    );
}

#[test]
fn once_initialization_edges_across_targets() {
    run_source_across_targets(
        include_str!("fixtures/native_sync/once.shiki"),
        r#"init start
init done
[Ok(100), Ok(100), Ok(100), Ok(100), Ok(100), Ok(100), Ok(100), Ok(100)]
Ok(1)
(Err("first"), Ok(42))
Ok(2)
cancel first
cancel retry
(Err("timeout"), Ok(77))
Ok(2)
(Ok(41), Err("timeout"))
Ok(41)
Ok(1)
(1, Ok(9))
Ok(600)
Ok(105)
Ok(105)
Ok(1)
65535
Err("message exceeds 64 KiB")
Ok("ok")
Ok(2)
Ok(11)
Ok(11)
Ok(1)
Ok(22)
Ok(22)
Ok(1)
Ok(8)
Ok(8)
Ok(1)
Ok(1)
(0, Err("once: re-entrant initialization"))
Err("once: re-entrant initialization")
Ok(88)
(Err("deadlock: every task is waiting on a channel or lock"), Err("deadlock: every task is waiting on a channel or lock"))
Err("once: re-entrant initialization")
Ok(88)
"#,
    );
}

#[test]
fn affine_channel_operations_in_methods() {
    run_source_across_targets(
        r#"affine struct Unique { n: Int }
struct Worker { ch: Channel[Unique] }
impl Worker {
  async fn send(self: Self, v: Unique) -> Result[Bool, String] effects { Async } {
    await Channel.try_send(self.ch, v)
  }
  async fn take(self: Self) -> Result[Option[Unique], String] effects { Async } {
    await Channel.try_recv(self.ch)
  }
  async fn select(self: Self) -> Result[(Int, Option[Unique]), String] effects { Async } {
    await Channel.select_from([self.ch], 0)
  }
}
async fn main() -> Result[Unit, String] effects { Async, Console } {
  let worker = Worker { ch: (await Channel.new[Unique](1))? }
  println((await worker.send(Unique { n: 7 }))?)
  match (await worker.take())? {
    Some(v) => println(v.n),
    None => return Err("empty"),
  }
  println((await worker.send(Unique { n: 9 }))?)
  let (index, item) = (await worker.select())?
  println(index)
  match item {
    Some(v) => println(v.n),
    None => return Err("empty"),
  }
  Ok(())
}
"#,
        "true\n7\ntrue\n0\n9\n",
    );
}

#[test]
fn empty_select_from_in_a_method_defaults_to_string() {
    run_source_across_targets(
        r#"struct S {}
impl S {
  async fn empty(self: Self) effects { Async, Console } {
    println(await Channel.select_from([], 0))
  }
}
async fn main() effects { Async, Console } {
  let s = S {}
  await s.empty()
}
"#,
        "Err(\"expected 1..32 channels\")\n",
    );
}

#[test]
fn channel_operations_in_a_trait_default() {
    run_source_across_targets(
        r#"affine struct Unique { n: Int }
trait Worker {
  async fn work(self: Self, ch: Channel[Unique], v: Unique) effects { Async, Console } {
    println(await Channel.select_from([], 0))
    println(await Channel.try_send(ch, v))
    match (await Channel.try_recv(ch)).unwrap() {
      Some(x) => println(x.n),
      None => println(-1),
    }
  }
}
struct S {}
impl Worker for S {}
async fn main() effects { Async, Console } {
  let s = S {}
  let c = (await Channel.new[Unique](1)).unwrap()
  await s.work(c, Unique { n: 42 })
}
"#,
        "Err(\"expected 1..32 channels\")\nOk(true)\n42\n",
    );
}
