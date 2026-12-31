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
            .env_remove("SHIKI_TEST_EMITTER")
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

    fn retry_methods(&self, query: &str, expected: &[(&str, u64)]) {
        let response = self.json(&[query], 1);
        assert_eq!(response["error"]["code"], "ambiguous");
        let candidates = response["error"]["candidates"].as_array().unwrap();
        assert_eq!(candidates.len(), expected.len(), "{response}");
        for (candidate, &(name, line)) in candidates.iter().zip(expected) {
            assert_eq!(candidate, name);
            let hit = self.json(&[candidate.as_str().unwrap()], 0);
            assert_eq!(hit["symbol"]["qualifiedName"], name);
            assert_eq!(hit["symbol"]["location"]["line"], line);
        }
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
        "std.plot.export.bitmap.rasterize",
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

#[test]
fn private_matches_prevent_implicit_dependency_selection() {
    let Some(c) = Case::new() else { return };
    let root = c.dir.path();
    write_pkg(root, "app", "\n[dependencies]\ndep = { path = \"dep\" }\n");
    write_pkg(&root.join("dep"), "dep", "");
    fs::write(root.join("dep/src/lib.shiki"), "module lib\n").unwrap();
    for (path, access) in [("src/main.shiki", ""), ("dep/src/api.shiki", "pub ")] {
        fs::write(root.join(path), format!(
            "{access}fn secret() -> Int {{ 3 }}\npub struct T {{}}\nimpl T {{ {access}fn f(self) -> Int {{ 1 }} }}\n"
        )).unwrap();
    }
    for short in ["secret", "T.f"] {
        let qualified = format!("dep.api.{short}");
        let response = c.json(&[short], 1);
        assert_eq!(response["error"]["code"], "ambiguous");
        assert_eq!(response["error"]["candidates"], json!([qualified]));
        let message = c.text(&[short], 1);
        assert!(message.contains("inaccessible") && message.contains(&qualified));
        assert_eq!(c.json(&[&qualified], 0)["symbol"]["package"], "dep");
    }
}

#[test]
fn canonical_byte_types_and_provider_filtering() {
    let Some(c) = Case::new() else { return };
    write_pkg(c.dir.path(), "app", "");
    fs::write(
        c.dir.path().join("src/main.shiki"),
        r#"import std.bytes
import std.time
import std.csv
pub fn text() -> Int { 1 }
pub fn csv_record_at_bytes() -> Int { 2 }
"#,
    )
    .unwrap();
    for name in ["Bytes", "ByteBuf"] {
        let result = c.json(&[name], 0);
        assert_eq!(
            result["symbol"]["qualifiedName"],
            format!("std.bytes.{name}")
        );
        assert_eq!(result["symbol"]["kind"], "struct");
        assert_eq!(result["symbol"]["location"]["path"], "std.bytes");
        assert!(
            c.text(&[&format!("std.bytes.{name}.len")], 0)
                .contains("fn len(")
        );
    }
    for name in ["text", "csv_record_at_bytes"] {
        assert_eq!(c.json(&[name], 0)["symbol"]["module"], "main");
    }
    let eq = c.json(&["Eq", "--impls"], 0);
    for private in ["std.octets", "std.wire", "std.science"] {
        assert!(!eq.to_string().contains(private));
    }
    assert!(
        eq["impls"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["target"] == "std.bytes.Bytes")
    );
    let bytes = c.json(&["std.bytes.Bytes", "--impls"], 0);
    assert_eq!(bytes["symbol"]["kind"], "struct");
    assert!(!bytes.to_string().contains("octets"));
    for interface in ["Eq", "Ord", "Index", "IntoIterator", "Display"] {
        assert!(
            bytes["impls"]
                .as_array()
                .unwrap()
                .iter()
                .any(|r| r["target"] == "std.bytes.Bytes"
                    && r["trait"] == interface
                    && r["location"]["path"] == "std.bytes"),
            "{bytes}"
        );
    }
    assert!(c.text(&["std.bytes.Bytes"], 0).contains("pub struct Bytes"));
    assert_eq!(
        c.json(&["std.csv.csv_record_at_bytes"], 1)["error"]["code"],
        "private"
    );
}

#[test]
fn plot_export_only_hides_implementation_modules() {
    let Some(c) = Case::new() else { return };
    assert!(
        c.text(&["std.plot.export.measure_text"], 0)
            .contains("pub fn measure_text(")
    );
    assert_eq!(
        c.json(&["std.plot.export.svg.parse"], 1)["error"]["code"],
        "private"
    );
}

#[test]
fn trait_method_candidates_are_distinct_and_retryable() {
    let Some(c) = Case::new() else { return };
    write_pkg(c.dir.path(), "app", "");
    fs::write(
        c.dir.path().join("src/main.shiki"),
        r#"pub struct X { pub n: Int }
impl From[Int] for X { fn from(n: Int) -> X { X { n } } }
impl From[String] for X { fn from(s: String) -> X { X { n: s.len() } } }
"#,
    )
    .unwrap();
    let names = [
        "<main.X as From[Int]>.from",
        "<main.X as From[String]>.from",
    ];
    for query in ["from", "X.from", "main.X.from"] {
        let response = c.json(&[query], 1);
        assert_eq!(response["error"]["candidates"], json!(names));
    }
    for (name, ty) in names.into_iter().zip(["Int", "String"]) {
        let hit = c.json(&[name], 0);
        assert_eq!(hit["symbol"]["qualifiedName"], name);
        assert_eq!(hit["symbol"]["parameters"][0]["type"], ty);
        assert!(c.text(&[name], 0).contains(name));
    }
}

#[test]
fn inherent_method_retries_ignore_public_and_private_trait_methods() {
    let Some(c) = Case::new() else { return };
    write_pkg(c.dir.path(), "app", "");
    let source = r#"pub struct Cat {}
pub trait Named { fn name(self: Self) -> String }
impl Named for Cat { fn name(self: Self) -> String { "trait" } }
impl Cat { pub fn name(self) -> String { "inherent" } }
"#;
    let main = c.dir.path().join("src/main.shiki");
    fs::write(&main, source).unwrap();
    let inherent = ("main.Cat.name", 4);
    let trait_method = ("<main.Cat as Named>.name", 3);
    c.retry_methods("Cat.name", &[trait_method, inherent]);
    fs::write(&main, source.replace("pub trait", "trait")).unwrap();
    c.retry_methods("Cat.name", &[inherent]);
    assert_eq!(c.json(&[trait_method.0], 1)["error"]["code"], "private");
}

#[test]
fn concrete_impl_targets_are_distinct_and_retryable() {
    let Some(c) = Case::new() else { return };
    write_pkg(c.dir.path(), "app", "");
    fs::write(
        c.dir.path().join("src/main.shiki"),
        r#"pub struct Box[T] { pub val: T }
pub trait Tag { fn tag(self: Self) -> Int }
impl Tag for Box[Int] { fn tag(self: Self) -> Int { 1 } }
impl Tag for Box[String] { fn tag(self: Self) -> Int { 2 } }
"#,
    )
    .unwrap();
    for query in ["Box.tag", "main.Box.tag"] {
        c.retry_methods(
            query,
            &[
                ("<main.Box[Int] as Tag>.tag", 3),
                ("<main.Box[String] as Tag>.tag", 4),
            ],
        );
    }
}

#[test]
fn private_standard_helpers_do_not_shadow_package_functions() {
    let Some(c) = Case::new() else { return };
    write_pkg(c.dir.path(), "app", "");
    fs::write(
        c.dir.path().join("src/main.shiki"),
        "import std.stats\npub fn finite() -> Int { 1 }\n",
    )
    .unwrap();
    assert_eq!(
        c.json(&["finite"], 0)["symbol"]["qualifiedName"],
        "main.finite"
    );
    assert_eq!(c.json(&["std.stats.finite"], 1)["error"]["code"], "private");
}

#[test]
fn source_parameters_headers_aliases_and_local_prelude() {
    let Some(c) = Case::new() else { return };
    write_pkg(c.dir.path(), "app", "");
    fs::write(c.dir.path().join("src/main.shiki"), "import prelude\n").unwrap();
    fs::write(
        c.dir.path().join("src/prelude.shiki"),
        r#"module prelude
pub fn make[T: Default](mut n: Int, (x, y): (Int, Int)) -> T { T.default() }
pub trait Demo { fn method(self: Self) -> Int { 42 } }
pub fn constrained[const A: Nat, const B: Nat]() -> Int
  where A >= 1,
        B >= 2
{ 55 }
@derive(Eq)
pub struct Real { pub x: Int }
pub type Alias = Real
"#,
    )
    .unwrap();
    let make = c.json(&["prelude.make"], 0);
    assert_eq!(make["symbol"]["package"], "app");
    assert_eq!(
        make["symbol"]["parameters"],
        json!([{"name":"n","type":"Int"},{"name":"(x, y)","type":"(Int, Int)"}])
    );
    assert_eq!(make["symbol"]["bounds"], json!(["T: Default"]));
    assert_eq!(
        c.json(&["Demo.method"], 0)["symbol"]["signature"],
        "fn method(self: Self) -> Int"
    );
    let header = c.json(&["constrained"], 0);
    assert!(
        header["symbol"]["signature"]
            .as_str()
            .unwrap()
            .ends_with("where A >= 1,\n        B >= 2")
    );
    let alias = c.json(&["Alias", "--impls"], 0);
    assert_eq!(alias["impls"][0]["target"], "prelude.Real");
    assert_eq!(alias["impls"][0]["package"], "app");
    assert_eq!(c.json(&["Array"], 0)["symbol"]["package"], "prelude");
}

#[test]
fn transitive_impl_traits_use_the_dependency_alias() {
    let Some(c) = Case::new() else { return };
    let root = c.dir.path();
    write_pkg(root, "app", "\n[dependencies]\ndep = { path = \"dep\" }\n");
    write_pkg(
        &root.join("dep"),
        "dep",
        "\n[dependencies]\nlabels = { path = \"labels\" }\n",
    );
    write_pkg(&root.join("dep/labels"), "labels", "");
    fs::write(root.join("src/main.shiki"), "import dep\n").unwrap();
    fs::write(
        root.join("dep/labels/src/lib.shiki"),
        "pub trait Label { fn label(self: Self) -> Int }\n",
    )
    .unwrap();
    fs::write(
        root.join("dep/src/lib.shiki"),
        r#"import labels.{Label}
pub struct X {}
impl Label for X { fn label(self: Self) -> Int { 1 } }
"#,
    )
    .unwrap();
    let result = c.json(&["dep.X", "--impls"], 0);
    assert_eq!(result["impls"][0]["trait"], "labels.Label");
    assert!(!result.to_string().contains('#'));
    assert!(c.text(&["dep.X", "--impls"], 0).contains("labels.Label"));
}

/// #1137. Types that inference handles without an entry in the signature
/// table, and members of them.
#[test]
fn builtin_types_without_table_entries() {
    let Some(c) = Case::new() else { return };
    for (name, signature) in [
        ("Complex", "type Complex[T]"),
        ("Soa", "type Soa[T]"),
        ("Tensor", "type Tensor[T, Shape]"),
        ("Channel", "type Channel[T]"),
        ("AsyncStream", "type AsyncStream[T]"),
    ] {
        let found = c.json(&[name], 0);
        let s = &found["symbol"];
        assert_eq!(s["qualifiedName"], format!("prelude.{name}"));
        assert_eq!(s["kind"], "type");
        assert_eq!(s["signature"], signature);
        assert_eq!(s["package"], "prelude");
        assert!(c.text(&[name], 0).contains(signature));
        assert_eq!(c.json(&[&format!("prelude.{name}")], 0)["symbol"], *s);
    }
    for (name, kind, signature) in [
        ("Complex.real", "method", "Complex[F64].real: fn() -> F64"),
        (
            "Complex.conj",
            "method",
            "Complex[F64].conj: fn() -> Complex[F64]",
        ),
        (
            "Complex.exp",
            "method",
            "Complex[F64].exp: fn() -> Complex[F64]",
        ),
        ("Complex.i", "function", "Complex.i: fn() -> Complex[F64]"),
        ("Soa.push", "method", "Soa[T].push: fn(T) -> Soa[T]"),
        (
            "Soa.from_array",
            "function",
            "Soa.from_array: fn(Array[T]) -> Soa[T]",
        ),
        (
            "Tensor.transpose",
            "method",
            "Tensor[T, M, N].transpose: fn() -> Tensor[T, N, M]",
        ),
        (
            "Tensor.solve",
            "method",
            "Tensor[T, N, N].solve: fn(Tensor[T, N, K]) -> Result[Tensor[T, N, K], String]",
        ),
        (
            "Channel.recv",
            "function",
            "Channel.recv: fn(Channel[T]) -> Result[Option[T], String] effects { Async }",
        ),
        (
            "AsyncStream.next",
            "method",
            "AsyncStream[T].next: fn() -> Option[T] effects { Async }",
        ),
    ] {
        let found = c.json(&[name], 0);
        let s = &found["symbol"];
        assert_eq!(s["qualifiedName"], format!("prelude.{name}"));
        assert_eq!(s["kind"], kind, "{name}");
        assert_eq!(s["signature"], signature);
    }
    let recv = c.json(&["Channel.recv"], 0);
    assert_eq!(recv["symbol"]["effects"], json!(["Async"]));
    assert_eq!(recv["symbol"]["typeParameters"], json!(["T"]));
    let matmul = c.json(&["Tensor.matmul"], 0);
    assert_eq!(
        matmul["symbol"]["typeParameters"],
        json!(["T", "M", "N", "K"])
    );
    // std.bytes declares the byte types, imported or not.
    let buf = c.json(&["ByteBuf"], 0);
    assert_eq!(buf["query"], "ByteBuf");
    assert_eq!(buf["symbol"]["qualifiedName"], "std.bytes.ByteBuf");
    assert_eq!(
        c.json(&["ByteBuf.push"], 0)["symbol"]["location"]["path"],
        "std.bytes"
    );
    for name in ["Complex.no_such_name", "ByteBuf.no_such_name"] {
        let missing = c.json(&[name], 1);
        assert_eq!(missing["error"]["code"], "unresolved");
        assert_eq!(missing["query"], name);
    }
}

#[test]
fn declarations_shadow_builtin_names() {
    let Some(c) = Case::new() else { return };
    write_pkg(c.dir.path(), "app", "");
    fs::write(
        c.dir.path().join("src/main.shiki"),
        r#"pub struct Channel { pub id: Int }
pub struct ByteBuf { pub id: Int }
pub fn real(x: Int) -> Int { x }
fn main() {}
"#,
    )
    .unwrap();
    for name in ["Channel", "ByteBuf", "real"] {
        let found = c.json(&[name], 0);
        assert_eq!(found["symbol"]["qualifiedName"], format!("main.{name}"));
    }
    assert_eq!(
        c.json(&["prelude.Channel"], 0)["symbol"]["package"],
        "prelude"
    );
    assert_eq!(c.json(&["Complex.real"], 0)["symbol"]["returnType"], "F64");
}
