//! ADR 0323/0324. Use the public command paths so embedded Stage 2 and
//! host checking both see these compositions.
use std::{path::Path, process::Command};

fn compare(fixture: &str, targets: &[&str], expected: &str) {
    let input = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(fixture);
    let check = Command::new(env!("CARGO_BIN_EXE_shiki"))
        .arg("check")
        .arg(&input)
        .output()
        .unwrap();
    assert!(
        check.status.success(),
        "{fixture}: {}",
        String::from_utf8_lossy(&check.stderr)
    );
    for &target in targets {
        let out = Command::new(env!("CARGO_BIN_EXE_shiki"))
            .arg("run")
            .arg(&input)
            .args(["--target", target])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{fixture} on {target}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(
            String::from_utf8(out.stdout).unwrap(),
            expected,
            "{fixture} on {target}"
        );
    }
}

#[test]
fn virtual_deadlines_and_cleanup() {
    compare(
        "timeout.shiki",
        &["interpreter", "js", "native"],
        r#"(0, Ok(12))
Err("invalid timeout")
done
clean
Ok(10)
clean
done
clean
[Err("timeout"), Ok(100000)]
done
clean
done
clean
[Ok(1), Ok(2)]
clean
Ok(Err("timeout"))
clean
Err("timeout")
done
clean
clean
[Ok(1), Err("timeout")]
(Err("negative timeout"), Err("timeout"))
clean
done
clean
Ok([Err("timeout"), Ok(10)])
clean
Ok(Err("timeout"))
done
clean
Ok(Ok(1))
clean
Ok(Err("timeout"))
done
clean
Ok(Ok(1))
clean
Err("timeout")
Err("timeout")
Ok(12)
cancelled
outer cleanup
Err("timeout")
outer cleanup
Ok(1)
Ok(Err("no sleep"))
Ok(Ok(()))
"#,
    );
}

#[test]
fn scoped_host_operations() {
    compare(
        "timeout_handlers.shiki",
        &["interpreter", "js", "native"],
        r#"[Ok(4), Ok(8)]
Ok(8)
Err("timeout")
Err("timeout")
Ok(8)
Ok("fixed")
Ok(Ok([7, 7]))
Ok([7, 7, 7])
Err("expected a random byte count of 0..65536")
Ok(Ok("timed"))
Ok("fake")
Ok([1, 2])
Err("byte outside 0..255")
Ok("/mock")
Ok((200, [("key", "value")], [3]))
"#,
    );
}

#[test]
fn mock_database_uses_checked_rows() {
    compare(
        "timeout_db.shiki",
        &["interpreter", "js"],
        "Ok([Row { id: 17, title: \"hello\" }])\nOk(1)\n",
    );
}

#[test]
fn closed_async_state_machine() {
    compare(
        "timeout_gc.shiki",
        &["interpreter", "wasm-gc"],
        "(Err(\"timeout\"), Ok(true))\n[Err(\"timeout\"), Ok(9)]\nOk(Err(\"timeout\"))\nErr(\"timeout\")\n",
    );
}

#[test]
fn handlers_follow_named_calls() {
    compare(
        "timeout_dynamic.shiki",
        &["interpreter", "js"],
        "Ok(7)\nOk(())\nErr(\"transaction: already finished\")\nOk(())\nOk([7, 7])\n",
    );
}

// A timeout lifted out of a composite task keeps the file, network and
// database handlers around it, which cannot discharge a whole effect row.
#[test]
fn scoped_handlers_reach_composite_timeouts() {
    compare(
        "timeout_scoped_composite.shiki",
        &["interpreter", "js", "native"],
        r#"[Ok(Ok("got:a")), Ok(Ok("got:b"))]
(Ok(Ok("lit:a")), Ok(Ok("lit:b")))
Ok(Ok(Ok("got:locked")))
(Ok(Ok("got:t")), Ok(Ok([1, 2])))
(0, Ok(Ok("/a")))
[Ok(Ok("got:n")), Ok(Ok("got:m"))]
"#,
    );
    compare(
        "timeout_scoped_db.shiki",
        &["interpreter", "js"],
        r#"[Ok(Ok(1)), Ok(Ok(1))]
[Ok(Ok([Row { id: 17, title: "hello" }])), Ok(Ok([Row { id: 17, title: "world" }]))]
Ok(Ok(Ok(1)))
"#,
    );
}

// A virtual deadline advances only when a task sleeps. When every task
// waits on a channel or lock, the interpreter reports the deadlock at once
// instead of waiting out its host safety limit.
#[test]
fn virtual_deadlines_do_not_hide_deadlocks() {
    let deadlock = r#"Ok(Err("deadlock: every task is waiting on a channel or lock"))"#;
    let expected = format!(
        "{deadlock}\n{deadlock}\n{deadlock}\ndeadlock: every task is waiting on a channel or lock\n"
    );
    for target in ["interpreter", "js"] {
        // One wait for that limit takes ten seconds. Time each run alone, so
        // that the compilers of a busy machine have the rest for themselves.
        let start = std::time::Instant::now();
        compare("timeout_virtual_deadlock.shiki", &[target], &expected);
        assert!(
            start.elapsed() < std::time::Duration::from_secs(10),
            "{target}: a deadlock waited for a timer: {:?}",
            start.elapsed()
        );
    }
    compare("timeout_virtual_deadlock.shiki", &["native"], &expected);
}

// PostgreSQL writes offsets as +09, +0900 or +09:30. Each names the same
// instant on every target, and a malformed timestamp is rejected.
#[test]
fn database_timestamp_offsets() {
    compare(
        "timeout_db_offsets.shiki",
        &["interpreter", "js"],
        r#"Ok([Row { at: Timestamp { millis: 1704132245000 } }])
Ok([Row { at: Timestamp { millis: 1704182645000 } }])
Ok([Row { at: Timestamp { millis: 1704132245000 } }])
Ok([Row { at: Timestamp { millis: 1704130445000 } }])
Ok([Row { at: Timestamp { millis: 1704164645678 } }])
Err("decode: column at: invalid timestamp")
Err("decode: column at: invalid timestamp")
"#,
    );
}

// Without a handler or grant these operations are denied as on the host,
// not stopped by a JavaScript trap.
#[test]
fn unhandled_operations_are_denied() {
    compare(
        "timeout_unhandled.shiki",
        &["interpreter", "js"],
        "Err(\"permission denied: Uuid.v4\")\nErr(\"permission denied: Random.bytes\")\nErr(\"permission denied: Http.request\")\n",
    );
}
