//! ADR 0350. Use the standalone Stage 2 in CI and bootstrap it on demand.
#![cfg(any(target_os = "linux", target_os = "macos"))]
#[path = "selfhost_link/capture.rs"]
mod capture;
#[path = "selfhost_user_c/outputs.rs"]
mod outputs;
#[path = "selfhost/stage1.rs"]
mod stage1;
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::OnceLock,
};

const SHIKI: &str = env!("CARGO_BIN_EXE_shiki");
const POLICY: &str = include_str!("selfhost_user_c/policy.json");
const CALLS: &str = include_str!("selfhost_user_c/calls.shiki");

fn stage() -> &'static Path {
    static STAGE: OnceLock<(tempfile::TempDir, PathBuf)> = OnceLock::new();
    &STAGE
        .get_or_init(|| {
            let tmp = tempfile::tempdir().unwrap();
            let path = if let Some(stage) = std::env::var_os("SHIKI_TEST_STAGE2") {
                fs::canonicalize(stage).unwrap()
            } else {
                let seed = tmp.path().join("stage1");
                stage1::build(&seed);
                let path = tmp.path().join("stage2/app.exe");
                capture::stage2_or_capture(&seed, &path);
                path
            };
            (tmp, path)
        })
        .1
}

fn ok(cmd: &mut Command) -> Vec<u8> {
    let o = cmd.output().unwrap();
    assert!(o.status.success(), "{cmd:?}: {o:?}");
    o.stdout
}

fn failed(o: Output) -> Value {
    assert_eq!(o.status.code(), Some(1), "{o:?}");
    serde_json::from_slice(&o.stderr).unwrap_or_else(|_| panic!("{o:?}"))
}

fn build(dir: &Path, route: &str) -> Command {
    let mut c = Command::new(SHIKI);
    c.current_dir(dir)
        .env("SHIKI_STAGE2_BIN", stage())
        .env_remove("SHIKI_FRONTEND")
        .env_remove("SHIKI_PIPELINE_TRACE")
        .env("SHIKI_CACHE_DIR", dir.join("cache"))
        .args([
            "build",
            "main.shiki",
            "--target",
            "native",
            "--pipeline",
            route,
            "--format",
            "json",
            "-o",
            "app",
        ]);
    c
}

fn fixture(dir: &Path, src: &str) {
    fs::write(dir.join("main.shiki"), src).unwrap();
    fs::write(
        dir.join("library.c"),
        include_str!("selfhost_user_c/library.c"),
    )
    .unwrap();
    fs::write(
        dir.join("client.c"),
        include_str!("selfhost_user_c/client.c"),
    )
    .unwrap();
    fs::write(dir.join("dynamic.json"), POLICY).unwrap();
    fs::write(
        dir.join("static.json"),
        POLICY.replace("fixture.so", "fixture.a"),
    )
    .unwrap();
    ok(Command::new("cc").current_dir(dir).args([
        "-std=c99",
        "-fPIC",
        "-c",
        "library.c",
        "-o",
        "fixture.o",
    ]));
    ok(Command::new("ar")
        .current_dir(dir)
        .args(["rcs", "fixture.a", "fixture.o"]));
    ok(Command::new("cc")
        .current_dir(dir)
        .args(["-shared", "fixture.o", "-o", "fixture.so"]));
}

fn app(dir: &Path) -> Command {
    let mut cmd = Command::new(dir.join("app"));
    cmd.current_dir(dir);
    cmd
}

fn balanced(cmd: &mut Command) -> Vec<u8> {
    let output = cmd.env("SHIKI_NATIVE_COUNTS", "1").output().unwrap();
    assert!(output.status.success(), "{output:?}");
    let counts = String::from_utf8(output.stderr).unwrap();
    // A task runtime prints its own counts first.
    let line = counts.lines().find(|l| l.starts_with("alloc_count="));
    let (alloc, free) = line.unwrap().split_once(' ').unwrap();
    assert_eq!(
        alloc.strip_prefix("alloc_count="),
        free.strip_prefix("free_count="),
        "{counts}"
    );
    output.stdout
}

#[test]
fn static_and_dynamic_match_c_and_seed() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fixture(dir, CALLS);
    ok(Command::new("cc").current_dir(dir).args([
        "-std=c99",
        "client.c",
        "fixture.a",
        "-o",
        "client",
    ]));
    let expected = ok(&mut Command::new(dir.join("client")));
    let seed = ok(Command::new(SHIKI)
        .current_dir(dir)
        .env("SHIKI_FRONTEND", "stage0")
        .args(["run", "main.shiki", "--policy", "dynamic.json"]));
    assert_eq!(seed, expected);
    for route in ["core", "auto"] {
        for policy in ["dynamic.json", "static.json"] {
            let trace = dir.join(format!("{route}-{policy}.jsonl"));
            let mut cmd = build(dir, route);
            if policy == "static.json" {
                cmd.args(["--policy", policy]);
            }
            ok(cmd.env("SHIKI_PIPELINE_TRACE", &trace));
            let event: Value = serde_json::from_slice(&fs::read(trace).unwrap()).unwrap();
            assert_eq!(event["frontend"], "stage2");
            assert_eq!(event["actualRoute"], "core");
            assert_eq!(balanced(app(dir).args(["--policy", policy])), expected);
            let denied = balanced(app(dir).args(["--", "--policy", policy]));
            assert!(denied.starts_with(b"Err(\"permission denied: C.negative\")"));
        }
    }
    // The linked binary needs the grant, but never reopens the archive.
    fs::remove_file(dir.join("fixture.a")).unwrap();
    assert_eq!(ok(app(dir).args(["--policy", "static.json"])), expected);
    assert!(
        ok(app(dir).args(["--policy", "dynamic.json"]))
            .starts_with(b"Err(\"C library does not match the linked archive\")")
    );
    // Force boxed scalar results across consecutive imports so the selector
    // exercises both values of bit 2, regardless of the first import's ID.
    ok(build(dir, "core").env("SHIKI_NATIVE_OPT_DISABLE", "option-repr"));
    assert_eq!(
        balanced(app(dir).args(["--policy", "dynamic.json"])),
        expected
    );
}

#[test]
fn typed_c_import_and_scoped_effect_in_one_coroutine() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fixture(
        dir,
        r#"extern "C" fn identity(n: Int) -> Int effects { Unsafe }
effect Ask() -> Int
struct Answer { value: Int }

fn ask(n: Int) -> Int effects { Ask } {
  if n == 0 { Ask() } else { ask(n - 1) }
}

async fn main() effects { Async, Clock, Unsafe, State, Console } {
  let cell = Cell.new(Answer { value: 41 })
  await Task.sleep(1)
  let n = Ask.handle(fn() effects { Ask } { ask(3) }, fn() effects { State } { cell.get().value + 1 })
  println(await identity(n))
  println(Json.encode(cell.get()).unwrap_or(""))
}"#,
    );
    ok(&mut build(dir, "core"));
    assert_eq!(
        balanced(app(dir).args(["--policy", "dynamic.json"])),
        b"Ok(42)\n{\"value\":41}\n"
    );
}

#[test]
fn static_symbols_are_isolated_from_runtime_locals() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fixture(
        dir,
        r#"extern "C" fn trace() -> Int effects { Unsafe }
extern "C" fn depth(n: Int) -> Int effects { Unsafe }
async fn main() effects { Async, Unsafe, Console } {
  println(await trace())
  println(await depth(-7))
}"#,
    );
    ok(build(dir, "core").args(["--policy", "static.json", "--save-temps", "capture"]));
    assert!(dir.join("capture/user_c_imports.c").is_file());
    assert_eq!(
        balanced(app(dir).args(["--policy", "static.json"])),
        b"Ok(137)\nOk(-14)\n"
    );

    // Matching is lexical, even if the symlink refers to the same file.
    std::os::unix::fs::symlink("fixture.a", dir.join("other.a")).unwrap();
    fs::write(
        dir.join("alias.json"),
        POLICY.replace("fixture.so", "other.a"),
    )
    .unwrap();
    assert!(
        balanced(app(dir).args(["--policy", "alias.json"]))
            .starts_with(b"Err(\"C library does not match the linked archive\")")
    );
}

#[test]
fn invalid_unused_declaration_is_located() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(
        dir.join("main.shiki"),
        "extern \"C\" fn bad(s: String) -> Int effects { Unsafe }\nfn main() {}",
    )
    .unwrap();
    let error = failed(build(dir, "core").output().unwrap());
    assert_eq!(error["code"], "SHK-T011");
    assert_eq!(error["span"]["startByte"], 14);
    assert_eq!(error["span"]["endByte"], 17);
    assert!(!dir.join("app").exists());
}

#[test]
fn reserved_symbols_are_rejected_before_linking() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fixture(dir, &MISSING.replace("missing_symbol", "shiki_private"));
    for policy in [None, Some("static.json")] {
        let mut cmd = build(dir, "core");
        if let Some(policy) = policy {
            cmd.args(["--policy", policy]);
        }
        let error = failed(cmd.output().unwrap());
        assert_eq!(error["code"], "SHK-B002");
        assert_eq!(error["message"], "C link: reserved C symbol: shiki_private");
        assert_eq!(error["span"]["startByte"], 14);
        assert_eq!(error["span"]["endByte"], 27);
        assert!(!dir.join("app").exists());
    }
    // A second export from the selected archive must not supply a
    // definition for a runtime or trampoline symbol either.
    fs::write(
        dir.join("main.shiki"),
        MISSING.replace("missing_symbol", "negative"),
    )
    .unwrap();
    fs::write(dir.join("reserved.c"), "void shiki_private(void) {}").unwrap();
    ok(Command::new("cc")
        .current_dir(dir)
        .args(["-c", "reserved.c"]));
    ok(Command::new("ar")
        .current_dir(dir)
        .args(["rcs", "fixture.a", "reserved.o"]));
    let error = failed(
        build(dir, "core")
            .args(["--policy", "static.json"])
            .output()
            .unwrap(),
    );
    assert_eq!(error["code"], "SHK-B002");
    assert_eq!(
        error["message"],
        "C link: C archive exports a reserved shiki_ symbol"
    );
    assert!(!dir.join("app").exists());
}

#[test]
fn declarations_and_calls_match_seed_diagnostics() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let src = "extern \"C\" fn answer(x: Int) -> Int effects { Unsafe }\nasync fn main() effects { Async, Unsafe, Console } { println(await answer(42)) }";
    for (from, to, code) in [
        ("x: Int", "x: String", "SHK-T011"),
        ("x: Int", "x: Array[Array[Int]]", "SHK-T011"),
        ("x: Int", "x: I32", "SHK-T011"),
        ("x: Int", "x: U8", "SHK-T011"),
        ("-> Int", "", "SHK-T002"),
        ("answer", "計算", "SHK-T011"),
        ("-> Int", "-> U64", "SHK-T011"),
        ("-> Int", "-> Unit", "SHK-T011"),
        ("-> Int", "-> Array[Int]", "SHK-T011"),
        (
            "x: Int",
            "a: Int, b: Int, c: Int, d: Int, e: Int, f: Int, g: Int, h: Int, i: Int",
            "SHK-T011",
        ),
        ("\"C\"", "\"stdcall\"", "SHK-P001"),
        ("x: Int", "x: Int, ...", "SHK-P001"),
        ("x: Int", "(a,b): Int", "SHK-P001"),
        ("answer(x", "answer[T](x", "SHK-P001"),
        ("Unsafe }", "Console }", "SHK-E001"),
        ("Async, Unsafe", "Async", "SHK-E001"),
        ("answer(42)", "answer(false)", "SHK-T001"),
    ] {
        fs::write(dir.join("main.shiki"), src.replace(from, to)).unwrap();
        let seed = failed(
            Command::new(SHIKI)
                .current_dir(dir)
                .env("SHIKI_FRONTEND", "stage0")
                .args(["check", "main.shiki", "--format", "json"])
                .output()
                .unwrap(),
        );
        let actual = failed(build(dir, "core").output().unwrap());
        assert_eq!(actual["code"], code, "{to}: {actual}");
        for key in ["code", "span", "message"] {
            assert_eq!(actual[key], seed[key], "{to}: {actual} vs {seed}");
        }
        assert!(!dir.join("app").exists());
    }
}

const MISSING: &str = r#"extern "C" fn missing_symbol() -> Int effects { Unsafe }
async fn main() effects { Async, Unsafe, Console } { println(await missing_symbol()) }"#;

#[test]
fn static_link_errors_are_located_and_do_not_publish() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fixture(dir, MISSING);
    fs::write(dir.join("denied.json"), "{}").unwrap();
    fs::write(dir.join("wrong.json"), POLICY.replace("Int", "Bool")).unwrap();
    for invalid in [
        "{",
        r#"{"c_functions":{"missing_symbol":{"library":"fixture.a","params":[],"result":"Int","extra":true}}}"#,
    ] {
        fs::write(dir.join("invalid.json"), invalid).unwrap();
        let error = failed(
            build(dir, "core")
                .args(["--policy", "invalid.json"])
                .output()
                .unwrap(),
        );
        assert_eq!(error["code"], "SHK-I005");
        assert!(!dir.join("app").exists());
    }
    for (policy, reason) in [
        ("denied.json", "permission denied: C.missing_symbol"),
        ("wrong.json", "C signature does not match the host grant"),
        ("static.json", "missing approved C symbol: missing_symbol"),
    ] {
        let error = failed(
            build(dir, "core")
                .args(["--policy", policy])
                .output()
                .unwrap(),
        );
        assert_eq!(error["code"], "SHK-B002", "{error}");
        assert_eq!(error["message"], format!("C link: {reason}"));
        assert_eq!(error["span"]["startByte"], 14);
        assert_eq!(error["span"]["endByte"], 28);
        assert!(!dir.join("app").exists());
    }
}

#[test]
fn qualified_import_uses_local_symbol_and_matches_result() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fixture(
        dir,
        r#"import lib
async fn main() effects { Async, Unsafe, Console } {
  match await lib.identity(-42) {
    Ok(n) => println(n),
    Err(msg) => println(msg),
  }
}"#,
    );
    fs::write(
        dir.join("lib.shiki"),
        "module lib\npub extern \"C\" fn identity(n: Int) -> Int effects { Unsafe }\n",
    )
    .unwrap();
    ok(&mut build(dir, "core"));
    assert_eq!(
        balanced(app(dir).args(["--policy", "dynamic.json"])),
        b"-42\n"
    );
    assert_eq!(balanced(&mut app(dir)), b"permission denied: C.identity\n");
    fs::remove_file(dir.join("fixture.so")).unwrap();
    assert_eq!(
        balanced(app(dir).args(["--policy", "dynamic.json"])),
        b"expected absolute path to a trusted C library\n"
    );
    fs::write(dir.join("fixture.so"), "not a library").unwrap();
    assert_eq!(
        balanced(app(dir).args(["--policy", "dynamic.json"])),
        b"could not load approved C library\n"
    );
}

#[test]
fn runtime_errors_are_results_and_invalid_policy_stops_startup() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fixture(
        dir,
        r#"extern "C" fn missing_symbol() -> Int effects { Unsafe }
extern "C" fn bad_bool() -> Bool effects { Unsafe }
extern "C" fn total(xs: Array[F64], bias: F64) -> F64 effects { Unsafe }
async fn main() effects { Async, Unsafe, Console } {
  println(await missing_symbol())
  println(await bad_bool())
  println(await total(Array.filled(65537, 0.0), 0.0))
}"#,
    );
    ok(&mut build(dir, "core"));
    let actual = balanced(app(dir).args(["--policy", "dynamic.json"]));
    assert_eq!(actual,b"Err(\"missing approved C symbol\")\nErr(\"invalid C Bool result\")\nErr(\"C array exceeds 65536 elements\")\n");
    fs::write(dir.join("wrong.json"), POLICY.replace("Bool", "F64")).unwrap();
    let wrong = ok(app(dir).args(["--policy", "wrong.json"]));
    assert!(
        String::from_utf8(wrong)
            .unwrap()
            .contains("C signature does not match the host grant")
    );
    fs::write(dir.join("invalid.json"), "{").unwrap();
    let invalid = app(dir)
        .args(["--format=json", "--policy", "invalid.json"])
        .output()
        .unwrap();
    assert!(invalid.stdout.is_empty());
    assert_eq!(failed(invalid)["code"], "SHK-R006");
}

#[test]
fn pure_and_unused_imports_stage_no_ffi_dependencies() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    for (i, decl) in ["", "extern \"C\" fn unused() -> Int effects { Unsafe }\n"]
        .iter()
        .enumerate()
    {
        fs::write(
            dir.join("main.shiki"),
            format!("{decl}fn main() effects {{ Console }} {{ println(6 * 7) }}"),
        )
        .unwrap();
        let capture = dir.join(format!("capture{i}"));
        ok(build(dir, "core").arg("--save-temps").arg(&capture));
        for name in [
            "providers.a",
            "user-c.flags",
            "user-c-0.a",
            "user_c_imports.c",
            "user_c_imports.o",
        ] {
            assert!(!capture.join(name).exists());
        }
        let symbols = ok(Command::new("nm").arg(dir.join("app")));
        assert!(!String::from_utf8_lossy(&symbols).contains("shiki_user_c_"));
        assert_eq!(ok(&mut app(dir)), b"42\n");
    }
}

#[test]
fn archives_follow_first_use_and_resolve_against_the_policy_directory() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fixture(
        dir,
        r#"extern "C" fn identity(n: Int) -> Int effects { Unsafe }
extern "C" fn shifted(n: Int) -> Int effects { Unsafe }
async fn main() effects { Async, Unsafe, Console } {
  println(await shifted(41))
  println(await identity(7))
  println(await shifted(0))
}"#,
    );
    // shifted depends on identity. Declaring identity first must not put
    // its archive first, and the repeated shifted call needs one copy.
    fs::write(dir.join("shift.c"), "#include <stdint.h>\nextern int64_t identity(int64_t);\nint64_t shifted(int64_t n) { return identity(n) + 1; }").unwrap();
    ok(Command::new("cc")
        .current_dir(dir)
        .args(["-fPIC", "-c", "shift.c"]));
    fs::create_dir(dir.join("host")).unwrap();
    ok(Command::new("ar")
        .current_dir(dir)
        .args(["rcs", "host/first lib.a", "shift.o"]));
    fs::write(
        dir.join("host/grant.json"),
        r#"{"c_functions":{
        "identity":{"library":"../fixture.a","params":["Int"],"result":"Int"},
        "shifted":{"library":"first lib.a","params":["Int"],"result":"Int"}
    }}"#,
    )
    .unwrap();
    ok(build(dir, "core").args(["--policy", "host/grant.json", "--save-temps", "capture"]));
    assert_eq!(
        fs::read_to_string(dir.join("capture/user-c.flags"))
            .unwrap()
            .split_whitespace()
            .filter(|s| !s.starts_with('-'))
            .collect::<Vec<_>>(),
        ["user_c_imports.c", "user-c-0.a", "user-c-1.a"]
    );
    assert_eq!(
        fs::read(dir.join("capture/user-c-0.a")).unwrap(),
        fs::read(dir.join("host/first lib.a")).unwrap()
    );
    assert_eq!(
        ok(app(dir).args(["--policy", "host/grant.json"])),
        b"Ok(42)\nOk(7)\nOk(1)\n"
    );
}

#[test]
fn user_c_and_user_host_share_policy_prefix_parsing() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fixture(
        dir,
        r#"extern "C" fn identity(n: Int) -> Int effects { Unsafe }
async fn main() -> Result[Unit, String] effects { Async, Unsafe, Clock, Console } {
  let now = await Clock.monotonic_nanos()?
  assert now >= 0
  println(await identity(42))
  Ok(())
}"#,
    );
    let policy = POLICY.replace("\"c_functions\"", "\"clock\": true, \"c_functions\"");
    fs::write(dir.join("clock.json"), &policy).unwrap();
    let expected = ok(Command::new(SHIKI)
        .current_dir(dir)
        .env("SHIKI_FRONTEND", "stage0")
        .args(["run", "main.shiki", "--policy", "clock.json"]));
    assert_eq!(expected, b"Ok(42)\n");
    ok(&mut build(dir, "core"));
    assert_eq!(
        balanced(app(dir).args(["--policy", "clock.json"])),
        expected
    );

    // Positional guest arguments before --policy are not policy prefixes.
    let denied = balanced(app(dir).args(["pos_arg", "--policy", "clock.json"]));
    assert!(
        denied.starts_with(b"Err(\"permission denied: C.identity\")"),
        "{denied:?}"
    );
    let cases = [
        (
            &["--policy=clock.json"][..],
            POLICY.replace("\"params\":[\"Int\"]", "\"params\":\"Int\""),
        ),
        (
            &["--policy", "bad.json"][..],
            POLICY.replace("\"result\":\"Int\"", "\"result\":\"Int\",\"extra\":true"),
        ),
        (
            &["--policy", "clock.json", "--policy", "clock.json"][..],
            POLICY.to_owned(),
        ),
    ];
    for (args, invalid) in cases {
        fs::write(dir.join("bad.json"), &invalid).unwrap();
        fs::write(dir.join("clock.json"), &policy).unwrap();
        let output = app(dir)
            .args(["--format=json"])
            .args(args)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        assert!(output.stdout.is_empty(), "{output:?}");
        assert_eq!(failed(output)["code"], "SHK-R006");
    }
}
