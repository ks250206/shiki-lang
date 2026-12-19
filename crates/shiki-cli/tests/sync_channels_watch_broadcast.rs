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

#[test]
fn fair_select_notifications_lag_and_cancellation() {
    let file = Path::new("tests/fixtures/sync-445.shiki");
    success(file, &["check"]);
    for target in ["interpreter", "native", "js", "wasm"] {
        assert_eq!(
            success(file, &["run", "--target", target]),
            include_str!("fixtures/sync-445.stdout"),
            "{target}"
        );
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
