//! ADR 0421. Run the distribution CLI with its embedded Stage 2 or a
//! configured standalone compiler. A plain bootstrap build must fail closed.
#![cfg(not(target_family = "wasm"))]

use serde_json::{Value, json};
use std::{
    env, fs,
    path::Path,
    process::{Command, Output},
};

struct Case {
    dir: tempfile::TempDir,
    stage: Option<std::path::PathBuf>,
}

impl Case {
    fn new() -> Option<Self> {
        let stage = if cfg!(shiki_embedded_stage2) {
            None
        } else {
            let configured =
                env::var_os("SHIKI_TEST_STAGE2").or_else(|| env::var_os("SHIKI_STAGE2_BIN"));
            assert!(
                configured.is_some() || env::var_os("SHIKI_REQUIRE_STAGE2_TESTS").is_none(),
                "Stage 2 is required"
            );
            Some(fs::canonicalize(configured?).unwrap())
        };
        Some(Self {
            dir: tempfile::tempdir().unwrap(),
            stage,
        })
    }

    fn run(&self, args: &[&str], code: i32) -> Output {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_shiki"));
        cmd.current_dir(self.dir.path())
            .env_remove("SHIKI_STAGE2_BIN")
            .env_remove("SHIKI_FRONTEND")
            .env_remove("SHIKI_STAGE2_HANDOFF")
            .env("SHIKI_CACHE_DIR", self.dir.path().join("cache"));
        if let Some(stage) = &self.stage {
            cmd.env("SHIKI_STAGE2_BIN", stage);
        }
        let out = cmd.arg("show").args(args).output().unwrap();
        assert_eq!(out.status.code(), Some(code), "{args:?} {out:?}");
        for body in [&out.stdout, &out.stderr] {
            assert!(
                !String::from_utf8_lossy(body).contains("EXECUTED"),
                "{out:?}"
            );
        }
        out
    }

    fn json(&self, args: &[&str], code: i32) -> Value {
        let out = self.run(&[args, &["--json"]].concat(), code);
        let value: Value =
            serde_json::from_slice(&out.stdout).unwrap_or_else(|e| panic!("{e}: {out:?}"));
        assert_eq!(value["schemaVersion"], 1);
        assert_eq!(value["ok"], code == 0);
        value
    }

    fn text(&self, args: &[&str], code: i32) -> String {
        let out = self.run(args, code);
        String::from_utf8(if code == 0 { out.stdout } else { out.stderr }).unwrap()
    }

    fn package(&self) {
        let root = self.dir.path();
        write_pkg(root, "app", "\n[dependencies]\ndep = { path = \"dep\" }\n");
        write_pkg(&root.join("dep"), "dep", "");
        fs::write(
            root.join("dep/src/lib.shiki"),
            r#"module lib
pub import api.{Widget}
pub trait Label { fn label(self: Self) -> String }
pub derive Label for T { fn label(self: T) -> String { "derived" } }
fn secret() -> Int { 3 }
pub(pkg) fn internal() -> Int { 4 }
"#,
        )
        .unwrap();
        fs::write(
            root.join("dep/src/api.shiki"),
            r#"module api
/// Dependency record.
pub struct Widget { pub x: Int, hidden: Bool }
impl Widget { pub fn size(self) -> Int { self.x } }
pub fn answer() -> Int { 42 }
"#,
        )
        .unwrap();
        fs::write(
            root.join("src/main.shiki"),
            r#"import dep.{Label}
/// 日本語の説明。
@derive(Eq, Display, Label)
pub struct Sample { pub x: Int }
pub trait Local { fn value(self: Self) -> Int }
impl Local for Sample { fn value(self: Self) -> Int { self.x } }
impl Sample {
  /// Read a value.
  pub fn size(self) -> Int { self.x }
  fn hidden(self) -> Int { self.x }
  pub fn make(x: Int) -> Sample { Sample { x } }
}
pub fn echo[T: Eq](x: T) -> T { x }
pub(pkg) fn local_api() -> Int { 4 }
/// Checked contract.
pub fn positive(n: Int) -> Int effects { Console }
  requires n > 0
  ensures result > 0
{
  println(n)
  n
}
fn secret() -> Int { 7 }
fn main() effects { Console } { println("EXECUTED main") }
@test fn sentinel() effects { Console } { println("EXECUTED test")
  assert false
}
"#,
        )
        .unwrap();
        fs::write(
            root.join("src/unused.shiki"),
            "module unused\npub struct Other {}\nimpl Other { pub fn size(self) -> Int { 2 } }\n",
        )
        .unwrap();
    }
}

fn write_pkg(dir: &Path, name: &str, extra: &str) {
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::write(
        dir.join("shiki.toml"),
        format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2026\"\n{extra}"),
    )
    .unwrap();
}

#[test]
fn standard_library_and_prelude() {
    let Some(c) = Case::new() else { return };
    let semver = c.json(&["std.semver.Version", "--impls"], 0);
    let rows = semver["impls"].as_array().unwrap();
    assert!(
        rows.iter()
            .any(|r| r["trait"] == "Eq" && r["origin"] == "builtin-derive")
    );
    assert!(
        rows.iter()
            .any(|r| r["trait"] == "Ord" && r["origin"] == "handwritten")
    );
    let dates = c.json(&["std.time.Date", "--impls"], 0);
    assert!(
        dates["impls"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["trait"] == "Eq" && r["location"]["line"] == 3)
    );
    let overloaded = c.json(&["Array.sorted"], 1);
    let candidate = overloaded["error"]["candidates"][0].as_str().unwrap();
    assert!(
        c.json(&[candidate], 0)["symbol"]["signature"]
            .as_str()
            .unwrap()
            .contains("sorted")
    );
    let solve = c.json(&["std.linalg.solve"], 0);
    let s = &solve["symbol"];
    assert_eq!(s["module"], "std.linalg");
    assert_eq!(
        s["location"]["line"],
        shiki_interpreter::standard_module("std.linalg")
            .unwrap()
            .lines()
            .position(|l| l.starts_with("pub fn solve("))
            .unwrap()
            + 1
    );
    assert_eq!(s["parameters"][0], json!({"name":"a","type":"Matrix"}));
    assert_eq!(s["returnType"], "Result[Array[F64], String]");
    assert!(c.text(&["std.linalg.solve"], 0).contains("pub fn solve("));
    assert_eq!(
        c.json(&["std.linalg.Matrix"], 0)["symbol"]["kind"],
        "struct"
    );
    assert!(
        c.text(&["std.linalg.Matrix.transpose"], 0)
            .contains("transpose")
    );
    assert_eq!(
        c.json(&["Array"], 0)["symbol"]["typeParameters"],
        json!(["T"])
    );
    assert!(c.text(&["Array.map"], 0).contains("xs.iter().map(f)"));
    let map = c.json(&["Array.map"], 0);
    assert_eq!(map["symbol"]["qualifiedName"], "prelude.Iterator.map");
    assert_eq!(map["symbol"]["typeParameters"], json!(["T", "U"]));
    assert_eq!(c.json(&["Array.len"], 0)["symbol"]["returnType"], "Int");
    assert_eq!(
        c.json(&["std.linalg.no_such_name"], 1)["error"]["code"],
        "unresolved"
    );
}

#[test]
fn checked_metadata_dependencies_and_non_execution() {
    let Some(c) = Case::new() else { return };
    c.package();
    assert_eq!(c.json(&["local_api"], 0)["symbol"]["visibility"], "package");
    let s = c.json(&["positive"], 0);
    let s = &s["symbol"];
    assert_eq!(s["documentation"], "Checked contract.");
    assert_eq!(s["effects"], json!(["Console"]));
    assert_eq!(s["requires"], json!(["n > 0"]));
    assert_eq!(s["ensures"], json!(["result > 0"]));
    assert_eq!(s["package"], "app");
    let text = c.text(&["main.positive"], 0);
    for part in [
        "requires n > 0",
        "ensures result > 0",
        "effects { Console }",
        "Checked contract.",
        "main.shiki:",
    ] {
        assert!(text.contains(part), "{text}");
    }
    assert_eq!(c.json(&["echo"], 0)["symbol"]["bounds"], json!(["T: Eq"]));
    assert_eq!(
        c.json(&["Sample.size"], 0)["symbol"]["documentation"],
        "Read a value."
    );
    assert!(c.text(&["Sample.make"], 0).contains("fn make"));
    assert!(
        c.text(&["dep.api.answer"], 0)
            .contains("pub fn answer() -> Int")
    );
    let widget = c.json(&["dep.api.Widget"], 0);
    assert_eq!(widget["symbol"]["documentation"], "Dependency record.");
    assert!(!widget.to_string().contains("hidden"));
    assert_eq!(
        c.json(&["dep.Widget"], 0)["symbol"]["qualifiedName"],
        "dep.api.Widget"
    );
    assert_eq!(
        c.json(&["dep.api.Widget.size"], 0)["symbol"]["visibility"],
        "public"
    );
    assert!(!c.dir.path().join("shiki.lock").exists());
}

#[test]
fn ambiguous_private_missing_and_invalid_queries_fail_closed() {
    let Some(c) = Case::new() else { return };
    c.package();
    let names = [
        "dep.api.Widget.size",
        "main.Sample.size",
        "unused.Other.size",
    ];
    assert_eq!(c.json(&["size"], 1)["error"]["candidates"], json!(names));
    let msg = c.text(&["size"], 1);
    for name in names {
        assert!(msg.contains(name), "{msg}");
    }
    for name in [
        "main.secret",
        "Sample.hidden",
        "dep.secret",
        "dep.internal",
        "std.plot.export.private",
    ] {
        assert_eq!(c.json(&[name], 1)["error"]["code"], "private", "{name}");
        assert!(c.text(&[name], 1).contains("private"));
    }
    assert_eq!(c.json(&["missing"], 1)["error"]["code"], "unresolved");
    assert!(c.text(&["missing"], 1).contains("missing"));
    assert_eq!(
        c.json(&["positive", "--impls"], 1)["error"]["code"],
        "invalidTarget"
    );
    assert_eq!(c.json(&["--unknown"], 2)["error"]["code"], "usage");
    fs::write(
        c.dir.path().join("src/unused.shiki"),
        "pub fn broken() -> Int { false }\n",
    )
    .unwrap();
    assert!(
        c.json(&["Sample"], 1)["error"]["code"]
            .as_str()
            .unwrap()
            .starts_with("SHK-")
    );
}

#[test]
fn implementations_are_nominal_and_have_provenance() {
    let Some(c) = Case::new() else { return };
    c.package();
    let sample = c.json(&["Sample", "--impls"], 0);
    assert_eq!(sample["symbol"]["documentation"], "日本語の説明。");
    let rows = sample["impls"].as_array().unwrap();
    let text = c.text(&["Sample", "--impls"], 0);
    for (name, origin) in [
        ("Eq", "builtin-derive"),
        ("Display", "builtin-derive"),
        ("dep.Label", "external-derive"),
        ("main.Local", "handwritten"),
    ] {
        assert!(
            rows.iter().any(|row| row["trait"] == name
                && row["origin"] == origin
                && row["target"] == "main.Sample"
                && row["location"]["line"].is_number()),
            "{rows:?}"
        );
        assert!(text.contains(origin), "{text}");
    }
    for name in ["dep.Label", "Local", "Eq"] {
        let v = c.json(&[name, "--impls"], 0);
        assert_eq!(v["impls"].as_array().unwrap().len(), 1);
        assert_eq!(v["impls"][0]["target"], "main.Sample");
    }
}

#[test]
fn help_and_forced_stage_zero() {
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_shiki"))
            .env("SHIKI_FRONTEND", "stage0")
            .args(args)
            .output()
            .unwrap()
    };
    let help = run(&["help", "show"]);
    assert!(help.status.success() && String::from_utf8_lossy(&help.stdout).contains("--impls"));
    let err = run(&["show", "Array", "--json"]);
    assert_eq!(err.status.code(), Some(1));
    assert_eq!(
        serde_json::from_slice::<Value>(&err.stdout).unwrap()["error"]["code"],
        "SHK-B002"
    );
}
