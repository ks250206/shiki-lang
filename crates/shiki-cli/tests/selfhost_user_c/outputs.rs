//! ADR 0375. One set of C sources, programs and expected lines for the
//! interpreter and Native Core.
use super::{SHIKI, app, balanced, build, failed, ok};
use std::{fs, path::Path, process::Command};

const SLOW: &str = include_str!("outputs/slow.shiki");
const POLICY: &str = include_str!("outputs/policy.json");
const CALLS: &str = include_str!("outputs/calls.shiki");
const HANDLES: &str = include_str!("outputs/handles.shiki");
const LIMITS: &str = include_str!("outputs/limits.shiki");
const CANCEL: &str = include_str!("outputs/cancel.shiki");

const CALLS_OUTPUT: &str = r#"Ok([-3, 4, -0.5])
Ok([])
Err("C status 3")
Ok((CInt { value: 3 }, [0, 0]))
Ok((CInt { value: 0 }, [4, -2, 3.5]))
Err("C status -7")
Ok(-29379376)
Ok(119931)
Ok(-21453361643528)
Ok((CInt { value: 0 }, [3, 2, 1], [0.5, 1.5], [1.5], [false, true]))
Ok([false, true])
Err("C status 1")
Ok((CInt { value: 0 }, [0, 0, 0], [false, false]))
Err("invalid C Bool result")
Ok(CInt { value: -2147483647 })
Ok(CInt { value: -2147483648 })
Err("C int argument out of range")
Err("C output length cannot be negative")
Err("C array exceeds 65536 elements")
Err("C output length cannot be negative")
Ok((3005, [0, 0, 0, 0, 0]))
Ok((CInt { value: 0 }, [-1, -1, -1]))
[1.5, -2, 0.25]
"#;
// `Ok(0)` after a line of forces: no C object is alive.
const HANDLES_OUTPUT: &str = r#"Ok([-2, 1])
Ok(0)
Err("C status 3")
Ok(0)
Err("C status 1")
Err("timeout")
Ok(0)
Ok(1)
Ok(0)
Ok(0)
"#;
// The deadline of 5 ms passes during a C call of 20 ms.
const SLOW_OUTPUT: &str = r#"registered
Err("timeout")
Ok(0)
Err("timeout")
Ok(0)
Err("timeout")
Ok(0)
Ok(2)
Err("timeout")
Ok(0)
Err("timeout")
Ok(0)
Err("timeout")
Ok(1)
"#;
const CANCEL_OUTPUT: &str = "Err(\"timeout\")\n1500\nOk(-3000)\n";

fn fixture(dir: &Path) {
    for (name, text) in [
        ("library.c", include_str!("outputs/library.c")),
        ("handles.c", include_str!("outputs/handles.c")),
        ("dynamic.json", POLICY),
        ("static.json", &POLICY.replace("fixture.so", "fixture.a")),
    ] {
        fs::write(dir.join(name), text).unwrap();
    }
    let cc = |args: &[&str]| ok(Command::new("cc").current_dir(dir).args(args));
    cc(&["-std=c99", "-fPIC", "-c", "library.c", "handles.c"]);
    cc(&["-shared", "library.o", "handles.o", "-o", "fixture.so"]);
    ok(Command::new("ar")
        .current_dir(dir)
        .args(["rcs", "fixture.a", "library.o", "handles.o"]));
}

fn seed(dir: &Path, policy: Option<&str>) -> Command {
    let mut cmd = Command::new(SHIKI);
    cmd.current_dir(dir)
        .env("SHIKI_FRONTEND", "stage0")
        .args(["run", "main.shiki"]);
    if let Some(policy) = policy {
        cmd.args(["--policy", policy]);
    }
    cmd
}

fn text(bytes: Vec<u8>) -> String {
    String::from_utf8(bytes).unwrap()
}

fn grants_with_limit(limit: &str) -> String {
    let grant = r#""params":["Array[F64]","Out[F64]"],"result":"CInt""#;
    assert!(POLICY.contains(grant));
    POLICY.replace(grant, &format!("{grant},\"array_limit\":{limit}"))
}

#[test]
fn interpreter_calls_outputs_and_statuses() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fixture(dir);
    for (src, expected) in [
        (CALLS, CALLS_OUTPUT),
        (HANDLES, HANDLES_OUTPUT),
        (CANCEL, CANCEL_OUTPUT),
        (SLOW, SLOW_OUTPUT),
    ] {
        fs::write(dir.join("main.shiki"), src).unwrap();
        assert_eq!(text(ok(&mut seed(dir, Some("dynamic.json")))), expected);
    }
}

#[test]
fn native_calls_match_the_interpreter() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fixture(dir);
    for (src, expected) in [
        (CALLS, CALLS_OUTPUT),
        (HANDLES, HANDLES_OUTPUT),
        (CANCEL, CANCEL_OUTPUT),
        (SLOW, SLOW_OUTPUT),
    ] {
        fs::write(dir.join("main.shiki"), src).unwrap();
        for policy in ["dynamic.json", "static.json"] {
            let mut cmd = build(dir, "core");
            if policy == "static.json" {
                cmd.args(["--policy", policy]);
            }
            ok(&mut cmd);
            // Every array of a call is released, after an error and after a
            // cancellation too.
            let actual = text(balanced(app(dir).args(["--policy", policy])));
            assert_eq!(actual, expected, "{policy}");
        }
    }
}

#[test]
fn missing_grants_and_other_signatures_never_call() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fixture(dir);
    fs::write(
        dir.join("main.shiki"),
        r#"import std.ffi as ffi

extern "C" fn forces(x: Array[F64], out: ffi.Out[F64]) -> (ffi.CInt, Array[F64]) effects { Unsafe }

async fn main() effects { Async, Unsafe, Console } {
  println(await forces([1.0], ffi.out(1)))
  println(await forces([1.0], ffi.out(-1)))
}"#,
    )
    .unwrap();
    let grant = r#""params":["Array[F64]","Out[F64]"],"result":"CInt""#;
    ok(&mut build(dir, "core"));
    let denied = "Err(\"permission denied: C.forces\")\n".repeat(2);
    assert_eq!(text(ok(&mut seed(dir, None))), denied);
    assert_eq!(text(balanced(&mut app(dir))), denied);
    for other in [
        // An output is not an input, and `int` is not `int64_t`.
        r#""params":["Array[F64]","Array[F64]"],"result":"CInt""#,
        r#""params":["Array[F64]","Out[F32]"],"result":"CInt""#,
        r#""params":["Array[F64]","Out[F64]"],"result":"Int""#,
        r#""params":["Array[F64]"],"result":"CInt""#,
    ] {
        fs::write(dir.join("other.json"), POLICY.replace(grant, other)).unwrap();
        let mismatch = "Err(\"C signature does not match the host grant\")\n".repeat(2);
        assert_eq!(text(ok(&mut seed(dir, Some("other.json")))), mismatch);
        assert_eq!(
            text(balanced(app(dir).args(["--policy", "other.json"]))),
            mismatch
        );
    }
}

#[test]
fn element_limits_belong_to_the_grant() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fixture(dir);
    fs::write(dir.join("main.shiki"), LIMITS).unwrap();
    ok(&mut build(dir, "core"));
    let over = |n: usize| format!("C array exceeds {n} elements\n");
    let small = "status 0, length 4\nstatus 3, length 1\nstatus 3, length 5\n";
    let large = "status 0, length 65536\n";
    for (policy, expected) in [
        (POLICY.to_owned(), format!("{small}{large}{}", over(65536))),
        (
            grants_with_limit("4"),
            format!("status 0, length 4\n{}", over(4).repeat(4)),
        ),
        (
            grants_with_limit("16777216"),
            format!("{small}{large}status 0, length 70000\n"),
        ),
    ] {
        fs::write(dir.join("limit.json"), policy).unwrap();
        assert_eq!(text(ok(&mut seed(dir, Some("limit.json")))), expected);
        assert_eq!(
            text(balanced(app(dir).args(["--policy", "limit.json"]))),
            expected
        );
    }
    for limit in ["0", "-1", "16777217", "1.5", "\"4\"", "null"] {
        fs::write(dir.join("limit.json"), grants_with_limit(limit)).unwrap();
        let run = seed(dir, Some("limit.json")).output().unwrap();
        assert!(!run.status.success() && run.stdout.is_empty(), "{limit}");
        assert!(text(run.stderr).contains("SHK-I005"), "{limit}");
        let error = failed(
            build(dir, "core")
                .args(["--policy", "limit.json"])
                .output()
                .unwrap(),
        );
        assert_eq!(error["code"], "SHK-I005", "{limit}");
        ok(&mut build(dir, "core"));
        let run = app(dir)
            .args(["--format=json", "--policy", "limit.json"])
            .output()
            .unwrap();
        assert!(run.stdout.is_empty(), "{limit}");
        assert_eq!(failed(run)["code"], "SHK-R006", "{limit}");
    }
}

#[test]
fn declarations_match_seed_diagnostics() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let src = "import std.ffi as ffi\nextern \"C\" fn f(x: Array[F64], out: ffi.Out[F64]) -> (ffi.CInt, Array[F64]) effects { Unsafe }\nfn main() {}";
    let result = "(ffi.CInt, Array[F64])";
    for (from, to) in [
        // Outputs come back in the result, one array for each, in order.
        (result, "ffi.CInt"),
        (result, "Array[F64]"),
        (result, "(ffi.CInt, Array[F32])"),
        (result, "(ffi.CInt, Array[F64], Array[F64])"),
        (result, "(Array[F64], ffi.CInt)"),
        (result, "(String, Array[F64])"),
        (result, "(ffi.CInt, ffi.Out[F64])"),
        ("out: ffi.Out[F64]", "y: Array[F64]"),
        ("ffi.Out[F64]", "ffi.Out[ffi.CInt]"),
        ("ffi.Out[F64]", "ffi.Out[String]"),
        ("ffi.Out[F64]", "ffi.Out[Array[F64]]"),
        ("Array[F64], out", "Array[ffi.CInt], out"),
        (
            "x: Array[F64]",
            "a: Int, b: Int, c: Int, d: Int, e: Int, g: Int, h: Int, i: Int",
        ),
    ] {
        fs::write(dir.join("main.shiki"), src.replacen(from, to, 1)).unwrap();
        let seed = failed(
            Command::new(SHIKI)
                .current_dir(dir)
                .env("SHIKI_FRONTEND", "stage0")
                .args(["check", "main.shiki", "--format", "json"])
                .output()
                .unwrap(),
        );
        let actual = failed(build(dir, "core").output().unwrap());
        assert_eq!(actual["code"], "SHK-T011", "{to}: {actual}");
        for key in ["code", "span", "message"] {
            assert_eq!(actual[key], seed[key], "{to}: {actual} vs {seed}");
        }
    }
}
