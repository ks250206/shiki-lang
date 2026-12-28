//! Issue #786: Trait associated functions (`T.label(value)` and `User.label(value)`)
//! on WASI 0.2 (`wasip2`), WASI 0.1 (`wasm`), WasmGC (`wasm-gc`), JS (`js`),
//! Native AOT (`native`), and Interpreter (`shiki run`).
//!
//! Covers generic bounded calls with multiple concrete types, concrete qualified
//! calls, zero-arg and multi-arg associated functions, default trait method
//! bodies (calling `self.show()` across all 6 targets including Stage 0
//! Interpreter, plus Stage 2's monomorphized `Self.tag()`/`Self.label(self)`
//! inside default trait bodies — see ADR 0149 for the Stage 0 `SHK-T007` note),
//! generic concrete signature unification (P1-2), ambiguous multi-bound
//! rejection (P2-1), generic trait bound disambiguation `T: Make[Int]` (P2-2),
//! cross-module trait + impl definitions, edition-2026 package builds
//! (`build . --target wasip2`), and rejection of truly unsupported constructs
//! (`extern "C"`).
#![cfg(not(target_family = "wasm"))]
#[path = "selfhost_link/capture.rs"]
mod capture;
#[path = "selfhost/stage1.rs"]
mod stage1;
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::OnceLock,
};

#[derive(Clone, Copy, Debug, PartialEq)]
enum Target {
    Interpreter,
    Native,
    WasmGc,
    Wasi1,
    Wasi2,
    Js,
}
use Target::*;

const ALL: [Target; 6] = [Interpreter, Native, WasmGc, Wasi1, Wasi2, Js];
const ALL_WITH_FIXED_WIDTH: [Target; 5] = [Interpreter, Native, WasmGc, Wasi1, Wasi2];
const STAGE2_COMPILED: [Target; 5] = [Native, WasmGc, Wasi1, Wasi2, Js];

/// The self-built compiler. It never hands a program to Stage 0.
fn compiler() -> &'static Path {
    static STAGE: OnceLock<(tempfile::TempDir, PathBuf)> = OnceLock::new();
    &STAGE
        .get_or_init(|| {
            let dir = tempfile::tempdir().unwrap();
            let stage = dir.path().join("stage/compiler.exe");
            if std::env::var_os("SHIKI_TEST_STAGE2").is_some() {
                capture::stage2_or_capture(Path::new(""), &stage);
            } else {
                fs::create_dir(stage.parent().unwrap()).unwrap();
                stage1::build(&stage);
            }
            (dir, stage)
        })
        .1
}

fn wasmtime() -> bool {
    static FOUND: OnceLock<bool> = OnceLock::new();
    *FOUND.get_or_init(|| {
        let found = Command::new("wasmtime").arg("--version").output().is_ok();
        assert!(
            found || std::env::var_os("SHIKI_REQUIRE_WASI").is_none(),
            "missing Wasmtime"
        );
        if !found {
            eprintln!("Wasmtime unavailable");
        }
        found
    })
}

fn build(target: Target, dir: &Path, entry: &str) -> Output {
    let (name, out) = match target {
        Interpreter => unreachable!(),
        Native => ("native", "app.exe"),
        WasmGc => ("wasm-gc", "gc.wasm"),
        Wasi1 => ("wasm", "wasi1.wasm"),
        Wasi2 => ("wasip2", "wasi2.wasm"),
        Js => ("js", "app.mjs"),
    };
    Command::new(compiler())
        .current_dir(dir)
        .args(["build", entry, "--target", name, "-o", out])
        .output()
        .unwrap()
}

fn execute(target: Target, dir: &Path, entry: &str) -> Output {
    let mut command = match target {
        Interpreter => {
            let mut c = Command::new(env!("CARGO_BIN_EXE_shiki"));
            c.env("SHIKI_FRONTEND", "stage0")
                .env_remove("SHIKI_STAGE2_BIN")
                .env_remove("SHIKI_TEST_EMITTER")
                .args(["run", entry]);
            c
        }
        Native => Command::new(dir.join("app.exe")),
        WasmGc => {
            let host = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("src/backend/wasmgc/host.mjs")
                .canonicalize()
                .unwrap();
            let script = r#"
                import { readFileSync } from "node:fs"
                import { pathToFileURL } from "node:url"
                const { run } = await import(pathToFileURL(process.argv[1]).href)
                const result = await run(readFileSync("gc.wasm"), {
                    jsStringBuiltins: "off",
                    stdout: s => process.stdout.write(s),
                    stderr: s => process.stderr.write(s),
                })
                if (!result.ok) {
                    const [, , , , code, message] = result.trap[0]
                    process.stderr.write("error[" + code + "]: " + message)
                    process.exitCode = 1
                }
            "#;
            let mut c = Command::new("node");
            c.args(["--input-type=module", "-e", script]).arg(host);
            c
        }
        Wasi1 | Wasi2 => {
            let mut c = Command::new("wasmtime");
            c.args(["run", "-W", "gc=y,function-references=y,exceptions=y"]);
            c.arg(if target == Wasi1 {
                "wasi1.wasm"
            } else {
                "wasi2.wasm"
            });
            c
        }
        Js => {
            let mut c = Command::new("node");
            c.arg("app.mjs");
            c
        }
    };
    command.current_dir(dir).output().unwrap()
}

fn assert_targets_match(targets: &[Target], files: &[(&str, &str)], entry: &str, expected: &str) {
    compiler();
    let targets: Vec<Target> = targets
        .iter()
        .copied()
        .filter(|t| !matches!(t, Wasi1 | Wasi2) || wasmtime())
        .collect();
    std::thread::scope(|scope| {
        for target in targets {
            scope.spawn(move || {
                let dir = tempfile::tempdir().unwrap();
                for (rel, content) in files {
                    let path = dir.path().join(rel);
                    if let Some(parent) = path.parent() {
                        fs::create_dir_all(parent).unwrap();
                    }
                    fs::write(path, content).unwrap();
                }
                if target != Interpreter {
                    let built = build(target, dir.path(), entry);
                    assert!(
                        built.status.success(),
                        "{target:?} build failed:\nstdout: {}\nstderr: {}",
                        String::from_utf8_lossy(&built.stdout),
                        String::from_utf8_lossy(&built.stderr),
                    );
                }
                let out = execute(target, dir.path(), entry);
                assert!(
                    out.status.success(),
                    "{target:?} run failed:\nstdout: {}\nstderr: {}",
                    String::from_utf8_lossy(&out.stdout),
                    String::from_utf8_lossy(&out.stderr),
                );
                assert_eq!(
                    String::from_utf8_lossy(&out.stdout),
                    expected,
                    "{target:?} stdout mismatch"
                );
                assert!(
                    out.stderr.is_empty(),
                    "{target:?} unexpected stderr: {}",
                    String::from_utf8_lossy(&out.stderr)
                );
            });
        }
    });
}

#[test]
fn issue_786_minimal_repro_generic_and_concrete_package() {
    let manifest = "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2026\"\n";
    let generic_src = r#"trait Label {
  fn label(value: Self) -> String
}

struct User { name: String }

impl Label for User {
  fn label(value: Self) -> String { value.name }
}

fn render[T: Label](value: T) -> String {
  T.label(value)
}

fn main() effects { Console } {
  println(render(User { name: "Alice" }))
}
"#;
    assert_targets_match(
        &ALL,
        &[("shiki.toml", manifest), ("src/main.shiki", generic_src)],
        ".",
        "Alice\n",
    );

    let concrete_src = r#"trait Label {
  fn label(value: Self) -> String
}

struct User { name: String }

impl Label for User {
  fn label(value: Self) -> String { value.name }
}

fn main() effects { Console } {
  println(User.label(User { name: "Alice" }))
}
"#;
    assert_targets_match(
        &ALL,
        &[("shiki.toml", manifest), ("src/main.shiki", concrete_src)],
        ".",
        "Alice\n",
    );
}

#[test]
fn trait_associated_functions_multi_type_arity_default_and_generic_struct() {
    let source = r##"trait Base {
  fn tag() -> String
}

trait Label: Base {
  fn label(value: Self) -> String
  fn format(value: Self, prefix: String, repeat: Int) -> String
  fn show(self: Self) -> String
  fn summary(self: Self) -> String {
    "[" + self.show() + "]"
  }
}

struct User { name: String }
struct Admin { name: String, level: Int }
struct Box[T] { inner: T }

impl User {
  // Inherent method with same name: `T.label(u)` must still call `Label.label`.
  fn label(self: Self) -> String { "inherent:" + self.name }
}

impl Base for User {
  fn tag() -> String { "user" }
}

impl Label for User {
  fn label(value: Self) -> String { value.name }
  fn format(value: Self, prefix: String, repeat: Int) -> String {
    let mut out = prefix
    let mut i = 0
    while i < repeat {
      out = out + value.name
      i += 1
    }
    out
  }
  fn show(self: Self) -> String { Self.tag() + ":" + Self.label(self) }
}

impl Base for Admin {
  fn tag() -> String { "admin" }
}

impl Label for Admin {
  fn label(value: Self) -> String { value.name + "#" + value.level.to_string() }
  fn format(value: Self, prefix: String, repeat: Int) -> String {
    prefix + value.name + ":" + repeat.to_string()
  }
  fn show(self: Self) -> String { Self.tag() + ":" + Self.label(self) }
}

impl[T: Base] Base for Box[T] {
  fn tag() -> String { "box<" + T.tag() + ">" }
}

impl[T: Base + Label] Label for Box[T] {
  fn label(value: Self) -> String { "[" + T.label(value.inner) + "]" }
  fn format(value: Self, prefix: String, repeat: Int) -> String {
    prefix + T.format(value.inner, "", repeat)
  }
  fn show(self: Self) -> String { "box(" + self.inner.show() + ")" }
}

fn render[T: Base + Label](value: T) -> String {
  T.tag() + "|" + T.label(value) + "|" + T.format(value, ">", 2)
}

fn tag_of[T: Base](_: Array[T]) -> String {
  T.tag()
}

fn main() effects { Console } {
  let u = User { name: "Alice" }
  let a = Admin { name: "Bob", level: 7 }
  let bu = Box { inner: u }
  let ba = Box { inner: a }
  let users: Array[User] = []
  let admins: Array[Admin] = []
  println(render(u))
  println(render(a))
  println(render(bu))
  println(render(ba))
  println(User.tag() + "/" + User.label(u) + "/" + u.label())
  println(Admin.tag() + "/" + Admin.format(a, "!", 3))
  println(tag_of(users) + "," + tag_of(admins))
  println(u.summary())
  println(a.summary())
  println(bu.summary())
  println(Box.label(bu))
  println(Box[Admin].label(ba))
}
"##;
    let expected = concat!(
        "user|Alice|>AliceAlice\n",
        "admin|Bob#7|>Bob:2\n",
        "box<user>|[Alice]|>AliceAlice\n",
        "box<admin>|[Bob#7]|>Bob:2\n",
        "user/Alice/inherent:Alice\n",
        "admin/!Bob:3\n",
        "user,admin\n",
        "[user:Alice]\n",
        "[admin:Bob#7]\n",
        "[box(user:Alice)]\n",
        "[Alice]\n",
        "[Bob#7]\n",
    );
    assert_targets_match(&ALL, &[("main.shiki", source)], "main.shiki", expected);
}

/// Stage 2 monomorphizes `Self.tag()` / `Self.label(self)` inside a trait's
/// default method body across all compiled targets (see ADR 0149; the frozen
/// Stage 0 interpreter rejects `Self.<assoc>()` in default bodies with
/// `SHK-T007`). The `#786` required tests above and below run full 6-target
/// parity including Stage 0 Interpreter.
#[test]
fn trait_default_body_calling_self_associated_functions() {
    let source = r#"trait Base {
  fn tag() -> String
}

trait Label: Base {
  fn label(value: Self) -> String
  fn summary(self: Self) -> String {
    Self.tag() + ":" + Self.label(self)
  }
}

struct User { name: String }
struct Admin { name: String }

impl Base for User {
  fn tag() -> String { "user" }
}

impl Label for User {
  fn label(value: Self) -> String { value.name }
}

impl Base for Admin {
  fn tag() -> String { "admin" }
}

impl Label for Admin {
  fn label(value: Self) -> String { value.name }
}

fn via_sub[T: Label](value: T) -> String {
  T.tag() + "=" + T.label(value)
}

fn main() effects { Console } {
  let u = User { name: "Alice" }
  let a = Admin { name: "Bob" }
  println(u.summary())
  println(a.summary())
  println(via_sub(u))
  println(via_sub(a))
}
"#;
    let expected = "user:Alice\nadmin:Bob\nuser=Alice\nadmin=Bob\n";
    assert_targets_match(
        &STAGE2_COMPILED,
        &[("main.shiki", source)],
        "main.shiki",
        expected,
    );
}

#[test]
fn trait_associated_functions_cross_module() {
    let traits_mod = r#"module traits

pub trait Label {
  fn tag() -> String
  fn label(value: Self) -> String
  fn show(self: Self) -> String
  fn preview(self: Self) -> String {
    "default:" + self.show()
  }
}

pub fn render[T: Label](value: T) -> String {
  T.tag() + "=" + T.label(value)
}
"#;
    let models_mod = r#"module models
import traits.{Label}

pub struct User { pub name: String }

impl Label for User {
  fn tag() -> String { "mod-user" }
  fn label(value: Self) -> String { value.name }
  fn show(self: Self) -> String { Self.tag() + "/" + Self.label(self) }
}
"#;
    let main_mod = r#"import traits
import traits.{Label}
import models
import models.{User}

struct Local { id: Int }

impl Label for Local {
  fn tag() -> String { "local" }
  fn label(value: Self) -> String { "id-" + value.id.to_string() }
  fn show(self: Self) -> String { Self.tag() + "/" + Self.label(self) }
}

fn local_render[T: Label](value: T) -> String {
  T.label(value)
}

fn main() effects { Console } {
  let u = User { name: "Alice" }
  let l = Local { id: 9 }
  println(traits.render(u))
  println(traits.render(l))
  println(local_render(u))
  println(local_render(l))
  println(User.label(u))
  println(models.User.tag())
  println(Local.label(l))
  println(u.preview())
  println(l.preview())
}
"#;
    let expected = concat!(
        "mod-user=Alice\n",
        "local=id-9\n",
        "Alice\n",
        "id-9\n",
        "Alice\n",
        "mod-user\n",
        "id-9\n",
        "default:mod-user/Alice\n",
        "default:local/id-9\n",
    );
    assert_targets_match(
        &ALL,
        &[
            ("traits.shiki", traits_mod),
            ("models.shiki", models_mod),
            ("main.shiki", main_mod),
        ],
        "main.shiki",
        expected,
    );
}

#[test]
fn wasip2_still_rejects_unsupported_extern_c() {
    let source = r#"extern "C" fn nope(x: Int) -> Int effects { Unsafe }

async fn main() effects { Async, Console, Unsafe } {
  println(await nope(1))
}
"#;
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("main.shiki"), source).unwrap();
    let built = build(Wasi2, dir.path(), "main.shiki");
    assert!(
        !built.status.success(),
        "extern C must be rejected on wasip2"
    );
    let stderr = String::from_utf8_lossy(&built.stderr);
    assert!(
        stderr.contains("SHK-B001"),
        "expected SHK-B001 diagnostic, got: {stderr}"
    );
}

#[test]
fn generic_concrete_static_calls_unify_declared_params_and_return() {
    // P1-2 Counterexamples 1 & 2 (fixed-width U8 vs Int/Num and String vs Int/Num):
    // `Box.pair(Box { inner: 1 }, Box { inner: 2u8 })` must bind T = U8 from `value: Self`
    // rather than T = Int from `count: Box[Int]`, and `Box.retag(Box { inner: "a" })`
    // must bind T = String from `value: Self` rather than T = Int from return `Box[Int]`.
    let fixed_width_source = r#"trait Tag {
  fn tag() -> String
}
trait Pair {
  fn pair(count: Box[Int], value: Self) -> String
}
trait PairNum {
  fn pair_num(count: Box[Num], value: Self) -> String
}
trait Retag {
  fn retag(value: Self) -> Box[Int]
}
trait RetagNum {
  fn retag_num(value: Self) -> Box[Num]
}
struct Num { v: Int }
struct Box[T] { inner: T }

impl Tag for Num { fn tag() -> String { "num" } }
impl Tag for U8 { fn tag() -> String { "u8" } }
impl Tag for String { fn tag() -> String { "string" } }

impl[T: Tag] Pair for Box[T] {
  fn pair(count: Box[Int], value: Self) -> String {
    T.tag() + ":" + count.inner.to_string()
  }
}

impl[T: Tag] PairNum for Box[T] {
  fn pair_num(count: Box[Num], value: Self) -> String {
    T.tag() + ":" + count.inner.v.to_string()
  }
}

impl[T: Tag] Retag for Box[T] {
  fn retag(value: Self) -> Box[Int] {
    Box { inner: T.tag().len() }
  }
}

impl[T: Tag] RetagNum for Box[T] {
  fn retag_num(value: Self) -> Box[Num] {
    Box { inner: Num { v: T.tag().len() } }
  }
}

fn main() effects { Console } {
  println(Box.pair(Box { inner: 1 }, Box { inner: 2u8 }))
  println(Box.pair(Box { inner: 3 }, Box { inner: "hi" }))
  println(Box.pair_num(Box { inner: Num { v: 4 } }, Box { inner: 5u8 }))
  println(Box.pair_num(Box { inner: Num { v: 6 } }, Box { inner: "ok" }))
  println(Box.retag(Box { inner: "a" }).inner)
  println(Box.retag(Box { inner: 9u8 }).inner)
  println(Box.retag_num(Box { inner: "a" }).inner.v)
  println(Box.retag_num(Box { inner: 9u8 }).inner.v)
}
"#;
    assert_targets_match(
        &ALL_WITH_FIXED_WIDTH,
        &[("main.shiki", fixed_width_source)],
        "main.shiki",
        "u8:1\nstring:3\nu8:4\nstring:6\n6\n2\n6\n2\n",
    );

    // Same counterexamples without fixed-width U8 so JS Core is also verified
    // across all 6 targets including Interpreter.
    let portable_source = r#"trait Tag {
  fn tag() -> String
}
trait Pair {
  fn pair(count: Box[Int], value: Self) -> String
}
trait Retag {
  fn retag(value: Self) -> Box[Int]
}
struct Box[T] { inner: T }

impl Tag for Int { fn tag() -> String { "int" } }
impl Tag for String { fn tag() -> String { "string" } }

impl[T: Tag] Pair for Box[T] {
  fn pair(count: Box[Int], value: Self) -> String {
    T.tag() + ":" + count.inner.to_string()
  }
}

impl[T: Tag] Retag for Box[T] {
  fn retag(value: Self) -> Box[Int] {
    Box { inner: T.tag().len() }
  }
}

fn main() effects { Console } {
  println(Box.pair(Box { inner: 1 }, Box { inner: "hi" }))
  println(Box.retag(Box { inner: "a" }).inner)
}
"#;
    assert_targets_match(
        &ALL,
        &[("main.shiki", portable_source)],
        "main.shiki",
        "string:1\n6\n",
    );
}

#[test]
fn ambiguous_associated_function_in_multiple_bounds_is_rejected() {
    // P2-1: `T: B + A` where both `A` and `B` declare `fn tag()` must be rejected
    // as ambiguous on both Stage 0 and Stage 2 (`SHK-T007`).
    let source = r#"trait A {
  fn tag() -> String
}
trait B {
  fn tag() -> String
}

fn pick[T: B + A]() -> String {
  T.tag()
}

fn main() {}
"#;
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("main.shiki"), source).unwrap();

    let stage0 = Command::new(env!("CARGO_BIN_EXE_shiki"))
        .current_dir(dir.path())
        .env("SHIKI_FRONTEND", "stage0")
        .env_remove("SHIKI_STAGE2_BIN")
        .env_remove("SHIKI_TEST_EMITTER")
        .args(["check", "main.shiki"])
        .output()
        .unwrap();
    assert!(
        !stage0.status.success(),
        "Stage 0 must reject ambiguous T.tag()"
    );
    let s0_err = String::from_utf8_lossy(&stage0.stderr);
    assert!(
        s0_err.contains("SHK-T007") && s0_err.contains("ambiguous associated function 'tag'"),
        "unexpected Stage 0 error: {s0_err}"
    );

    let stage2_check = Command::new(compiler())
        .current_dir(dir.path())
        .args(["check", "main.shiki"])
        .output()
        .unwrap();
    assert!(
        !stage2_check.status.success(),
        "Stage 2 check must reject ambiguous T.tag()"
    );
    let s2_err = String::from_utf8_lossy(&stage2_check.stderr);
    assert!(
        s2_err.contains("SHK-T007") && s2_err.contains("ambiguous associated function 'tag'"),
        "unexpected Stage 2 check error: {s2_err}"
    );

    let stage2_build = build(Wasi2, dir.path(), "main.shiki");
    assert!(
        !stage2_build.status.success(),
        "Stage 2 wasip2 build must reject ambiguous T.tag()"
    );
    let b_err = String::from_utf8_lossy(&stage2_build.stderr);
    assert!(
        b_err.contains("SHK-T007") && b_err.contains("ambiguous associated function 'tag'"),
        "unexpected Stage 2 build error: {b_err}"
    );
}

#[test]
fn generic_trait_bound_disambiguates_static_associated_call() {
    // P2-2: `T: Make[Int]` vs `T: Make[String]` disambiguates zero-arg static
    // associated function `T.make()` via `Pick.bound` across all compiled Stage 2 targets.
    let source = r#"trait Make[A] {
  fn make() -> Self
}

struct Item { kind: String }

impl Make[Int] for Item {
  fn make() -> Self { Item { kind: "int" } }
}

impl Make[String] for Item {
  fn make() -> Self { Item { kind: "string" } }
}

fn via_int[T: Make[Int]]() -> T { T.make() }
fn via_str[T: Make[String]]() -> T { T.make() }

fn main() effects { Console } {
  let a: Item = via_int()
  let b: Item = via_str()
  println(a.kind + "," + b.kind)
}
"#;
    assert_targets_match(
        &STAGE2_COMPILED,
        &[("main.shiki", source)],
        "main.shiki",
        "int,string\n",
    );
}
