//! ADR 0410. Exercise the default interpreter and Core without host fallback.
#![cfg(not(target_family = "wasm"))]

use std::{fs, path::Path, process::Command};

const BODY: &str = include_str!("typed_handlers/simple.shiki");
const FIELD: &str = include_str!("typed_handlers/field.shiki");
const ROUTER: &str = include_str!("typed_handlers/router.shiki");
const SYNC: &str = include_str!("typed_handlers/sync.shiki");

const IMPL_CODEC: &str = r#"trait Handler { fn call(self: Self, raw: String) -> Result[Unit, String] }
struct Adapter[T] { marker: Option[T] }
fn decode[T: Codec](raw: String) -> Result[T, String] { Json.decode(raw) }
impl[T: Codec] Handler for Adapter[T] {
  fn call(self: Self, raw: String) -> Result[Unit, String] {
    let _ = decode[T](raw)?
    Ok(())
  }
}
fn main() effects { Console } {
  let h: Adapter[Int] = Adapter { marker: None }
  let s: Adapter[String] = Adapter { marker: None }
  println(h.call("42").is_ok())
  println(s.call("42").is_err())
}
"#;

fn command(dir: &Path, seed: bool) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_shiki"));
    cmd.current_dir(dir)
        .env("SHIKI_CACHE_DIR", dir.join("cache"));
    for name in [
        "SHIKI_FRONTEND",
        "SHIKI_STAGE2_BIN",
        "SHIKI_TEST_EMITTER",
        "SHIKI_PIPELINE",
        "SHIKI_STAGE2_HANDOFF",
        "SHIKI_TEST_FORCE_LEGACY_FALLBACK",
    ] {
        cmd.env_remove(name);
    }
    if seed {
        cmd.env("SHIKI_FRONTEND", "stage0");
    } else if let Some(bin) = stage() {
        cmd.env("SHIKI_STAGE2_BIN", bin);
    }
    cmd
}

fn stage() -> Option<std::path::PathBuf> {
    std::env::var_os("SHIKI_TEST_STAGE2")
        .or_else(|| std::env::var_os("SHIKI_STAGE2_BIN"))
        .map(|path| fs::canonicalize(path).unwrap())
}

#[test]
fn seed_fails_closed() {
    let dir = tempfile::tempdir().unwrap();
    for (src, reason) in [
        (BODY, "Codec-bound method"),
        (IMPL_CODEC, "Codec-bound method"),
        (FIELD, "async callback field"),
        (SYNC, "generic impl bound"),
    ] {
        fs::write(dir.path().join("main.shiki"), src).unwrap();
        for action in ["check", "run"] {
            let out = command(dir.path(), true)
                .args([action, "main.shiki"])
                .output()
                .unwrap();
            let err = String::from_utf8_lossy(&out.stderr);
            assert!(
                !out.status.success()
                    && out.stdout.is_empty()
                    && err.contains("SHK-B002")
                    && err.contains(reason),
                "{action} {reason}: {err}"
            );
        }
    }
}

#[test]
fn associated_output_uses_the_declared_operator_bound() {
    if !cfg!(shiki_embedded_stage2) && stage().is_none() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    fs::write(
        dir.join("main.shiki"),
        r#"struct Vec2 { x: F64, y: F64 }
impl Mul[Vec2] for F64 {
  type Output = Vec2
  fn mul(self: F64, v: Vec2) -> Vec2 { Vec2 { x: self * v.x, y: self * v.y } }
}
fn sum2[T: Add](a: T, b: T) -> T.Output { a + b }
fn main() effects { Console } { println(sum2(1.5, 2.25)) }
"#,
    )
    .unwrap();
    let build = command(dir, false)
        .args([
            "build",
            "main.shiki",
            "--target",
            "native",
            "--pipeline",
            "core",
            "-o",
            "sum.exe",
        ])
        .output()
        .unwrap();
    assert!(build.status.success(), "{build:?}");
    let run = Command::new(dir.join("sum.exe")).output().unwrap();
    assert!(run.status.success(), "{run:?}");
    assert_eq!(run.stdout, b"3.75\n");
}

#[test]
fn typed_handlers() {
    if !cfg!(shiki_embedded_stage2) && stage().is_none() {
        eprintln!("skipping (no Stage 2 binary)");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("context.shiki"),
        r#"module context
pub struct Context { pub body: String }
impl Context {
  pub fn json_body[T: Codec](self: Self) -> Result[T, String] { Json.decode(self.body) }
}
"#,
    )
    .unwrap();
    fs::write(
        dir.path().join("users.shiki"),
        r#"module users
import context
struct Input { value: Int }
pub fn read() -> Int {
  let ctx = context.Context { body: "{\"value\":42}" }
  ctx.json_body[Input]().unwrap().value
}
"#,
    )
    .unwrap();
    let unrelated = format!(
        "{ROUTER}{}",
        r#"struct Other {}
impl Other {
  async fn run(self: Self) -> Int effects { Async, Clock } { let _ = await Task.sleep(1); 0 }
  async fn call(self: Self) -> Int effects { Async, Clock } { let _ = await Task.sleep(1); 0 }
  async fn handle(self: Self) -> Int effects { Async, Clock } { let _ = await Task.sleep(1); 0 }
}
"#
    );
    let csv = BODY
        .replace("fn main", "struct Row { value: Int }\nfn main")
        .replace(
            "println(ctx.json_body[Int]())",
            r#"println(ctx.json_body[Int]())
  let rows: Result[Array[Row], String] = Csv.decode("value\n17\n")
  println(rows.unwrap()[0].value)"#,
        );
    let prelude = BODY.replace(
        "println(ctx.json_body[Int]())",
        "println(ctx.json_body[Int]())\n  println(Char.from_int(65))",
    );
    for (name, src, expected) in [
        (
            "private DTO",
            r#"import users
fn main() effects { Console } { println(users.read()) }
"#,
            "42\n",
        ),
        (
            "trait default",
            r#"trait Enc {
  fn enc[T: Codec](self: Self, v: T) -> Result[String, String] { Json.encode(v) }
}
struct X {}
impl Enc for X {}
fn main() effects { Console } {
  let x = X {}
  println(x.enc[Int](42).unwrap())
}
"#,
            "42\n",
        ),
        ("csv", csv.as_str(), "Ok(42)\n17\n"),
        ("prelude", prelude.as_str(), "Ok(42)\nSome('A')\n"),
        ("unrelated", unrelated.as_str(), "Ada\n42\non\nbad body\n"),
        (
            "library",
            r#"import context
struct Input { value: Int }
fn main() effects { Console } {
  let ctx = context.Context { body: "{\"value\":42}" }
  println(ctx.json_body[Input]().unwrap().value)
}
"#,
            "42\n",
        ),
        ("body", BODY, "Ok(42)\n"),
        ("impl codec", IMPL_CODEC, "true\ntrue\n"),
        (
            "impl user static bound",
            r#"trait Value { fn value(self: Self) -> Int }
trait Key { fn key() -> Int }
impl Key for Int { fn key() -> Int { 42 } }
struct Adapter[T] { marker: Option[T] }
fn read[T: Key]() -> Int { T.key() }
impl[T: Key] Value for Adapter[T] {
  fn value(self: Self) -> Int { read[T]() }
}
fn main() effects { Console } {
  let h: Adapter[Int] = Adapter { marker: None }
  println(h.value())
}
"#,
            "42\n",
        ),
        (
            "impl static bounds",
            r#"trait Value { fn value(self: Self) -> Int }
trait Key { fn key(self: Self) -> Int }
impl Key for Int { fn key(self: Self) -> Int { self } }
struct Adapter[T] { marker: Option[T] }
fn read[T: Parse + Default + Key](raw: String) -> Int {
  raw.parse[T]().unwrap_or(T.default()).key()
}
impl[T: Parse + Default + Key] Value for Adapter[T] {
  fn value(self: Self) -> Int { read[T]("42") }
}
fn main() effects { Console } {
  let h: Adapter[Int] = Adapter { marker: None }
  println(h.value())
}
"#,
            "42\n",
        ),
        (
            "formats",
            include_str!("typed_handlers/formats.shiki"),
            "13\n13\n13\n",
        ),
        ("stored", FIELD, "42\n43\n"),
        ("sync", SYNC, "42\n"),
        ("router", ROUTER, "Ada\n42\non\nbad body\n"),
        // The stored handler requires dynamic dispatch and the path matcher
        // exchanges a pattern packet through std.wire (#873).
        (
            "http router",
            include_str!("typed_handlers/http_router.shiki"),
            "200\nHello Ada\n404\nmissing\n",
        ),
    ] {
        fs::write(dir.path().join("main.shiki"), src).unwrap();
        for args in [
            &["check", "main.shiki"][..],
            &["run", "--pipeline", "auto", "main.shiki"],
            &[
                "build",
                "--target",
                "native",
                "--pipeline",
                "core",
                "main.shiki",
                "-o",
                "app",
            ],
        ] {
            let trace = dir.path().join(format!("{name}-{}.jsonl", args[0]));
            let out = command(dir.path(), false)
                .env("SHIKI_PIPELINE_TRACE", &trace)
                .args(args)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "{name} {args:?}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            if args[0] != "check" {
                let row: serde_json::Value =
                    serde_json::from_slice(&fs::read(trace).unwrap()).unwrap();
                assert_eq!(row["frontend"], "stage2", "{name}: {row}");
                assert_eq!(row["actualRoute"], "core", "{name}: {row}");
            }
            if args[0] == "run" {
                assert_eq!(String::from_utf8_lossy(&out.stdout), expected, "{name}");
            }
        }
        let out = Command::new(dir.path().join("app")).output().unwrap();
        assert!(
            out.status.success(),
            "{name}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            expected,
            "{name} native"
        );
        // The Core JS backend has no provider for the pattern packets.
        if name == "http router" {
            continue;
        }
        let js = command(dir.path(), false)
            .args(["run", "--target", "js", "main.shiki"])
            .output()
            .unwrap();
        assert!(
            js.status.success(),
            "{name} js: {}",
            String::from_utf8_lossy(&js.stderr)
        );
        assert_eq!(String::from_utf8_lossy(&js.stdout), expected, "{name} js");
    }
}

#[test]
fn rejected_before_execution() {
    if !cfg!(shiki_embedded_stage2) && stage().is_none() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    for (src, code, detail) in [
        (
            r#"trait Named { fn handle(self: Self, x: Int) -> Int { x * 100 } }
struct Route { handle: async fn(Int) -> Int effects { Async } }
impl Named for Route {}
fn main() {}
"#
            .into(),
            "SHK-T007",
            "field",
        ),
        (
            r#"trait Named { fn handle(self: Self, x: Int) -> Int { x * 100 } }
struct Route { handle: async fn(Int) -> Int effects { Async } }
impl[T] Named for T {}
fn main() {}
"#
            .into(),
            "SHK-T007",
            "field",
        ),
        (
            r#"enum E { V { handle: async fn(Int) -> Int effects { Async } } }
"#
            .into(),
            "SHK-P001",
            "expected",
        ),
        (
            IMPL_CODEC.replace("impl[T: Codec]", "impl[T]"),
            "SHK-T007",
            "Codec",
        ),
        (
            BODY.replace("json_body[Int]", "json_body[Map[Int, Int]]"),
            "SHK-T007",
            "Codec",
        ),
        (
            SYNC.replace("value: 21", "value: true"),
            "SHK-T007",
            "Handler",
        ),
        (
            ROUTER.replace("post_json[Input]", "post_json[Update]"),
            "SHK-T001",
            "Update",
        ),
        (
            FIELD.replace(
                "plus(x: Int) -> Int effects { Async }",
                "plus(x: Int) -> Int effects { Async, Console }",
            ),
            "SHK-E001",
            "Console",
        ),
        (
            FIELD.replace("await r.handle", "r.handle"),
            "SHK-E002",
            "await",
        ),
        (
            FIELD
                .replace("let offset = 3", "let offset = fn(n: Int) { n }")
                .replace("x + offset", "offset(x)"),
            "SHK-T007",
            "Send",
        ),
        (
            SYNC.replace("dyn Handler", "dyn Handler + Sync")
                .replace("struct Twice {}", "struct Twice { f: fn(Int) -> Int }")
                .replace("Twice {}", "Twice { f: fn(x: Int) { x } }"),
            "SHK-T007",
            "Sync",
        ),
    ] {
        fs::write(dir.path().join("main.shiki"), &src).unwrap();
        let out = command(dir.path(), false)
            .args(["check", "main.shiki"])
            .output()
            .unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success() && err.contains(code) && err.contains(detail),
            "expected {code} {detail}: {err}"
        );
    }
}

#[test]
fn codec_suite_without_main() {
    if !cfg!(shiki_embedded_stage2) && stage().is_none() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("main.shiki"),
        r#"struct Context { body: String }
impl Context {
  fn json_body[T: Codec](self: Self) -> Result[T, String] { Json.decode(self.body) }
}
@test fn first() { assert false }
@test fn decode() {
  let ctx = Context { body: "42" }
  assert ctx.json_body[Int]() == Ok(42)
}
@bench fn measure() {
  let ctx = Context { body: "42" }
  assert ctx.json_body[Int]() == Ok(42)
}
"#,
    )
    .unwrap();
    for (args, name) in [
        (
            &["test", "main.shiki", "--filter", "decode", "--format=json"][..],
            "decode",
        ),
        (
            &["bench", "main.shiki", "--iterations", "1", "--warmup", "0"],
            "measure",
        ),
    ] {
        let out = command(dir.path(), false).args(args).output().unwrap();
        let report = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            out.status.success() && report.contains(name),
            "{args:?}: {report}"
        );
        if args[0] == "test" {
            let summary: serde_json::Value = serde_json::from_str(&report).unwrap();
            assert_eq!(summary["passed"], 1);
            assert_eq!(summary["skipped"], 1);
        }
    }
}

#[test]
fn static_receiver_calls_before_type_inference() {
    use shiki_compiler::stage2_query;

    let stage = stage();
    if !cfg!(shiki_embedded_stage2) && stage.is_none() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    for (bound, helper, body, expected) in [
        ("Default", "", "T.default()", "0\n"),
        ("Parse", "", "raw.parse[T]().unwrap()", "42\n"),
        ("Parse", "", "T.parse(raw).unwrap()", "42\n"),
        (
            "Default",
            "fn first[T: Default](xs: Array[T]) -> T { xs.first().unwrap_or(T.default()) }",
            "first(self.items)",
            "42\n",
        ),
        (
            "Default",
            "fn or_default[T: Default](v: Option[T]) -> T { v.unwrap_or(T.default()) }",
            "or_default(self.v)",
            "42\n",
        ),
        (
            "Default",
            "fn make[T: Default]() -> T { T.default() }",
            "let x: T = make()\n    x",
            "0\n",
        ),
        (
            "Default",
            "impl[T: Default] Adapter[T] { fn d(self: Self) -> T { T.default() } }",
            "self.d()",
            "0\n",
        ),
        (
            "Default",
            "impl[T: Default] Adapter[T] { fn d[U](self: Self, _other: U) -> T { T.default() } }",
            "self.d[Int](1)",
            "0\n",
        ),
        (
            "Default",
            "impl[T] Adapter[T] { fn d[U: Default](self: Self) -> U { U.default() } }",
            "self.d[T]()",
            "0\n",
        ),
        (
            "Default",
            "fn orr[T: Default](v: T, flag: Bool) -> T { if flag { T.default() } else { v } }",
            "let v = self.item\n    orr(v, false)",
            "42\n",
        ),
    ] {
        let source = format!(
            r#"trait Value {{ fn value(self: Self, raw: String) -> Int }}
trait Key {{ fn key(self: Self) -> Int }}
impl Key for Int {{ fn key(self: Self) -> Int {{ self }} }}
struct Adapter[T] {{ item: T, items: Array[T], v: Option[T] }}
{helper}
impl[T: {bound} + Key] Value for Adapter[T] {{
  fn value(self: Self, raw: String) -> Int {{
    {body}.key()
  }}
}}
fn main() effects {{ Console }} {{
  let h: Adapter[Int] = Adapter {{ item: 42, items: [42], v: Some(42) }}
  println(h.value("42"))
}}
"#
        );
        fs::write(dir.join("main.shiki"), &source).unwrap();
        // The embedded CLI asks this question before it has a checked program.
        let files = [("@".to_owned(), source)];
        let reason = match &stage {
            Some(bin) => stage2_query::query_requires_stage2_with_binary(bin, &files),
            None => stage2_query::query_requires_stage2(&files),
        }
        .unwrap();
        assert_eq!(
            reason.as_deref(),
            Some("static bound on a trait receiver"),
            "{body}"
        );
        let run = |mut cmd: Command| {
            let out = cmd
                .current_dir(dir)
                .args(["run", "main.shiki"])
                .output()
                .unwrap();
            assert!(out.status.success(), "{body}: {out:?}");
            assert_eq!(out.stdout, expected.as_bytes(), "{body}");
        };
        run(command(dir, false));
        if let Some(bin) = &stage {
            let mut standalone = Command::new(bin);
            standalone
                .env_remove("SHIKI_STAGE2_HANDOFF")
                .env_remove("SHIKI_STAGE2_BIN")
                .env_remove("SHIKI_TEST_EMITTER");
            run(standalone);
        }
    }
}

#[test]
fn imported_static_bounds_and_unused_legacy_bounds() {
    if !cfg!(shiki_embedded_stage2) && stage().is_none() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    fs::write(
        dir.join("key.shiki"),
        r#"module key
pub trait Key { fn key() -> Int }
impl Key for Int { fn key() -> Int { 42 } }
"#,
    )
    .unwrap();
    let template = r#"trait Value { fn value(self: Self) -> Int }
struct Adapter[T] { marker: T }
impl[T: BOUND] Value for Adapter[T] {
  fn value(self: Self) -> Int { read[T]() }
}
fn main() effects { Console } {
  let h: Adapter[Int] = Adapter { marker: 7 }
  println(h.value())
}
"#;
    for (import, bound) in [
        ("key.{Key}", "Key"),
        ("key", "key.Key"),
        ("key as k", "k.Key"),
    ] {
        let source = format!(
            "import {import}\nfn read[T: {bound}]() -> Int {{ T.key() }}\n{}",
            template.replace("BOUND", bound)
        );
        fs::write(dir.join("main.shiki"), source).unwrap();
        let run = command(dir, false)
            .args(["run", "main.shiki"])
            .output()
            .unwrap();
        assert!(run.status.success(), "{import}: {run:?}");
        assert_eq!(run.stdout, b"42\n");
        let build = command(dir, false)
            .args(["build", "main.shiki", "--target", "native", "-o", "app"])
            .output()
            .unwrap();
        assert!(build.status.success(), "{import}: {build:?}");
        let native = Command::new(dir.join("app")).output().unwrap();
        assert!(native.status.success(), "{import}: {native:?}");
        assert_eq!(native.stdout, b"42\n");
    }
    // The bound inherits its associated function from another module.
    // Here the call's type argument comes entirely from the receiver field.
    let inferred = format!(
        "import key.{{Key}}\ntrait Child: Key {{}}\nimpl Child for Int {{}}\nfn read[T: Child](_item: T) -> Int {{ T.key() }}\n{}",
        template
            .replace("BOUND", "Child")
            .replace("read[T]()", "read(self.marker)")
    );
    fs::write(dir.join("main.shiki"), inferred).unwrap();
    let run = command(dir, false)
        .args(["run", "main.shiki"])
        .output()
        .unwrap();
    assert!(run.status.success(), "{run:?}");
    assert_eq!(run.stdout, b"42\n");

    // Neither a constant body nor an unconstrained generic needs a witness.
    let plain = template.replace("BOUND", "Default");
    for source in [
        plain.replace("read[T]()", "42"),
        format!("fn read[T]() -> Int {{ 42 }}\n{plain}"),
        format!(
            "fn read[T](_v: T) -> Int {{ 42 }}\n{}",
            plain.replace("read[T]()", "read(self.marker)")
        ),
    ] {
        fs::write(dir.join("main.shiki"), source).unwrap();
        let run = command(dir, false)
            .args(["run", "main.shiki", "--pipeline", "legacy"])
            .output()
            .unwrap();
        assert!(run.status.success(), "{run:?}");
        assert_eq!(run.stdout, b"42\n");
    }
}

#[test]
fn serde_provider_helpers_are_private() {
    if !cfg!(shiki_embedded_stage2) && stage().is_none() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    for call in [r#"native_quote("x")"#, "v_check_depth(1, 1)"] {
        fs::write(
            dir.path().join("main.shiki"),
            format!("import std.serde\nfn main() {{ let _ = serde.{call} }}\n"),
        )
        .unwrap();
        let check = command(dir.path(), false)
            .args(["check", "main.shiki"])
            .output()
            .unwrap();
        assert!(!check.status.success(), "{call}: {check:?}");
        let err = String::from_utf8_lossy(&check.stderr);
        assert!(
            err.contains("SHK-N001") && err.contains(call.split_once('(').unwrap().0),
            "{err}"
        );
    }
}

#[test]
fn codec_suite_explicit_csv() {
    if !cfg!(shiki_embedded_stage2) && stage().is_none() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("table.shiki"),
        r#"import std.csv
struct Row { x: Int }
@test fn decoded() { assert Csv.decode[Row]("x\n42\n").unwrap()[0].x == 42 }
"#,
    )
    .unwrap();
    let out = command(dir.path(), false)
        .args(["test", "table.shiki", "--format=json"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let summary: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(summary["passed"], 1);
}

#[test]
fn codec_suite_explicit_serde() {
    if !cfg!(shiki_embedded_stage2) && stage().is_none() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("serde.shiki"),
        r#"import std.serde
fn encode(s: String) -> Result[String, String] { Json.encode(s) }
@test fn quoted() { assert encode("ok") == Ok("\"ok\"") }
"#,
    )
    .unwrap();
    let test = command(dir.path(), false)
        .args(["test", "serde.shiki", "--format=json"])
        .output()
        .unwrap();
    assert!(test.status.success(), "{test:?}");
    let summary: serde_json::Value = serde_json::from_slice(&test.stdout).unwrap();
    assert_eq!(summary["passed"], 1);
}

#[test]
fn codec_suite_imports() {
    if !cfg!(shiki_embedded_stage2) && stage().is_none() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::create_dir(dir.join("src")).unwrap();
    fs::write(
        dir.join("shiki.toml"),
        "[package]\nname = \"codec-suite\"\nversion = \"0.1.0\"\nedition = \"2026\"\n",
    )
    .unwrap();
    fs::write(
        dir.join("src/lib.shiki"),
        r#"module lib
import std.bytes
import helper
@test fn quoted() { assert helper.encode("ok") == Ok("\"ok\"") }
@bench fn measure() { assert helper.encode("ok") == Ok("\"ok\"") }
"#,
    )
    .unwrap();
    // Exercise both the injected provider and an explicit import in a dependency.
    for import in ["", "import std.serde as data\n"] {
        fs::write(
            dir.join("src/helper.shiki"),
            format!("module helper\n{import}pub fn encode(s: String) -> Result[String, String] {{ Json.encode(s) }}\n"),
        )
        .unwrap();
        let test = command(dir, false)
            .args(["test", ".", "--format=json"])
            .output()
            .unwrap();
        assert!(test.status.success(), "{test:?}");
        let summary: serde_json::Value = serde_json::from_slice(&test.stdout).unwrap();
        assert_eq!(summary["passed"], 1);
        let bench = command(dir, false)
            .args(["bench", ".", "--iterations", "1", "--warmup", "0"])
            .output()
            .unwrap();
        assert!(bench.status.success(), "{bench:?}");
        assert!(
            String::from_utf8_lossy(&bench.stdout).contains("measure"),
            "{bench:?}"
        );
    }
}

#[test]
fn stored_suspension_and_backend_limits() {
    if !cfg!(shiki_embedded_stage2) && stage().is_none() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("main.shiki");
    fs::write(&path, BODY).unwrap();
    for (target, output) in [("wasm", "a.wasm"), ("wasm-gc", "gc.wasm")] {
        let out = command(dir.path(), false)
            .args(["build", "--target", target, "main.shiki", "-o", output])
            .output()
            .unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success() && err.contains("SHK-B001") && !dir.path().join(output).exists(),
            "{target}: {err}"
        );
    }
    fs::write(
        &path,
        r#"struct Route { handle: async fn(Int) -> Int effects { Async, Clock } }
async fn plus(x: Int) -> Int effects { Async, Clock } { let _ = await Task.sleep(1); x + 1 }
async fn main() effects { Async, Clock, Console } {
  let r = Route { handle: plus }
  println(await r.handle(41))
  let offset = 3
  let s = Route { handle: async fn(x: Int) -> Int effects { Async, Clock } { x + offset } }
  let f = s.handle
  println(await f(40))
}
"#,
    )
    .unwrap();
    let out = command(dir.path(), false)
        .args(["run", "main.shiki"])
        .output()
        .unwrap();
    assert!(
        !out.status.success()
            && out.stdout.is_empty()
            && String::from_utf8_lossy(&out.stderr).contains("SHK-B001")
    );
    for args in [
        &["fmt", "main.shiki"][..],
        &["fmt", "--check", "main.shiki"],
        &[
            "build",
            "--target",
            "native",
            "--pipeline",
            "core",
            "main.shiki",
            "-o",
            "app",
        ],
    ] {
        let out = command(dir.path(), false).args(args).output().unwrap();
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    let out = Command::new(dir.path().join("app")).output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(out.stdout, b"42\n43\n");
}

#[test]
fn regex_jit_fallback_checks_main_results_before_releasing_slots() {
    if !cfg!(shiki_embedded_stage2) && stage().is_none() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    for (ty, value, error) in [
        ("Result[Unit, String]", "Err(text)", Some("boom")),
        ("Option[Unit]", "None", Some("main returned None")),
        ("Result[Unit, String]", "Ok(())", None),
        ("Option[Unit]", "Some(())", None),
    ] {
        // A Codec-bound method keeps this on Stage 2. A trait object
        // containing a string requires its in-process JIT fallback.
        let src = format!(
            r#"import std.regex
trait Handler {{ fn call(self: Self) -> String }}
struct Route {{ name: String }}
impl Route {{ fn typed[T: Codec](self: Self) -> String {{ self.name }} }}
impl Handler for Route {{ fn call(self: Self) -> String {{ self.typed[Int]() }} }}
fn main() -> {ty} effects {{ Console }} {{
  let h: dyn Handler = Route {{ name: "boom" }}
  let text = h.call()
  println(regex.is_match("^b", text).unwrap())
  {value}
}}
"#
        );
        fs::write(dir.path().join("main.shiki"), &src).unwrap();
        let run = |native| {
            let mut cmd = command(dir.path(), false);
            cmd.args(["run", "main.shiki", "--format=json"]);
            if native {
                cmd.args(["--target", "native"]);
            } else {
                cmd.env("SHIKI_NATIVE_COUNTS", "1");
            }
            let out = cmd.output().unwrap();
            assert_eq!(
                out.status.code(),
                Some(i32::from(error.is_some())),
                "{value}: {out:?}"
            );
            assert_eq!(out.stdout, b"true\n", "{value}: {out:?}");
            String::from_utf8(out.stderr).unwrap()
        };
        let log = run(false);
        let count = |key: &str| {
            log.split_whitespace()
                .find_map(|s| s.strip_prefix(key))
                .unwrap_or_else(|| panic!("missing {key} in {log}"))
                .parse::<usize>()
                .unwrap()
        };
        assert!(count("alloc_count=") > 0, "{log}");
        assert_eq!(count("alloc_count="), count("free_count="), "{log}");
        assert_eq!(
            count("alloc_count=") + count("retain_count="),
            count("release_count="),
            "{log}"
        );
        let native = run(true);
        let diagnostic = log.lines().find(|s| s.starts_with('{'));
        if let Some(message) = error {
            let d: serde_json::Value = serde_json::from_str(diagnostic.unwrap()).unwrap();
            assert_eq!(
                d,
                serde_json::from_str::<serde_json::Value>(&native).unwrap()
            );
            assert_eq!(d["code"], "SHK-R011");
            assert_eq!(d["message"], message);
            assert_eq!(d["span"]["startByte"], src.find("main").unwrap());
        } else {
            assert!(diagnostic.is_none() && native.is_empty(), "{log} {native}");
        }
    }
}

#[test]
fn explicit_jit_checks_a_stage2_main_result() {
    if !cfg!(shiki_embedded_stage2) && stage().is_none() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("main.shiki"),
        r#"struct Route { name: String }
impl Route { fn typed[T: Codec](self: Self) -> String { self.name } }
fn main() -> Result[Unit, String] {
  let route = Route { name: "boom" }
  Err(route.typed[Int]())
}
"#,
    )
    .unwrap();
    let out = command(dir.path(), false)
        .args(["run", "main.shiki", "--target", "jit"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert_eq!(out.stderr, b"main.shiki:3:4: error[SHK-R011]: boom\n");
}

#[test]
fn refused_file_read_names_the_operation_and_native_target() {
    if !cfg!(shiki_embedded_stage2) && stage().is_none() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("main.shiki"),
        r#"struct Body { raw: String }
impl Body {
  fn decode[T: Codec](self: Self) -> Result[T, String] { Json.decode(self.raw) }
}
async fn main() effects { Async, FileSystem } {
  let raw = await Fs.read_text("input.txt")
  let body = Body { raw: raw.unwrap() }
  let _ = body.decode[Int]()
}
"#,
    )
    .unwrap();
    let out = command(dir.path(), false)
        .args(["run", "main.shiki"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let text = String::from_utf8(out.stderr).unwrap();
    assert!(
        text.starts_with("main.shiki:6:13: error[SHK-B001]"),
        "{text}"
    );
    assert!(
        text.contains("Fs.read_text") && text.contains("--target native"),
        "{text}"
    );
}

#[test]
fn interpreter_refusal_keeps_the_vm_location_and_reason() {
    if !cfg!(shiki_embedded_stage2) && stage().is_none() {
        return;
    }
    // The VM reaches Task.sleep. The JIT rejects std.text's unicode packet
    // at the std.wire exchange before it considers any host operation.
    let src = r#"import std.text
struct Route { handle: async fn(Int) -> Int effects { Async, Clock } }
async fn plus(x: Int) -> Int effects { Async, Clock } {
  let _ = await Task.sleep(1)
  x + 1
}
async fn main() effects { Async, Clock, Console } {
  println(text.is_nfc("x"))
  let r = Route { handle: plus }
  println(await r.handle(41))
}
"#;
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("main.shiki"), src).unwrap();
    for json in [false, true] {
        let trace = dir.path().join(format!("trace-{json}.jsonl"));
        let mut cmd = command(dir.path(), false);
        cmd.env("SHIKI_PIPELINE_TRACE", &trace)
            .args(["run", "main.shiki"]);
        if json {
            cmd.arg("--format=json");
        }
        let out = cmd.output().unwrap();
        assert_eq!(out.status.code(), Some(1), "{out:?}");
        assert!(out.stdout.is_empty(), "{out:?}");
        let message = if json {
            let d: serde_json::Value = serde_json::from_slice(&out.stderr).unwrap();
            assert_eq!(d["code"], "SHK-B001");
            assert_eq!(d["span"]["file"], "main.shiki");
            let start = src.find("await Task.sleep(1)").unwrap();
            assert_eq!(d["span"]["startByte"], start);
            assert_eq!(d["span"]["endByte"], start + "await Task.sleep(1)".len());
            assert_eq!(d["line"], 4);
            assert_eq!(d["column"], 11);
            d["message"].as_str().unwrap().to_owned()
        } else {
            let text = String::from_utf8(out.stderr).unwrap();
            assert!(
                text.starts_with("main.shiki:4:11: error[SHK-B001]: "),
                "{text}"
            );
            text
        };
        assert!(
            message.contains("core_unsupported: host operation"),
            "{message}"
        );
        assert!(message.contains("Task.sleep"), "{message}");
        assert!(message.contains("JIT fallback: provider call"), "{message}");
        let row: serde_json::Value = serde_json::from_slice(&fs::read(trace).unwrap()).unwrap();
        assert_eq!(row["actualRoute"], "unsupported", "{row}");
        assert_eq!(row["feature"], "host operation", "{row}");
        assert_eq!(row["events"].as_array().unwrap().len(), 1, "{row}");
    }
}

#[test]
fn async_driver_names_the_task_operation_before_the_wire_exchange() {
    if !cfg!(shiki_embedded_stage2) && stage().is_none() {
        return;
    }
    // Task.spawn, Task.run and Task.take share the generated driver's span.
    let src = r#"import std.regex
struct Body { raw: String }
impl Body {
  fn decode[T: Codec](self: Self) -> Result[T, String] { Json.decode(self.raw) }
}
async fn work() -> Int effects { Async } { 42 }
async fn main() effects { Async, Clock, Console } {
  let body = Body { raw: "42" }
  println(body.decode[Int]())
  println(regex.is_match("x", "x"))
  println(await Task.timeout(1000, work()))
}
"#;
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("main.shiki"), src).unwrap();
    let out = command(dir.path(), false)
        .args(["run", "main.shiki"])
        .output()
        .unwrap();
    assert!(!out.status.success() && out.stdout.is_empty(), "{out:?}");
    let text = String::from_utf8(out.stderr).unwrap();
    assert!(
        text.starts_with("main.shiki:7:10: error[SHK-B001]"),
        "{text}"
    );
    assert!(
        text.contains("Task.spawn") && text.contains("--target native"),
        "{text}"
    );
}

#[test]
fn codec_method_with_url_and_regex() {
    if !cfg!(shiki_embedded_stage2) && stage().is_none() {
        eprintln!("skipping (no Stage 2 binary)");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    for (name, imports, calls, expected) in [
        (
            "url",
            "import std.url",
            r#"println(url.decode("a%20b"))"#,
            "Ok(42)\nOk(\"a b\")\n",
        ),
        (
            "regex",
            "import std.regex",
            r#"println(regex.is_match("a", "a"))"#,
            "Ok(42)\nOk(true)\n",
        ),
        // Both packet domains must work together. A failed replacement also
        // passes the failed operation and all three operands to the provider.
        (
            "mixed",
            "import std.webformat\nimport std.regex",
            r#"println(webformat.form("application/x-www-form-urlencoded", [97, 61, 49], 64))
  println(regex.replace_all("[", "baa", "t"))"#,
            "Ok(42)\nOk([(\"a\", \"\", \"text/plain\", [49])])\nErr(\"invalid or oversized regex: unclosed character class\")\n",
        ),
    ] {
        let src = format!(
            r#"{imports}
struct Body {{ raw: String }}
impl Body {{
  fn decode[T: Codec](self: Self) -> Result[T, String] {{ Json.decode(self.raw) }}
}}
fn main() effects {{ Console }} {{
  let body = Body {{ raw: "42" }}
  println(body.decode[Int]())
  {calls}
}}
"#
        );
        fs::write(dir.path().join("main.shiki"), src).unwrap();
        let trace = dir.path().join(format!("{name}.jsonl"));
        let out = command(dir.path(), false)
            .env("SHIKI_PIPELINE_TRACE", &trace)
            .args(["run", "main.shiki"])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{name}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(String::from_utf8_lossy(&out.stdout), expected);
        let route: serde_json::Value = serde_json::from_slice(&fs::read(trace).unwrap()).unwrap();
        assert_eq!(route["actualRoute"], "core", "{route}");
        if name == "regex" {
            let jit = command(dir.path(), false)
                .args(["run", "main.shiki", "--target", "jit", "--format=json"])
                .output()
                .unwrap();
            assert!(!jit.status.success() && jit.stdout.is_empty(), "{jit:?}");
            let diagnostic: serde_json::Value = serde_json::from_slice(&jit.stderr).unwrap();
            assert_eq!(diagnostic["code"], "SHK-B001");
            let message = diagnostic["message"].as_str().unwrap();
            assert!(
                message.contains("--target interpreter for std.regex"),
                "{message}"
            );
        }
    }
}

/// A package with a Codec-bound method is specialized in Core before it runs.
/// Constructors must be functions there too (ADR 0465).
#[test]
fn enum_constructors_are_functions_in_a_codec_package() {
    if !cfg!(shiki_embedded_stage2) && stage().is_none() {
        eprintln!("skipping (no Stage 2 binary)");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("main.shiki"),
        r#"import errors
import errors.{Failure, Missing}
enum Fault { Bad(String), Pair(Int, String), Other }
enum Boxed[T] { Full(T), Empty }
struct Route[T] { marker: Option[T] }
impl[T: Codec] Route[T] {
  fn read(self: Self, raw: String) -> Result[T, Fault] { Json.decode(raw).map_err(Bad) }
  fn full(self: Self, raw: String) -> Result[Boxed[T], Fault] { Json.decode[T](raw).map(Full).map_err(Bad) }
}
fn show(fault: Fault) -> String {
  match fault { Bad(s) => "bad " + s, Pair(n, s) => n.to_string() + s, Other => "other" }
}
fn apply(f: fn(Int, String) -> Fault) -> Fault { f(3, "x") }
fn local(Bad: fn(String) -> Fault) -> String {
  let made: Result[Int, Fault] = Err("local").map_err(Bad)
  match made { Err(f) => show(f), Ok(_) => "ok" }
}
fn main() effects { Console } {
  let route: Route[Int] = Route { marker: None }
  println(route.read("41").map(fn(n: Int) { n + 1 }).is_ok())
  println(match route.read("{") { Err(Bad(_)) => "bad", _ => "?" })
  println(match route.full("7") { Ok(Full(n)) => n + 1, _ => 0 })
  println(show(apply(Pair)))
  println(["a", "b"].iter().map(Bad).map(show).collect())
  let later = Fault.Bad
  println(show(later("later")))
  let failed: Result[Int, Failure] = Err("file").map_err(Missing)
  println(match failed { Err(f) => errors.text(f), Ok(_) => "ok" })
  println([1, 2].iter().map(Some).collect())
  println(local(fn(s: String) -> Fault { Pair(0, s) }))
}
"#,
    )
    .unwrap();
    fs::write(
        dir.path().join("errors.shiki"),
        "module errors\npub enum Failure { Missing(String) }\npub fn text(f: Failure) -> String { match f { Missing(s) => \"missing \" + s } }\n",
    )
    .unwrap();
    let expected = "true\nbad\n8\n3x\n[\"bad a\", \"bad b\"]\nbad later\nmissing file\n[Some(1), Some(2)]\n0local\n";
    for target in ["interpreter", "native"] {
        let out = command(dir.path(), false)
            .args(["run", "main.shiki", "--target", target])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{target}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(String::from_utf8_lossy(&out.stdout), expected, "{target}");
    }
}
