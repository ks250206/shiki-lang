//! `shiki run --target jit` and `shiki test --target jit` (ADR 0274, #473):
//! the same exit status, output and diagnostics (code, message, UTF-8 byte
//! span, backtrace) as the interpreter, unsupported programs refused before
//! anything runs, and separated timings.

use serde_json::Value;
use std::{fs, path::Path, process::Command};
use tempfile::tempdir;

struct Run {
    status: i32,
    stdout: String,
    stderr: String,
    trace: Vec<Value>,
}

fn shiki(dir: &Path, args: &[&str], env: &[(&str, &str)]) -> Run {
    let trace = dir.join("trace.jsonl");
    let _ = fs::remove_file(&trace);
    let mut command = Command::new(env!("CARGO_BIN_EXE_shiki"));
    command
        .current_dir(dir)
        .args(args)
        .env("SHIKI_PIPELINE_TRACE", &trace)
        .env("SHIKI_BACKTRACE", "1")
        .env("SHIKI_TEST_CACHE", dir.join("cache"))
        .env_remove("SHIKI_PIPELINE")
        .env_remove("SHIKI_JIT_TIMINGS")
        .env_remove("SHIKI_JIT_ITERATIONS")
        .env_remove("SHIKI_NATIVE_OPT_DISABLE")
        .env_remove("SHIKI_NATIVE_OPT_ENABLE")
        .env_remove("SHIKI_TEST_FORCE_LEGACY_FALLBACK");
    for (key, value) in env {
        command.env(key, value);
    }
    let out = command.output().unwrap();
    let trace = fs::read_to_string(&trace)
        .unwrap_or_default()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    Run {
        status: out.status.code().unwrap(),
        stdout: String::from_utf8(out.stdout).unwrap(),
        stderr: String::from_utf8(out.stderr).unwrap(),
        trace,
    }
}

/// Test durations are the only part of a report that may differ.
fn steady(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(i) = rest.find("\"durationMs\":") {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let end = rest.find([',', '}']).unwrap();
        rest = &rest[end..];
    }
    out + rest
}

fn route(run: &Run) -> (&str, &str, &str, Option<&str>) {
    assert_eq!(run.trace.len(), 1, "one route record: {:?}", run.trace);
    let r = &run.trace[0];
    (
        r["command"].as_str().unwrap(),
        r["target"].as_str().unwrap(),
        r["actualRoute"].as_str().unwrap(),
        r["reason"].as_str(),
    )
}

/// Run `args` on the interpreter and with `--target jit`; both must agree
/// byte for byte. Returns the JIT run.
fn agree(dir: &Path, args: &[&str]) -> Run {
    let interpreter = shiki(dir, args, &[]);
    let jit = shiki(dir, &[args, &["--target", "jit"]].concat(), &[]);
    assert_eq!(
        (
            interpreter.status,
            steady(&interpreter.stdout),
            steady(&interpreter.stderr)
        ),
        (jit.status, steady(&jit.stdout), steady(&jit.stderr)),
        "{args:?}"
    );
    assert_eq!(route(&jit).1..route(&jit).2, "jit".."core", "{args:?}");
    jit
}

const CHOOSE: &str = "\u{feff}// 分岐で選ばれた加算だけが溢れる\r\nfn choose(flag: Bool, a: Int, b: Int) -> Int {\r\n  if flag { a + b } else { a }\r\n}\r\n";

const PASSING: &str = "fn flip(b: Bool) -> Bool { if b { false } else { true } }
fn shadow(x: Int) -> Int { let y = { let x = x + 1; x + x }; let x = y + x; x }
fn count(more: Bool, x: Int) -> Int { if more { count(false, x + 1) } else { x } }
fn half(x: Int) -> Int { x / 2 }
fn early(b: Bool, x: Int) -> Int { if b { return x + 1 } else { () }; x + 2 }
@test fn branches() { assert flip(false); assert flip(flip(true)) }
@test fn locals() { let r = shadow(5) + count(true, 1) }
@test fn division() { let q = half(-7) + early(flip(true), Int.MAX + -2) }
fn main() { let r = shadow(count(true, half(9))) }
";

#[test]
fn jit_tests_check_result_and_lower_unwrap() {
    let dir = tempdir().unwrap();
    fs::write(
        dir.path().join("results.shiki"),
        r#"import std.test
@test fn ok() -> Result[Unit, String] { Ok(()) }
@test fn equality() -> Result[Unit, String] { test.assert_eq_int(1 + 1, 2) }
@test fn unit() { test.assert_eq_int(1 + 1, 2).unwrap() }
@test fn failure() -> Result[Unit, String] { Err("msg") }
"#,
    )
    .unwrap();
    let pass = agree(dir.path(), &["test", "results.shiki", "--filter", "unit"]);
    assert_eq!(pass.status, 0, "{}", pass.stderr);
    let run = agree(dir.path(), &["test", "results.shiki", "--format=json"]);
    assert_eq!(run.status, 1, "{}", run.stderr);
    let rows: Vec<Value> = [&*run.stderr, &run.stdout]
        .concat()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(rows[0]["code"], "SHK-R011");
    assert_eq!(rows[0]["message"], r#"the test returned Err("msg")"#);
    assert_eq!(rows[1]["passed"], 3);
    assert_eq!(rows[1]["failed"], 1);
}

#[test]
fn jit_tests_link_the_collection_and_result_prelude_without_unwrap() {
    let dir = tempdir().unwrap();
    fs::write(
        dir.path().join("prelude.shiki"),
        r#"@test fn collections() {
  let m = Map.new().insert(1, 42)
  assert m.get(1).unwrap_or(0) == 42
  assert m.get(2).unwrap_or(7) == 7
  let r: Result[Int, String] = Err("missing")
  assert r.unwrap_or(3) == 3
  assert r.unwrap_err() == "missing"
}
"#,
    )
    .unwrap();
    let run = agree(dir.path(), &["test", "prelude.shiki"]);
    assert_eq!(run.status, 0, "{}", run.stderr);
}

#[test]
fn fallible_main_matches_the_interpreter() {
    let dir = tempdir().unwrap();
    for (body, status) in [
        ("Result[Unit, Int] { Err(42) }", 1),
        ("Option[Unit] { None }", 1),
        ("Result[Unit, String] { Ok(()) }", 0),
        ("Option[Unit] { Some(()) }", 0),
        // Traps inside main keep their original backtrace.
        ("Option[Unit] { let _ = 1 / 0; Some(()) }", 1),
    ] {
        fs::write(
            dir.path().join("main.shiki"),
            format!("fn main() -> {body}"),
        )
        .unwrap();
        for args in [
            &["run", "main.shiki"][..],
            &["run", "main.shiki", "--format=json"],
        ] {
            let jit = agree(dir.path(), args);
            assert_eq!(jit.status, status, "{body}: {}", jit.stderr);
        }
    }
}

fn balanced(log: &str) {
    let count = |key: &str| {
        log.split_whitespace()
            .find_map(|s| s.strip_prefix(key))
            .unwrap_or_else(|| panic!("missing {key} in {log}"))
            .parse::<usize>()
            .unwrap()
    };
    assert!(count("alloc_count=") > 0);
    assert_eq!(count("alloc_count="), count("free_count="));
}

#[test]
fn or_patterns_share_bindings_and_skip_the_arm_after_a_failed_guard() {
    let dir = tempdir().unwrap();
    let source = r#"enum Choice { A(Int), B(Int) }
struct Pair { tag: Int, value: Choice }
fn number(x: Option[Int]) -> Int {
  match x { Some(1 | 2) | None => 1, Some(3 | 4 | 5) => 2, _ => 3 }
}
fn choose(input: Pair) -> Int {
  match input {
    Pair { tag: 1 | 2, value: Choice.A(x) | Choice.B(x) } if x > 0 => x,
    Pair { tag: t, .. } => -t,
  }
}
fn text(pair: (String, String)) -> String {
  match pair {
    (x, "b" | "c") | ("a", x) if x != "a" => x,
    (x, y) => y + x,
  }
}
enum Packet { Left(String), Right(String) }
struct Envelope { payload: Packet }
fn pick(e: Envelope) -> String {
  match e {
    Envelope { payload: Packet.Left(x) | Packet.Right(x) } if x == "pass" => x,
    Envelope { payload: Packet.Left(y) | Packet.Right(y) } => y + "!",
  }
}
fn unpack(e: Envelope) -> String {
  let Envelope { payload: Packet.Left(x) | Packet.Right(x) } = e
  x
}
fn main() effects { Console } {
  let a = Packet.Left("pa" + "ss")
  let b = Packet.Right("fa" + "il")
  for Packet.Left(x) | Packet.Right(x) in [a, b] { println(x) }
  println(pick(Envelope { payload: a }))
  println(pick(Envelope { payload: b }))
  println(unpack(Envelope { payload: b }))
  println(number(None) + number(Some(2)) + number(Some(4)) + number(Some(8)))
  println(choose(Pair { tag: 1, value: Choice.A(8) }))
  println(choose(Pair { tag: 2, value: Choice.B(9) }))
  println(choose(Pair { tag: 2, value: Choice.B(0) }))
  println(text(("a", "b")))
  println(text(("a", "foo")))
  println(text(("xyz", "c")))
  println(text(("left", "right")))
}"#;
    fs::write(dir.path().join("main.shiki"), source).unwrap();
    let run = |args: &[&str], env: &[(&str, &str)]| {
        let r = shiki(dir.path(), args, env);
        assert_eq!(r.status, 0, "{args:?}: {}", r.stderr);
        r
    };
    let expected = run(&["run", "main.shiki", "--pipeline", "legacy"], &[]);
    assert_eq!(
        expected.stdout,
        "pass\nfail\npass\nfail!\nfail\n7\n8\n9\n-2\nba\nfoo\nxyz\nrightleft\n"
    );
    let jit = run(
        &["run", "main.shiki", "--target", "jit", "--pipeline", "core"],
        &[
            ("SHIKI_NATIVE_COUNTS", "full"),
            ("SHIKI_FRONTEND", "stage0"),
        ],
    );
    assert_eq!(jit.stdout, expected.stdout);
    balanced(&jit.stderr);
    let build = [
        "build",
        "main.shiki",
        "--target",
        "native",
        "--pipeline",
        "core",
        "--release",
        "-o",
        "case.exe",
    ];
    let execute = || {
        let out = Command::new(dir.path().join("case.exe"))
            .env("SHIKI_NATIVE_COUNTS", "full")
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        assert_eq!(out.stdout, expected.stdout.as_bytes());
        balanced(std::str::from_utf8(&out.stderr).unwrap());
    };
    run(&build, &[("SHIKI_FRONTEND", "stage0")]);
    execute();
    if let Some(stage) = stage2_env() {
        let env = stage.as_deref().map(|s| ("SHIKI_STAGE2_BIN", s));
        let jit = run(
            &["run", "main.shiki", "--target", "jit", "--pipeline", "core"],
            env.as_slice(),
        );
        assert_eq!(jit.stdout, expected.stdout);
        run(&build, env.as_slice());
        execute();
    }
}

#[test]
fn unreachable_modifiers_are_skipped_but_indirect_calls_are_checked() {
    let dir = tempdir().unwrap();
    let header = r#"
async fn unused() effects { Async } {}
@no_alloc fn hidden() -> Int { 1 }
trait Read { fn read(self: Self) -> Int }
struct Boxed { value: Int }
impl Read for Boxed { fn read(self: Self) -> Int { hidden() } }
fn via(x: dyn Read) -> Int { x.read() }
"#;
    let check = |cmd: &str, body: &str| {
        fs::write(dir.path().join("main.shiki"), format!("{header}{body}")).unwrap();
        shiki(
            dir.path(),
            &[cmd, "main.shiki", "--target", "jit"],
            &[("SHIKI_FRONTEND", "stage0")],
        )
    };
    let r = check("run", "fn main() effects { Console } { println(42) }");
    assert_eq!((r.status, r.stdout.as_str()), (0, "42\n"), "{}", r.stderr);
    for (cmd, body) in [
        (
            "run",
            "async fn main() effects { Async } { await unused() }",
        ),
        (
            "run",
            "fn main() effects { Console } { println(5); println(hidden()) }",
        ),
        (
            "run",
            "fn main() { let f = fn() { hidden() }; let _ = f() }",
        ),
        ("run", "fn main() { let f = hidden; let _ = f() }"),
        ("run", "fn main() { let _ = Boxed { value: 1 }.read() }"),
        ("run", "fn main() { let _ = via(Boxed { value: 1 }) }"),
        ("test", "@test fn check_it() { assert hidden() == 1 }"),
    ] {
        let r = check(cmd, body);
        assert_eq!(r.status, 1, "{body}: {}", r.stderr);
        assert!(
            r.stdout.is_empty() && r.stderr.contains("SHK-B001"),
            "{body}: {}",
            r.stderr
        );
    }
}

#[test]
fn deferred_inherent_method_still_shadows_a_trait_method() {
    assert_inherent_method_rejected(
        r#"trait Read { fn read(self: Self) -> Int }
struct Boxed { value: Int }
impl Boxed { @no_alloc fn read(self: Self) -> Int { 1 } }
impl Read for Boxed { fn read(self: Self) -> Int { 2 } }
fn main() effects { Console } { println(Boxed { value: 0 }.read()) }
"#,
    );
}

#[test]
fn generic_inherent_method_still_shadows_a_blanket_impl() {
    assert_inherent_method_rejected(
        r#"trait Read { fn read(self: Self) -> Int }
struct Boxed[T] { value: T }
impl[T] Boxed[T] { fn read(self: Self) -> Int { 1 } }
impl[T] Read for T { fn read(self: Self) -> Int { 2 } }
fn main() effects { Console } { println(Boxed { value: 0 }.read()) }
@test fn unused() {}
"#,
    );
}

fn assert_inherent_method_rejected(source: &str) {
    let dir = tempdir().unwrap();
    fs::write(dir.path().join("main.shiki"), source).unwrap();
    let env = &[("SHIKI_FRONTEND", "stage0")];
    let legacy = shiki(
        dir.path(),
        &["run", "main.shiki", "--pipeline", "legacy"],
        env,
    );
    assert_eq!(legacy.stdout, "1\n", "{}", legacy.stderr);
    for args in [
        &["run", "main.shiki", "--target", "jit"][..],
        &[
            "build",
            "main.shiki",
            "--target",
            "native",
            "--pipeline",
            "core",
            "-o",
            "bad.exe",
        ],
    ] {
        let r = shiki(dir.path(), args, env);
        assert_eq!(r.status, 1, "{args:?}: {} {}", r.stdout, r.stderr);
        assert!(
            r.stdout.is_empty() && r.stderr.contains("SHK-B001"),
            "{}",
            r.stderr
        );
        assert!(!dir.path().join("bad.exe").exists());
    }
}

#[test]
fn only_test_commands_root_tests() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("main.shiki");
    fs::write(&path, "@no_alloc fn hidden() -> Int { 1 }\n@test fn bad() { assert hidden() == 1 }\nfn main() effects { Console } { println(42) }").unwrap();
    let env = &[("SHIKI_FRONTEND", "stage0")];
    let run = shiki(dir.path(), &["run", "main.shiki", "--target", "jit"], env);
    assert_eq!(
        (run.status, run.stdout.as_str()),
        (0, "42\n"),
        "{}",
        run.stderr
    );
    let build = shiki(
        dir.path(),
        &[
            "build",
            "main.shiki",
            "--target",
            "native",
            "--pipeline",
            "core",
            "--release",
            "-o",
            "main.exe",
        ],
        env,
    );
    assert_eq!(build.status, 0, "{}", build.stderr);
    let out = Command::new(dir.path().join("main.exe")).output().unwrap();
    assert!(out.status.success());
    assert_eq!(out.stdout, b"42\n");
    let test = || shiki(dir.path(), &["test", "main.shiki", "--target", "jit"], env);
    let r = test();
    assert_eq!(r.status, 1, "{}", r.stderr);
    assert!(r.stderr.contains("SHK-B001"), "{}", r.stderr);
    fs::write(
        &path,
        "@no_alloc fn main() {}\n@test fn good() { assert true }",
    )
    .unwrap();
    let r = test();
    assert_eq!(r.status, 0, "{}", r.stderr);
    assert!(r.stderr.contains("1 test(s) passed"));
}

fn stage2_env() -> Option<Option<String>> {
    if cfg!(shiki_embedded_stage2) {
        Some(None)
    } else {
        std::env::var_os("SHIKI_TEST_STAGE2")
            .or_else(|| std::env::var_os("SHIKI_STAGE2_BIN"))
            .map(|p| Some(fs::canonicalize(p).unwrap().to_str().unwrap().to_owned()))
    }
}

/// `Soa[T]` and structs with defaults, which only the self-hosted compiler
/// lowers (#1070), in helpers and in tests. Multi-byte text and rewritten
/// forms come before the places of the failures.
const COLUMNS: &str = r#"pub struct Pt { pub x: Int, pub y: Int = 4 }
pub struct In { pub k: Int = 7, pub name: String = "é" }
pub struct Cfg { pub a: Int = 1, pub b: Int = 2, pub inner: In = In { k: 9, .. } }

fn points(n: Int) -> Soa[Pt] {
  let mut s: Soa[Pt] = Soa.new()
  let mut i = 0
  while i < n { s = s.push(Pt { x: i, .. }); i += 1 }
  s
}
fn deep(s: Soa[Pt], i: Int) -> Int { let é = i; s[é].x + 1 }

@test fn soa_in_a_helper() { assert points(3).len() == 3 }
@test fn soa_in_the_body() {
  let mut s: Soa[Pt] = Soa.new()
  s = s.push(Pt { x: 1, y: 2 })
  assert s[0].y == 2
}
@test fn defaults() { let c = Cfg { a: 10, .. }; assert c.a + c.b + c.inner.k == 21 }
@test fn both() effects { Console } {
  let c = Cfg { b: 5, .. }
  println("é kept until a failure")
  assert points(c.b)[4].y == c.inner.k - 5
}
@test fn fails() effects { Console } {
  let c = Cfg { a: 3, .. }; println("é"); assert c.a + points(2).len() == 6
}
@test fn traps() { let p = points(5); assert deep(p, 5) == 1 }
@test fn result() -> Result[Unit, String] {
  let c = Cfg { a: 1, .. }
  if c.a == 1 { Err("bad") } else { Ok(()) }
}
fn main() effects { Console } { println("never") }
"#;

/// The interpreter of the seed and `--target jit` with `stage` agree. The
/// seed runs its tests with a backtrace, the self-hosted runner without.
fn agree_with_stage(dir: &Path, args: &[&str], stage: &[(&str, &str)]) -> Run {
    let expected = shiki(dir, args, &[("SHIKI_FRONTEND", "stage0")]);
    let jit = shiki(dir, &[args, &["--target", "jit"]].concat(), stage);
    assert_eq!(
        (
            expected.status,
            steady(&expected.stdout),
            steady(&expected.stderr)
        ),
        (jit.status, steady(&jit.stdout), steady(&jit.stderr)),
        "{args:?}"
    );
    assert_eq!(route(&jit), ("test", "jit", "core", None), "{args:?}");
    jit
}

#[test]
fn soa_and_struct_defaults_run_as_jit_tests() {
    let Some(stage) = stage2_env() else { return };
    let env: Vec<_> = stage
        .iter()
        .map(|s| ("SHIKI_STAGE2_BIN", s.as_str()))
        .collect();
    let dir = tempdir().unwrap();
    fs::write(dir.path().join("columns.shiki"), COLUMNS).unwrap();
    let run = agree_with_stage(dir.path(), &["test", "columns.shiki"], &env);
    assert_eq!((run.status, run.stdout.as_str()), (1, "é\n"));
    for line in [
        "columns.shiki:26:50: error[SHK-R003]: assertion failed: left == right; left: 5, right: 6",
        "columns.shiki:11:51: error[SHK-R007]: index 5 out of bounds for length 5",
        "  0: deep at columns.shiki:11:51",
        "  1: traps at columns.shiki:28:46",
        "columns.shiki:29:10: error[SHK-R011]: the test returned Err(\"bad\")",
        "4 test(s) passed, 3 failed: fails, traps, result",
    ] {
        assert!(run.stderr.contains(line), "{line}\n{}", run.stderr);
    }
    let args = ["test", "columns.shiki", "--format", "json"];
    let run = agree_with_stage(dir.path(), &args, &env);
    let first: Value = serde_json::from_str(run.stderr.lines().next().unwrap()).unwrap();
    let start = COLUMNS.find("c.a + points(2)").unwrap();
    assert_eq!(first["span"]["startByte"], start, "{first}");
    let args = ["test", "columns.shiki", "--filter", "soa"];
    let run = agree_with_stage(dir.path(), &args, &env);
    assert_eq!(run.stderr, "2 test(s) passed; 5 skipped\n");

    let tensors = include_str!("fixtures/tensor_linear.shiki");
    let tensors = tensors.replace("fn main()", "@test fn solvers()");
    fs::write(dir.path().join("tensors.shiki"), tensors).unwrap();
    let args = ["test", "tensors.shiki", "--target", "jit"];
    let run = shiki(dir.path(), &args, &env);
    assert_eq!((run.status, &*run.stderr), (0, "1 test(s) passed\n"));

    // The program with vectors is lowered twice, and its text is rewritten.
    let vectors = "module deep.name\n\npub struct Pt { pub x: F64, pub y: F64 = 2.0 }\nfn sum(xs: Array[F64]) -> F64 { let a = Simd.load[F64, 4](xs, 0); Simd.fma(a, a, a).reduce_add() }\n@test fn lanes() {\n  let mut s: Soa[Pt] = Soa.new(); s = s.push(Pt { x: 1.0, .. }); assert s[0].y == 2.0\n  let v = Simd.splat[F64, 4](1.0); assert sum(v.to_array()) == 8.0\n  let w = Simd.splat[Int, 4](2); let k = dbg!(w[1]); assert f\"é {k}\" == \"é 3\"\n}\n";
    fs::write(dir.path().join("vectors.shiki"), vectors).unwrap();
    let all: Vec<_> = [("SHIKI_BACKTRACE", "0")]
        .into_iter()
        .chain(env.iter().copied())
        .collect();
    let expected = shiki(dir.path(), &["test", "vectors.shiki"], &all);
    let args = ["test", "vectors.shiki", "--target", "jit"];
    let run = shiki(dir.path(), &args, &all);
    assert_eq!((run.status, &run.stderr), (1, &expected.stderr));
    assert!(
        run.stderr
            .contains("vectors.shiki:8:61: error[SHK-R003]: assertion failed: left == right"),
        "{}",
        run.stderr
    );
}

#[test]
fn package_jit_tests_reach_every_module_and_integration_test() {
    let Some(stage) = stage2_env() else { return };
    let env: Vec<_> = stage
        .iter()
        .map(|s| ("SHIKI_STAGE2_BIN", s.as_str()))
        .collect();
    let dir = tempdir().unwrap();
    for (path, text) in [
        (
            "shiki.toml",
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2026\"\n",
        ),
        (
            "src/main.shiki",
            "import shapes.{total}\nfn main() effects { Console } { println(total(3)) }\n@test fn from_entry() { assert total(2) == 1 }\n",
        ),
        (
            "src/shapes.shiki",
            "module shapes\n\npub struct Pt { pub x: Int, pub y: Int = 4 }\n\npub fn total(n: Int) -> Int {\n  let mut s: Soa[Pt] = Soa.new()\n  let mut i = 0\n  while i < n { s = s.push(Pt { x: i, .. }); i += 1 }\n  let mut sum = 0\n  i = 0\n  while i < s.len() { sum += s[i].x; i += 1 }\n  sum\n}\n@test fn in_module() { assert total(4) == 6 }\n@test fn module_fails() { let n = total(4); assert n == 7 }\n",
        ),
        (
            // No other module imports this one.
            "src/other.shiki",
            "module other\nimport shapes.{Pt}\n@test fn alone() { let p = Pt { x: 1, .. }; assert p.y == 4 }\n",
        ),
        (
            "tests/it.shiki",
            "import app.shapes.{total}\n@test fn integration() { assert total(5) == 11 }\n",
        ),
    ] {
        let path = dir.path().join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    let run = agree_with_stage(dir.path(), &["test"], &env);
    for part in [
        "src/shapes.shiki:15:52: error[SHK-R003]",
        "tests/it.shiki:2:33: error[SHK-R003]",
        "3 test(s) passed, 2 failed: ",
    ] {
        assert!(run.stderr.contains(part), "{part}\n{}", run.stderr);
    }
}

#[test]
fn jit_test_refusals_name_what_no_lowering_supports() {
    let Some(stage) = stage2_env() else { return };
    let env: Vec<_> = stage
        .iter()
        .map(|s| ("SHIKI_STAGE2_BIN", s.as_str()))
        .collect();
    let dir = tempdir().unwrap();
    let run = |source: &str, args: &[&str]| {
        fs::write(dir.path().join("no.shiki"), source).unwrap();
        let args = [&["test", "no.shiki", "--target", "jit"][..], args].concat();
        let run = shiki(dir.path(), &args, &env);
        assert_eq!(run.status, 1, "{}", run.stderr);
        assert_eq!(route(&run).2, "unsupported");
        assert!(run.stderr.contains("SHK-B001"), "{}", run.stderr);
        assert!(!run.stderr.contains("passed"), "{}", run.stderr);
        run.stderr
    };
    let regex = "import std.regex as re\npub struct Cfg { pub a: Int = 1, pub b: Int = 2 }\n@test fn ok() { let c = Cfg { a: 1, .. }; assert c.b == 2 }\n@test fn no() { assert re.is_match(\"a+\", \"caat\").unwrap() }\n";
    let text = run(regex, &[]);
    assert!(text.starts_with("no.shiki:4:24: "), "{text}");
    // Neither lowering makes a test of this target take case values.
    let cases = "pub struct Cfg { pub a: Int = 1, pub b: Int = 2 }\n@test fn ok() { let c = Cfg { a: 1, .. }; assert c.b == 2 }\n@test(cases = [1, 2]) fn each(n: Int) { assert n > 0 }\n";
    let text = run(cases, &[]);
    assert!(text.starts_with("no.shiki:3:26: "), "{text}");
    let text = run(COLUMNS, &["--pipeline", "legacy"]);
    assert!(text.contains("--pipeline legacy"), "{text}");
}

/// The same on a plain Stage 0 build, which interprets the compiler in the
/// source tree: some minutes without optimization.
#[test]
#[ignore = "interprets the self-hosted compiler"]
fn soa_and_struct_defaults_run_as_jit_tests_on_a_stage0_build() {
    let dir = tempdir().unwrap();
    fs::write(dir.path().join("columns.shiki"), COLUMNS).unwrap();
    let env = [("SHIKI_FRONTEND", "stage0")];
    let run = agree_with_stage(dir.path(), &["test", "columns.shiki"], &env);
    assert!(
        run.stderr.contains("4 test(s) passed, 3 failed"),
        "{}",
        run.stderr
    );
}

#[test]
fn tensor_linear_algebra_matches_and_releases_results() {
    let Some(stage) = stage2_env() else { return };
    let dir = tempdir().unwrap();
    fs::write(
        dir.path().join("main.shiki"),
        include_str!("fixtures/tensor_linear.shiki"),
    )
    .unwrap();
    let expected = shiki(
        dir.path(),
        &["run", "main.shiki", "--pipeline", "legacy"],
        &[],
    );
    assert_eq!(expected.status, 0, "{}", expected.stderr);
    assert!(expected.stdout.starts_with("11\n1\n"));
    let mut env = vec![("SHIKI_NATIVE_COUNTS", "full")];
    if let Some(stage) = stage.as_deref() {
        env.push(("SHIKI_STAGE2_BIN", stage));
    }
    for target in ["native", "jit"] {
        let out = shiki(
            dir.path(),
            &[
                "run",
                "main.shiki",
                "--target",
                target,
                "--pipeline",
                "core",
            ],
            &env,
        );
        assert_eq!(out.status, 0, "{target}: {}", out.stderr);
        assert_eq!(out.stdout, expected.stdout, "{target}");
        assert_eq!(route(&out), ("run", target, "core", None));
        balanced(&out.stderr);
    }
}

#[test]
fn plot_export_formats_use_native_core_by_default() {
    let Some(stage) = stage2_env() else { return };
    let dir = tempdir().unwrap();
    let cache = dir.path().join("build-cache");
    let mut env = vec![("SHIKI_CACHE_DIR", cache.to_str().unwrap())];
    if let Some(stage) = stage.as_deref() {
        env.push(("SHIKI_STAGE2_BIN", stage));
    }
    fs::write(
        dir.path().join("main.shiki"),
        include_str!("fixtures/plot_export_formats.shiki"),
    )
    .unwrap();
    let run = |args: &[&str]| {
        let r = shiki(dir.path(), args, &env);
        assert_eq!(r.status, 0, "{args:?}: {}", r.stderr);
        r
    };
    let expected = run(&["run", "main.shiki", "--target", "interpreter"]).stdout;
    assert_eq!(expected, "pdf=5380 eps=592 png=2384\n");
    let legacy = run(&[
        "run",
        "main.shiki",
        "--target",
        "native",
        "--pipeline",
        "legacy",
    ]);
    assert_eq!(legacy.stdout, expected);
    let native = run(&["run", "main.shiki", "--target", "native"]);
    assert_eq!(route(&native), ("run", "native", "core", None));
    assert_eq!(native.stdout, expected);
}

#[test]
fn plot_export_png_matches_the_interpreter_on_native_and_jit() {
    // As in selfhost_routes, exercise both standalone and embedded distributions.
    let Some(stage) = stage2_env() else { return };
    let env = stage.as_deref().map(|s| ("SHIKI_STAGE2_BIN", s));
    let dir = tempdir().unwrap();
    let dir = dir.path();
    let source = include_str!("fixtures/plot_export_png.shiki");
    let run = |args: &[&str]| {
        let r = shiki(dir, args, env.as_slice());
        assert_eq!(r.status, 0, "{args:?}: {}", r.stderr);
        r
    };
    let native = |args: &[&str]| {
        let r = run(&[
            "build",
            "main.shiki",
            "--target",
            "native",
            "--release",
            "--pipeline",
            "core",
            "-o",
            "plot.exe",
        ]);
        assert_eq!(route(&r).2, "core");
        let out = Command::new(dir.join("plot.exe"))
            .current_dir(dir)
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        out.stdout
    };
    let jit = || {
        let r = run(&["run", "main.shiki", "--target", "jit", "--pipeline", "core"]);
        assert_eq!(route(&r).2, "core");
        r.stdout
    };
    let write = |src: &str| fs::write(dir.join("main.shiki"), src).unwrap();
    // The exact issue example discards its bytes. Repeat it with observable
    // output so neither a swallowed Err nor a broken encoder can pass.
    write(source);
    assert!(native(&[]).is_empty());
    assert!(jit().is_empty());
    let observable = source
        .replace("String] {", "String] effects { Console } {")
        .replace("let _ =", "let png =")
        .replace("  Ok(())", "  println(png.to_array())\n  Ok(())");
    write(&observable);
    let expected = run(&[
        "run",
        "main.shiki",
        "--target",
        "interpreter",
        "--pipeline",
        "legacy",
    ])
    .stdout;
    let bytes: Vec<u8> = serde_json::from_str(&expected).unwrap();
    assert!(bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
    assert_eq!(native(&[]), expected.as_bytes());
    assert_eq!(jit(), expected);

    // Windows native Fs supports reading. Check the complete PNG within
    // the async program without adding Console to its effect row.
    let svg = source
        .lines()
        .find_map(|s| s.strip_prefix("  let svg = "))
        .unwrap();
    fs::write(
        dir.join("input.svg"),
        serde_json::from_str::<String>(svg).unwrap(),
    )
    .unwrap();
    fs::write(dir.join("expected.png"), bytes).unwrap();
    write(
        &source
            .replace("fn main()", "async fn main()")
            .replace("String] {", "String] effects { Async, FileSystem } {")
            .replace(svg, "await Fs.read_text(\"input.svg\")?")
            .replace("let _ =", "let png =")
            .replace(
                "  Ok(())",
                r#"  let expected = await Fs.read_bytes("expected.png")?
  if png.to_array() != expected { return Err("PNG mismatch") }
  Ok(())"#,
            ),
    );
    fs::write(
        dir.join("read.json"),
        r#"{"files":{"root":".","allow":["read"]}}"#,
    )
    .unwrap();
    assert!(native(&["--policy", "read.json"]).is_empty());
}

#[test]
fn passing_programs_agree() {
    let dir = tempdir().unwrap();
    fs::write(dir.path().join("pass.shiki"), PASSING).unwrap();
    for format in [&[][..], &["--format", "json"]] {
        let run = agree(dir.path(), &[&["run", "pass.shiki"][..], format].concat());
        assert_eq!((run.status, run.stderr.as_str()), (0, ""));
        let run = agree(dir.path(), &[&["test", "pass.shiki"][..], format].concat());
        assert_eq!(run.status, 0);
        assert_eq!(route(&run).0, "test");
    }
    let run = shiki(dir.path(), &["test", "pass.shiki", "--target", "jit"], &[]);
    assert_eq!(run.stderr, "3 test(s) passed\n");
    let run = agree(
        dir.path(),
        &["test", "pass.shiki", "--filter", "loc", "--format", "json"],
    );
    assert!(run.stdout.contains("\"skipped\":2"), "{}", run.stdout);
}

#[test]
fn failures_agree_on_code_message_span_and_backtrace() {
    let dir = tempdir().unwrap();
    let failing = format!(
        "{CHOOSE}fn flip(b: Bool) -> Bool {{ if b {{ false }} else {{ true }} }}\r\n\
         fn spin(x: Int) -> Int {{ spin(x + 1) }}\r\n\
         fn div(a: Int, b: Int) -> Int {{ a / b }}\r\n\
         @test fn holds() {{ assert flip(false) }}\r\n\
         @test fn asserts() {{ assert flip(true) }}\r\n\
         @test fn overflows() {{ let r = choose(false, 1, 2); let s = choose(true, Int.MAX, 1) }}\r\n\
         @test fn divides() {{ let r = div(1, 0) }}\r\n\
         @test fn negates() {{ let r = div(Int.MIN, -1) }}\r\n\
         @test fn deep() {{ let r = spin(0) }}\r\n"
    );
    fs::write(dir.path().join("fail.shiki"), &failing).unwrap();
    let run = agree(dir.path(), &["test", "fail.shiki"]);
    assert_eq!(run.status, 1);
    assert!(
        run.stderr
            .ends_with("1 test(s) passed, 5 failed: asserts, overflows, divides, negates, deep\n"),
        "{}",
        run.stderr
    );
    let run = agree(dir.path(), &["test", "fail.shiki", "--format", "json"]);
    let lines = [&*run.stderr, &run.stdout]
        .concat()
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap())
        .collect::<Vec<_>>();
    let byte = |s: &str| failing.find(s).unwrap();
    let expect = [
        ("asserts", "SHK-R003", "assertion failed", "flip(true)"),
        ("overflows", "SHK-R001", "integer overflow", "a + b"),
        ("divides", "SHK-R002", "division by zero", "a / b"),
        ("negates", "SHK-R001", "integer overflow", "a / b"),
        ("deep", "SHK-R005", "call depth limit exceeded", "spin"),
    ];
    for (line, (test, code, message, at)) in lines.iter().zip(expect) {
        assert_eq!(
            (
                line["test"].as_str(),
                line["code"].as_str(),
                line["message"].as_str()
            ),
            (Some(test), Some(code), Some(message))
        );
        assert_eq!(line["span"]["startByte"], byte(at), "{test}");
        assert_eq!(line["span"]["endByte"], byte(at) + at.len(), "{test}");
    }
    // Byte offsets count the BOM, CRLF and the Japanese comment.
    assert!(byte("a + b") > "// 分岐で選ばれた加算だけが溢れる".chars().count());
    let frames = |i: usize| {
        lines[i]["backtrace"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| f["function"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(frames(1), ["choose", "overflows"]);
    assert_eq!(frames(2), ["div", "divides"]);
    assert_eq!(lines.last().unwrap()["failed"], 5);

    for (body, code) in [
        ("let r = choose(true, Int.MAX, 1)", "SHK-R001"),
        ("let r = div(7, 0)", "SHK-R002"),
        ("let r = spin(0)", "SHK-R005"),
    ] {
        fs::write(
            dir.path().join("main.shiki"),
            format!("{failing}fn main() {{ {body} }}\r\n"),
        )
        .unwrap();
        for format in [&[][..], &["--format=json"]] {
            let run = agree(dir.path(), &[&["run", "main.shiki"][..], format].concat());
            assert_eq!(run.status, 1);
            assert!(run.stderr.contains(code), "{}", run.stderr);
        }
    }
}

#[test]
fn unsupported_programs_are_refused_before_anything_runs() {
    let dir = tempdir().unwrap();
    let src = "@no_alloc fn limited() -> Int { 1 }\n@test fn first() { assert true }\n@test fn second() { assert limited() == 1 }\n";
    fs::write(dir.path().join("cmp.shiki"), src).unwrap();
    for format in [&[][..], &["--format", "json"]] {
        let run = shiki(
            dir.path(),
            &[&["test", "cmp.shiki", "--target", "jit"][..], format].concat(),
            &[],
        );
        assert_eq!(run.status, 1);
        assert!(run.stderr.contains("SHK-B001"), "{}", run.stderr);
        // No test ran, so no summary counts one as passed.
        assert!(!run.stderr.contains("passed"), "{}", run.stderr);
        assert_eq!(
            route(&run),
            ("test", "jit", "unsupported", Some("core_unsupported"))
        );
        if !format.is_empty() {
            let d: Value = serde_json::from_str(run.stderr.trim()).unwrap();
            let start = src.find("limited").unwrap();
            assert_eq!(d["span"]["startByte"], start);
            assert_eq!(d["span"]["endByte"], start + "limited".len());
        }
    }
    // The interpreter still runs both tests.
    let run = shiki(dir.path(), &["test", "cmp.shiki"], &[]);
    assert_eq!((run.status, run.stderr.as_str()), (0, "2 test(s) passed\n"));

    fs::write(
        dir.path().join("text.shiki"),
        "fn main() effects { Console } { println(1.5) }\n",
    )
    .unwrap();
    for pipeline in [&[][..], &["--pipeline", "core"], &["--pipeline", "auto"]] {
        let run = shiki(
            dir.path(),
            &[&["run", "text.shiki", "--target", "jit"][..], pipeline].concat(),
            &[],
        );
        assert_eq!((run.status, run.stdout.as_str()), (0, "1.5\n"));
        assert_eq!(route(&run).2, "core");
    }
    let run = shiki(
        dir.path(),
        &[
            "run",
            "text.shiki",
            "--target",
            "jit",
            "--pipeline",
            "legacy",
        ],
        &[],
    );
    assert_eq!((run.status, run.stdout.as_str()), (1, ""));
    assert!(run.stderr.contains("SHK-B001"), "{}", run.stderr);
    assert!(run.stderr.contains("--pipeline legacy"), "{}", run.stderr);
    assert_eq!(
        route(&run),
        (
            "run",
            "jit",
            "unsupported",
            Some("legacy_pipeline_unsupported")
        )
    );

    // Entry-point validation records unsupported rather than core.
    for (name, src) in [
        ("no_main.shiki", "fn helper() -> Int { 1 }\n"),
        ("cli_main.shiki", "fn main(x: Int) { let y = x + 1 }\n"),
    ] {
        fs::write(dir.path().join(name), src).unwrap();
        let run = shiki(dir.path(), &["run", name, "--target", "jit"], &[]);
        assert_eq!((run.status, run.stdout.as_str()), (1, ""), "{name}");
        assert!(run.stderr.contains("SHK-B001"), "{name}: {}", run.stderr);
        assert_eq!(
            route(&run),
            ("run", "jit", "unsupported", Some("core_unsupported")),
            "{name}"
        );
    }

    // Test attributes and Option test results are refused and recorded as unsupported.
    for (name, src) in [
        (
            "attrs.shiki",
            "@test fn plain() { () }\n@test(timeout_ms = 50) fn timed() { () }\n",
        ),
        ("opt.shiki", "@test fn maybe() -> Option[Unit] { None }\n"),
    ] {
        fs::write(dir.path().join(name), src).unwrap();
        let run = shiki(dir.path(), &["test", name, "--target", "jit"], &[]);
        assert_eq!(run.status, 1, "{name}");
        assert!(run.stderr.contains("SHK-B001"), "{name}: {}", run.stderr);
        assert!(!run.stderr.contains("passed"), "{name}: {}", run.stderr);
        assert_eq!(
            route(&run),
            ("test", "jit", "unsupported", Some("core_unsupported")),
            "{name}"
        );
    }
}

#[test]
fn routes_and_the_forced_fallback_hook() {
    let dir = tempdir().unwrap();
    fs::write(dir.path().join("pass.shiki"), PASSING).unwrap();
    let run = shiki(
        dir.path(),
        &["run", "pass.shiki", "--target", "jit", "--pipeline", "core"],
        &[],
    );
    assert_eq!(route(&run), ("run", "jit", "core", None));
    let run = shiki(
        dir.path(),
        &["run", "pass.shiki", "--target", "jit", "--pipeline", "core"],
        &[("SHIKI_TEST_FORCE_LEGACY_FALLBACK", "1")],
    );
    assert_eq!(run.status, 0);
    assert_eq!(
        route(&run),
        (
            "run",
            "jit",
            "legacy_fallback",
            Some("forced_legacy_fallback")
        )
    );
    // shiki test --target jit accepts --pipeline and SHIKI_PIPELINE, and its
    // forced fallback runs the interpreter test runner rather than main().
    let run = shiki(
        dir.path(),
        &[
            "test",
            "pass.shiki",
            "--target",
            "jit",
            "--pipeline",
            "core",
        ],
        &[],
    );
    assert_eq!((run.status, run.stderr.as_str()), (0, "3 test(s) passed\n"));
    assert_eq!(route(&run), ("test", "jit", "core", None));

    let run = shiki(
        dir.path(),
        &["test", "pass.shiki", "--target", "jit"],
        &[("SHIKI_PIPELINE", "core")],
    );
    assert_eq!((run.status, run.stderr.as_str()), (0, "3 test(s) passed\n"));
    assert_eq!(route(&run), ("test", "jit", "core", None));

    let run = shiki(
        dir.path(),
        &[
            "test",
            "pass.shiki",
            "--target",
            "jit",
            "--pipeline",
            "core",
        ],
        &[("SHIKI_TEST_FORCE_LEGACY_FALLBACK", "1")],
    );
    assert_eq!((run.status, run.stderr.as_str()), (0, "3 test(s) passed\n"));
    assert_eq!(
        route(&run),
        (
            "test",
            "jit",
            "legacy_fallback",
            Some("forced_legacy_fallback")
        )
    );

    for (args, env) in [
        (
            &[
                "test",
                "pass.shiki",
                "--target",
                "jit",
                "--pipeline",
                "legacy",
            ][..],
            &[][..],
        ),
        (
            &["test", "pass.shiki", "--target", "jit"][..],
            &[("SHIKI_PIPELINE", "legacy")][..],
        ),
    ] {
        let run = shiki(dir.path(), args, env);
        assert_eq!((run.status, run.stdout.as_str()), (1, ""));
        assert!(run.stderr.contains("SHK-B001"), "{}", run.stderr);
        assert_eq!(
            route(&run),
            (
                "test",
                "jit",
                "unsupported",
                Some("legacy_pipeline_unsupported")
            )
        );
    }

    // Plain shiki test without --target jit still ignores SHIKI_PIPELINE.
    let plain = shiki(
        dir.path(),
        &["test", "pass.shiki"],
        &[("SHIKI_PIPELINE", "fast")],
    );
    assert_eq!(
        (plain.status, plain.stderr.as_str()),
        (0, "3 test(s) passed\n")
    );

    // The default run of a program with assert still falls back to the
    // evaluator: the Phase 0 VM subset leaves assert out.
    fs::write(dir.path().join("vm.shiki"), "fn main() { assert true }\n").unwrap();
    let run = shiki(dir.path(), &["run", "vm.shiki"], &[]);
    assert_eq!(
        route(&run),
        (
            "run",
            "interpreter",
            "legacy_fallback",
            Some("core_unsupported")
        )
    );
}

#[test]
fn usage_errors() {
    let dir = tempdir().unwrap();
    fs::write(dir.path().join("pass.shiki"), PASSING).unwrap();
    for args in [
        &["build", "pass.shiki", "--target", "jit"][..],
        &[
            "test",
            "pass.shiki",
            "--target",
            "jit",
            "--coverage-lcov",
            "x.info",
        ],
        &["test", "pass.shiki", "--target", "wasm"],
        &["test", "pass.shiki", "--target", "jit", "--watch"],
        &["test", "pass.shiki", "--pipeline", "core"],
        &["run", "pass.shiki", "--target", "jit", "--", "arg"],
    ] {
        let run = shiki(dir.path(), args, &[]);
        assert_eq!(run.status, 2, "{args:?}: {}", run.stderr);
        assert!(run.trace.is_empty());
    }
}

#[test]
fn timings_are_separated() {
    let dir = tempdir().unwrap();
    fs::write(dir.path().join("pass.shiki"), PASSING).unwrap();
    let file = dir.path().join("timings.jsonl");
    let env = [
        ("SHIKI_JIT_TIMINGS", file.to_str().unwrap()),
        ("SHIKI_JIT_ITERATIONS", "7"),
    ];
    for command in ["run", "test"] {
        let run = shiki(
            dir.path(),
            &[command, "pass.shiki", "--target", "jit"],
            &env,
        );
        assert_eq!(run.status, 0, "{}", run.stderr);
    }
    let lines = fs::read_to_string(&file).unwrap();
    let records = lines
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(records.len(), 2);
    for (record, command) in records.iter().zip(["run", "test"]) {
        assert_eq!(record["command"], command);
        assert_eq!(record["target"], "jit");
        for field in [
            "frontendUs",
            "lowerUs",
            "codegenUs",
            "executionUs",
            "processUs",
        ] {
            let v = record[field].as_f64().unwrap();
            assert!(v.is_finite() && v >= 0.0, "{field}: {record}");
        }
        assert!(record["codegenUs"].as_f64().unwrap() > 0.0);
        assert!(
            record["processUs"].as_f64().unwrap()
                >= record["frontendUs"].as_f64().unwrap() + record["codegenUs"].as_f64().unwrap()
        );
    }
    assert_eq!(records[0]["iterations"], 7);
    let median = records[0]["iterationMedianUs"].as_f64().unwrap();
    let p95 = records[0]["iterationP95Us"].as_f64().unwrap();
    assert!(median.is_finite() && 0.0 <= median && median <= p95);
    // Only run repeats main; tests run once each.
    assert_eq!(records[1]["iterations"], 0);
    assert!(records[1]["iterationMedianUs"].is_null());
}

#[test]
fn comparison_assertions_and_cancellation() {
    let dir = tempdir().unwrap();
    fs::write(dir.path().join("check.shiki"),"@test fn sum() { assert 1 + 1 == 2 }\n@test fn bad() { let a = [1, 2]\n assert a[0] + a[1] == 4 }").unwrap();
    for format in [&[][..], &["--format", "json"]] {
        let result = agree(dir.path(), &[&["test", "check.shiki"][..], format].concat());
        assert!(
            result.stderr.contains("left: 3, right: 4"),
            "{}",
            result.stderr
        );
    }
    fs::write(
        dir.path().join("loop.shiki"),
        "@test fn spins() { let a = [1]\n defer { let v = a[0] }\n loop {} }",
    )
    .unwrap();
    let result = agree(dir.path(), &["test", "loop.shiki", "--timeout-ms", "10"]);
    assert!(result.stderr.contains("SHK-R009"), "{}", result.stderr);
}

#[test]
fn phase_1c_programs_as_tests() {
    let dir = tempdir().unwrap();
    let cases =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../shiki-interpreter/tests/native_cases");
    for case in fs::read_dir(cases).unwrap() {
        let path = case.unwrap().path();
        if path.extension().and_then(|s| s.to_str()) != Some("shiki") {
            continue;
        }
        let source = fs::read_to_string(&path)
            .unwrap()
            .replace("fn main()", "@test fn main()");
        let name = path.file_name().unwrap().to_str().unwrap();
        fs::write(dir.path().join(name), source).unwrap();
        agree(dir.path(), &["test", name]);
        agree(dir.path(), &["test", name, "--format", "json"]);
    }
}

#[test]
fn full_counts_only_instrument_emitted_operations_on_request() {
    let dir = tempdir().unwrap();
    fs::write(
        dir.path().join("main.shiki"),
        "fn step(x: Int) -> Int { if x < 10 { x + 2 } else { x - 2 } }\n\
         fn main() effects { Console } { let xs = [1, 2]; println(step(step(xs[0]))) }",
    )
    .unwrap();
    for flag in ["0", "1"] {
        let run = shiki(
            dir.path(),
            &["run", "main.shiki", "--target", "jit"],
            &[
                ("SHIKI_OPT_DISABLE", "inline"),
                ("SHIKI_NATIVE_COUNTS", "full"),
                ("SHIKI_NATIVE_INSTRUMENT", flag),
            ],
        );
        assert_eq!(run.status, 0, "{}", run.stderr);
        assert_eq!(run.stdout, "5\n");
        let line = run
            .stderr
            .lines()
            .find(|l| l.starts_with("native_counts "))
            .unwrap();
        let count = |key: &str| {
            line.split_ascii_whitespace()
                .find_map(|pair| pair.strip_prefix(key))
                .unwrap()
                .parse::<usize>()
                .unwrap()
        };
        assert_eq!(count("frame_count="), 1);
        assert_eq!(count("alloc_count="), 1);
        // A small integer literal initializes both inline lanes directly.
        // Only the two-cursor console traversal needs zeroing (64B Cursor).
        assert_eq!(count("inline_count="), 1);
        assert_eq!(count("calloc_bytes="), 2 * 64);
        let enabled = usize::from(flag == "1");
        assert_eq!(count("frameless_count="), 2 * enabled);
        // Two array items, the printed value and the Unit result of main.
        // The Unit result of println shares a Slot (#609), so it is a
        // constant instead of a reload, and main stores it to return it.
        assert_eq!(count("sync_count="), 4 * enabled);
        assert_eq!(count("reload_count="), 0);
    }
}
