//! Issue #786: Trait associated functions (`T.label(value)` and `User.label(value)`)
//! on WASI 0.2 (`wasip2`), WASI 0.1 (`wasm`), WasmGC (`wasm-gc`), JS (`js`),
//! Native AOT (`native`), and Interpreter (`shiki run`).
//!
//! Covers generic bounded calls with multiple concrete types, concrete qualified
//! calls, zero-arg and multi-arg associated functions, default trait method
//! bodies (both calling `self.show()` across all 6 targets and calling
//! `Self.tag()`/`Self.label(self)` across Stage 2 targets), supertrait
//! associated functions, generic structs, bound-vs-inherent disambiguation,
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
