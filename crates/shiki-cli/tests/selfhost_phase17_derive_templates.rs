//! ADR 0400. Standalone Stage 2 and the frozen, Stage 0-only entry point.
#![cfg(not(target_family = "wasm"))]

use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

fn command(dir: &Path, stage: Option<&Path>) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_shiki"));
    cmd.current_dir(dir)
        .env("SHIKI_CACHE_DIR", dir.join("cache"));
    for name in [
        "SHIKI_NO_CACHE",
        "SHIKI_FRONTEND",
        "SHIKI_PIPELINE",
        "SHIKI_PIPELINE_TRACE",
        "SHIKI_STAGE2_BIN",
        "SHIKI_TEST_EMITTER",
        "SHIKI_STAGE2_HANDOFF",
        "SHIKI_TEST_FORCE_LEGACY_FALLBACK",
    ] {
        cmd.env_remove(name);
    }
    if let Some(bin) = stage {
        cmd.env("SHIKI_STAGE2_BIN", bin);
    }
    cmd
}

struct Case {
    dir: tempfile::TempDir,
    stage: Option<PathBuf>,
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

impl Case {
    fn new() -> Option<Self> {
        let stage = if cfg!(shiki_embedded_stage2) {
            None
        } else {
            Some(
                fs::canonicalize(
                    std::env::var_os("SHIKI_TEST_STAGE2")
                        .or_else(|| std::env::var_os("SHIKI_STAGE2_BIN"))?,
                )
                .unwrap(),
            )
        };
        Some(Self {
            dir: tempfile::tempdir().unwrap(),
            stage,
        })
    }

    fn write(&self, file: &str, source: &str) {
        fs::write(self.dir.path().join(file), source).unwrap();
    }

    fn cmd(&self) -> Command {
        command(self.dir.path(), self.stage.as_deref())
    }

    fn run(&self, args: &[&str]) -> Output {
        self.cmd().args(args).arg("main.shiki").output().unwrap()
    }

    fn prints(&self, source: &str, expected: &str) {
        self.check_targets(source, expected, true);
    }

    fn check_targets(&self, source: &str, expected: &str, web: bool) {
        self.write("main.shiki", source);
        let mut targets: Vec<&[&str]> = vec![
            &["run"],
            &[
                "build",
                "--target",
                "native",
                "--pipeline",
                "core",
                "-o",
                "app.exe",
            ],
        ];
        if web {
            targets.push(&["run", "--target", "wasm-gc"]);
            if Command::new("node").arg("--version").output().is_ok() {
                targets.push(&["run", "--target", "js"]);
            } else {
                eprintln!("Skipping JS Core because Node.js is unavailable");
            }
        }
        for (index, args) in targets.into_iter().enumerate() {
            let trace = self.dir.path().join(format!("route-{index}.jsonl"));
            fs::write(&trace, "").unwrap();
            let out = self
                .cmd()
                .env("SHIKI_PIPELINE_TRACE", &trace)
                .args(args)
                .arg("main.shiki")
                .output()
                .unwrap();
            assert!(out.status.success(), "{args:?}: {}", text(&out.stderr));
            let row: serde_json::Value = serde_json::from_slice(&fs::read(trace).unwrap()).unwrap();
            assert_eq!(row["actualRoute"], "core", "{row}");
            assert_eq!(row["frontend"], "stage2", "{row}");
            if args[0] == "run" {
                for event in row["events"].as_array().unwrap() {
                    assert!(
                        !matches!(
                            event["event"].as_str(),
                            Some("handoff" | "fallback" | "reject" | "unsupported")
                        ),
                        "{row}"
                    );
                }
            }
            let out = if args[0] == "build" {
                Command::new(self.dir.path().join("app.exe"))
                    .current_dir(self.dir.path())
                    .output()
                    .unwrap()
            } else {
                out
            };
            assert!(out.status.success(), "{args:?}: {}", text(&out.stderr));
            assert_eq!(text(&out.stdout), expected, "{args:?}");
        }
    }

    fn rejects(&self, src: &str, parts: &[&str]) {
        self.write("main.shiki", src);
        for action in ["check", "run"] {
            let out = self.run(&[action]);
            let error = text(&out.stderr);
            assert!(
                !out.status.success() && out.stdout.is_empty(),
                "{action}: {src}"
            );
            for part in parts {
                assert!(
                    error.contains(part),
                    "{action}: missing {part:?} in {error}"
                );
            }
        }
    }
}

const LIB: &str = r#"module labels
pub derive Label for T {
  fn label(self: T) -> String {
    let mut result = prefix() + T.name
    comptime for f in T.fields { result += "/" + f.name + "=" + f.type }
    result
  }
}
pub trait Label { fn label(self: Self) -> String }
fn prefix() -> String { "def:" }
"#;

const USE: &str = r#"import labels.{Label}
@derive(Label)
struct Pair[A] { result: A, f: Int }
fn prefix() -> String { "captured:" }
fn main() effects { Console } {
  let result = Pair { result: 1, f: 2 }
  let f = Pair { result: "two", f: 3 }
  println(result.label())
  println(f.label())
}
"#;

#[test]
fn stage_zero_fails_closed_even_for_a_template_in_an_import() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("labels.shiki"), LIB).unwrap();
    for source in [
        USE,
        "import labels\nfn main() {}",
        "@derive(alias.Label) struct S {}\nfn main() {}",
        "@derive(Label) struct S { @attr(Label, k = true) x: Int }\nfn main() {}",
        "trait A {}\npub derive A for T {}\nfn main() {}",
    ] {
        fs::write(dir.path().join("main.shiki"), source).unwrap();
        for verb in ["check", "run"] {
            let out = command(dir.path(), None)
                .env("SHIKI_FRONTEND", "stage0")
                .args([verb, "main.shiki"])
                .output()
                .unwrap();
            let error = text(&out.stderr);
            assert!(!out.status.success() && out.stdout.is_empty());
            assert!(
                error.contains("SHK-B002")
                    && error.contains("typed derive template")
                    && !error.contains("SHK-P001"),
                "{error}"
            );
        }
    }
}

#[test]
fn imported_forward_template_is_hygienic_and_never_falls_back() {
    let Some(case) = Case::new() else { return };
    case.write("labels.shiki", LIB);
    case.prints(USE, "def:Pair/result=A/f=Int\ndef:Pair/result=A/f=Int\n");
    let trace = case.dir.path().join("pipeline.jsonl");
    let out = case
        .cmd()
        .env("SHIKI_PIPELINE_TRACE", &trace)
        .args(["run", "--pipeline", "legacy", "main.shiki"])
        .output()
        .unwrap();
    assert!(
        !out.status.success() && text(&out.stderr).contains("SHK-B001"),
        "{}",
        text(&out.stderr)
    );
    let log = fs::read_to_string(trace).unwrap();
    let row: serde_json::Value = serde_json::from_str(log.lines().next().unwrap()).unwrap();
    assert_eq!(row["actualRoute"], "unsupported");
    assert_eq!(row["reason"], "legacy_pipeline_unsupported");
}

#[test]
fn type_annotations_are_resolved_at_the_definition_site() {
    let Some(case) = Case::new() else { return };
    case.write(
        "labels.shiki",
        r#"module labels
pub trait Label { fn label(self: Self) -> String }
struct Token { x: Int }
fn token() -> Token { Token { x: 7 } }
impl Token { fn code(self: Self) -> String { self.x.to_string() } }
pub derive Label for T {
  fn label(self: T) -> String {
    let t: Token = token()
    t.code() + t.x.to_string() + T.name
  }
}
"#,
    );
    case.prints(
        r#"import labels.{Label}
struct Token { x: String }
@derive(Label)
struct S { t: Token }
fn main() effects { Console } {
  let t = Token { x: "use" }
  println(S { t }.label())
}
"#,
        "77S\n",
    );
}

#[test]
fn bilingual_guide_uses_the_written_generic_type() {
    let Some(case) = Case::new() else { return };
    let examples = [
        include_str!("../../../docs/src/content/docs/next/traits.md"),
        include_str!("../../../docs/src/content/docs/en/next/traits.md"),
    ]
    .map(|doc| {
        doc.replace("\r\n", "\n")
            .split_once("```text title=\"labels.shiki\"\n")
            .unwrap()
            .1
            .split_once("```")
            .unwrap()
            .0
            .to_owned()
    });
    assert_eq!(examples[0], examples[1]);
    case.prints(
        &examples[0],
        "Pair/left=A/right=Int\nPair/left=A/right=Int\n",
    );
}

#[test]
fn struct_and_variant_metadata_and_typed_field_access() {
    let Some(case) = Case::new() else { return };
    case.prints(
        r#"@derive(Info)
struct Data { @serde(skip) x: Int = 9, y: Int }
@derive(Info)
enum Event { @serde(rename = "blank") Empty, Item(Int), Named { n: String } }
trait Info { fn info(self: Self) -> String }
derive Info for T {
  fn info(self: T) -> String {
    let mut s = T.name
    comptime for f in T.fields {
      s += f.attributes + f.name + f.get(self).to_string()
      if f.has_default { s += f.default.to_string() }
    }
    comptime for v in T.variants {
      s += "/" + v.attributes + v.name
      comptime for f in v.fields { s += ":" + f.type }
    }
    s
  }
}
fn main() effects { Console } {
  println(Data { x: 1, y: 2 }.info())
  println(Empty.info())
}
"#,
        "Data@serde(skip)x19y2\nEvent/@serde(rename = \"blank\")Empty/Item:Int/Named:String\n",
    );
}

#[test]
fn standard_folds_keep_declared_order_payloads_and_written_defaults() {
    let Some(case) = Case::new() else { return };
    let source = r#"@derive(Eq, Hash, Ord, Default, Display)
struct Pair[A] { z: A, a: Int = 17 }
@derive(Eq, Ord, Default)
enum Choice[A] { Z, Aye(A, Int), Last }
struct No {}
@derive(Default)
struct Options[T] { x: Option[T] = None }
fn main() effects { Console } {
  let p = Pair[Int].default()
  println(p.z)
  println(p.a)
  println(p.cmp(Pair { z: 1, a: 0 }))
  println(p.cmp(Pair { z: 0, a: 17 }))
  println(Choice[Int].default().cmp(Aye(0, 0)))
  println(Aye(2, 3).cmp(Aye(2, 1)))
  println(Aye(1, 3).cmp(Aye(2, 1)))
  println(Options[No].default().x.is_none())
}
"#;
    let expected = "0\n17\n-1\n0\n-1\n1\n-1\ntrue\n";
    case.write("main.shiki", source);
    let reference = command(case.dir.path(), None)
        .env("SHIKI_FRONTEND", "stage0")
        .args(["run", "main.shiki"])
        .output()
        .unwrap();
    assert!(reference.status.success(), "{}", text(&reference.stderr));
    assert_eq!(text(&reference.stdout), expected);
    // Force the Stage 2-only route for this otherwise portable source.
    case.prints(
        &format!("trait Marker {{}}\nderive Marker for T {{}}\n{source}"),
        expected,
    );
}

#[test]
fn template_changes_invalidate_the_callers_interface_closure() {
    let Some(case) = Case::new() else { return };
    case.write("main.shiki", USE);
    case.write("labels.shiki", LIB);
    let check = || {
        let out = case
            .cmd()
            .env("SHIKI_CACHE_TRACE", "1")
            .args(["check", "main.shiki"])
            .output()
            .unwrap();
        let log = text(&out.stderr);
        assert!(out.status.success(), "{log}");
        log
    };
    let cold = check();
    assert!(cold.contains("miss module @ "), "{cold}");
    let hot = check();
    assert!(
        hot.contains("hit module @ ") || hot.contains("hit graph check"),
        "{hot}"
    );
    case.write(
        "labels.shiki",
        &LIB.replace("prefix() + T.name", r#""new:" + T.name"#),
    );
    let edited = check();
    assert!(edited.contains("miss module @ "), "{edited}");
    let out = case.run(&["run"]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert_eq!(
        text(&out.stdout),
        "new:Pair/result=A/f=Int\nnew:Pair/result=A/f=Int\n"
    );
    let uncached = case
        .cmd()
        .env("SHIKI_NO_CACHE", "1")
        .args(["run", "main.shiki"])
        .output()
        .unwrap();
    assert!(uncached.status.success());
    assert_eq!(out.stdout, uncached.stdout);
}

#[test]
fn invalid_templates_and_budget_overruns_fail_before_execution() {
    let Some(case) = Case::new() else { return };
    for (body, reason) in [
        ("@derive(Tag)", "recursive derive"),
        ("import other", "forbidden import"),
        ("struct Extra {}", "forbidden struct"),
        ("impl Other for Foreign {}", "forbidden impl"),
        (
            "fn tag(self: T) -> Int { comptime { println(1) } }",
            "host I/O",
        ),
        (
            "fn tag(self: T) -> Int { T.align }",
            "unsupported derive metadata",
        ),
        (
            "fn tag(self: T) -> Int { T.size }",
            "unsupported derive metadata",
        ),
        (
            "fn tag(self: T) -> Int { comptime for f in T.fields { let x = f.offset }; 0 }",
            "unknown field metadata",
        ),
    ] {
        let source = format!(
            "trait Tag {{ fn tag(self: Self) -> Int }}\n\
             derive Tag for T {{ {body} }}\n\
             @derive(Tag) struct S {{ x: Int }}\nfn main() {{}}"
        );
        case.rejects(&source, &[reason]);
    }
    case.rejects(
        "trait A {}\ntrait B {}\nderive A for T { @derive(B) }\nderive B for T { @derive(A) }\nfn main() {}",
        &["recursive derive"],
    );
    case.rejects(
        "struct Foreign {}\ntrait A {}\nderive A for Foreign {}\nfn main() {}",
        &["fresh type parameter"],
    );
    let fields = (0..50)
        .map(|i| format!("x{i}: Int"))
        .collect::<Vec<_>>()
        .join(", ");
    let source = |fields: &str, expr: &str| {
        format!(
            "trait Tag {{ fn tag(self: Self) -> Int }}\n\
             derive Tag for T {{ fn tag(self: T) -> Int {{ {expr} }} }}\n\
             @derive(Tag) struct S {{ {fields} }}\nfn main() {{}}"
        )
    };
    let loops = "comptime for a in T.fields {
        comptime for b in T.fields {
            comptime for c in T.fields { let x = c.name }
        }
    }\n0";
    case.rejects(&source(&fields, loops), &["expansion budget exceeded"]);
    let deep = "1 + ".repeat(55) + "1";
    case.rejects(
        &source("x: Int", &deep),
        &["expansion budget exceeded", "depth 48"],
    );
}

#[test]
fn diagnostics_point_to_the_argument_and_the_imported_method() {
    let Some(case) = Case::new() else { return };
    // Specializing dyn Holder[Int] moves the template in the checked source.
    // The related range must still index the file as written.
    for (expr, message) in [("T.size", "memory layout"), ("42", "expected String")] {
        let module = format!(
            "module labels\n\
             trait Holder[A] {{ fn holds(self: Self, x: A) -> Bool }}\n\
             fn consume(h: dyn Holder[Int]) {{}}\n\
             pub trait Label {{ fn label(self: Self) -> String }}\n\
             pub derive Label for T {{\n  fn label(self: T) -> String {{ {expr} }}\n}}\n"
        );
        case.write("labels.shiki", &module);
        case.rejects(
            USE,
            &[
                "main.shiki:2:9",
                "labels.shiki:6:",
                "in derive template",
                message,
            ],
        );
        let out = case.run(&["check", "--format=json"]);
        assert!(!out.status.success());
        let diag: serde_json::Value = serde_json::from_slice(&out.stderr).unwrap();
        assert_eq!(diag["span"]["file"], "main.shiki");
        assert_eq!(diag["span"]["startByte"], USE.find("(Label)").unwrap() + 1);
        let note = &diag["related"][0];
        assert_eq!(note["file"], "labels.shiki");
        let start = note["startByte"].as_u64().unwrap() as usize;
        let end = note["endByte"].as_u64().unwrap() as usize;
        assert!(module[start..end].contains(expr.trim_start_matches("T.")));
    }
    case.write("labels.shiki", &LIB.replace("pub derive", "derive"));
    case.rejects(USE, &["SHK-N004", "private"]);
}

#[test]
fn missing_bounds_and_invalid_standard_derives() {
    let Some(case) = Case::new() else { return };
    case.rejects(
        "trait Tag { fn tag(self: Self) -> String }
         derive Tag for T: Ord { fn tag(self: T) -> String { T.name } }
         struct No {}
         @derive(Tag) struct Box[A] { x: A }
         fn main() { let x = Box { x: No {} }.tag() }",
        &["SHK-T007", "No does not implement Ord"],
    );
    for (declaration, reason) in [
        ("@derive(Eq, Ord) struct S { x: F64 }", "no total order"),
        (
            "@derive(Eq, Ord) struct S { x: Array[F64] }",
            "and F64 has no total order",
        ),
        (
            "@derive(Eq, Ord) struct S { x: No }",
            "does not implement Ord",
        ),
        ("@derive(Ord) struct S { x: Int }", "Ord requires Eq"),
        (
            "@derive(Default) struct S { x: No }",
            "does not implement Default",
        ),
        ("@derive(Default) enum E { A(Int) }", "carries a payload"),
    ] {
        let portable = format!("@derive(Eq) struct No {{}}\n{declaration}\nfn main() {{}}");
        case.write("main.shiki", &portable);
        let reference = command(case.dir.path(), None)
            .env("SHIKI_FRONTEND", "stage0")
            .args(["check", "main.shiki"])
            .output()
            .unwrap();
        assert!(!reference.status.success());
        let error = text(&reference.stderr);
        assert!(error.contains(reason), "{error}");
        // Keep the source location identical. Default can add field context
        // to the same missing-implementation diagnostic in Stage 2.
        let (location, _) = error.split_once(": error[SHK-T007]").unwrap();
        let source = format!("{portable}\ntrait Marker {{}}\nderive Marker for T {{}}");
        case.rejects(&source, &[location, "SHK-T007", reason]);
    }
}

#[test]
fn reversed_lexicographic_binds_rhs_and_preserves_named_payloads() {
    let Some(case) = Case::new() else { return };
    case.prints(
        r#"trait Desc { fn c(self: Self, rhs: Self) -> Int }
derive Desc for T {
  fn c(self: T, rhs: T) -> Int {
    lexicographic(comptime for f in T.fields { f.compare(rhs, self) })
  }
}
@derive(Desc)
struct Pair { z: Int, a: Int }
@derive(Desc)
enum Event { Z, A(Int), Named { z: Int, a: Int } }
fn main() effects { Console } {
  println(Pair { z: 1, a: 9 }.c(Pair { z: 2, a: 0 }))
  println(Z.c(A(1)))
  println(A(1).c(A(2)))
  println(Named { z: 1, a: 9 }.c(Named { z: 2, a: 0 }))
  println(Named { z: 2, a: 1 }.c(Named { z: 2, a: 0 }))
}
"#,
        "1\n1\n1\n1\n-1\n",
    );
}

#[test]
fn construct_in_a_method_with_an_unrelated_return_type() {
    let Some(case) = Case::new() else { return };
    case.prints(
        r#"trait Label { fn label(self: Self) -> String }
derive Label for T {
  fn label(self: T) -> String {
    let copy = construct(comptime for f in T.fields { f.get(self) })
    copy.x.to_string()
  }
}
@derive(Label)
struct Pair { x: Int, y: Int }
fn main() effects { Console } { println(Pair { x: 3, y: 4 }.label()) }
"#,
        "3\n",
    );
}

#[test]
fn nested_loops_retain_outer_bindings() {
    let Some(case) = Case::new() else { return };
    case.prints(
        r#"trait Label { fn label(self: Self) -> String }
derive Label for T {
  fn label(self: T) -> String {
    let mut s = ""
    comptime for a in T.fields {
      comptime for b in T.fields { s += a.name + b.name }
    }
    s
  }
}
@derive(Label)
struct Pair { x: Int, y: Int }
fn main() effects { Console } { println(Pair { x: 3, y: 4 }.label()) }
"#,
        "xxxyyxyy\n",
    );
}

#[test]
fn qualified_templates_disambiguate_same_named_traits() {
    let Some(case) = Case::new() else { return };
    case.write(
        "east.shiki",
        r#"module east
pub trait Label { fn east(self: Self) -> String }
pub derive Label for T { fn east(self: T) -> String { "E" } }
"#,
    );
    case.write(
        "west.shiki",
        r#"module west
pub trait Label { fn west(self: Self) -> String }
pub derive Label for T { fn west(self: T) -> String { "W" } }
"#,
    );
    case.prints(
        r#"import east as e
import west as w
@derive(e.Label, w.Label)
struct Thing { x: Int }
fn main() effects { Console } {
  let x = Thing { x: 2 }
  println(x.east() + x.west())
}
"#,
        "EW\n",
    );
}

#[test]
fn builtins_in_definition_scope_survive_homonyms() {
    let Some(case) = Case::new() else { return };
    // An explicit declaration in another template's own module still wins.
    case.write(
        "custom.shiki",
        r#"module custom
pub trait Custom { fn custom(self: Self) -> String }
fn Err(n: Int) -> String { "custom" }
pub derive Custom for T { fn custom(self: T) -> String { Err(42) } }
"#,
    );
    case.write(
        "labels.shiki",
        r#"module labels
pub trait Label { fn label(self: Self) -> String }
pub derive Label for T: Display {
  fn label(self: T) -> String {
    let good: Result[Option[Int], String] = Ok(Some(7))
    let bad: Result[Int, String] = Err("bad")
    let absent: Option[Int] = None
    if bad.is_err() && absent.is_none() && good.unwrap().unwrap() == 7 {
      format("{}!", T.name)
    } else { "wrong constructor" }
  }
}
"#,
    );
    case.prints(
        r#"import labels.{Label}
import custom.{Custom}
trait Display { fn local(self: Self) -> Int }
enum Status { Good, Err(Int) }
enum Other { Ok(String), Some(String), None }
fn format(x: Int) -> Int { x }
@derive(Label, Custom)
struct Box[A] { x: A }
fn main() effects { Console } {
  let x = Box { x: 2 }
  println(x.label())
  println(x.custom())
}
"#,
        "Box!\ncustom\n",
    );
}

#[test]
fn dyn_annotations_use_the_defining_trait() {
    let Some(case) = Case::new() else { return };
    case.write(
        "labels.shiki",
        r#"module labels
pub trait Label { fn label(self: Self) -> String }
pub trait Show { fn show(self: Self) -> String }
struct Token { x: Int }
impl Show for Token { fn show(self: Token) -> String { "yes" } }
fn make() -> dyn Show { Token { x: 1 } }
pub derive Label for T {
  fn label(self: T) -> String {
    let x: dyn Show = make()
    x.show()
  }
}
"#,
    );
    case.prints(
        r#"import labels.{Label}
trait Show { fn other(self: Self) -> Int }
@derive(Label)
struct Data { n: Int }
fn main() effects { Console } { println(Data { n: 2 }.label()) }
"#,
        "yes\n",
    );
}

#[test]
fn template_imports_normalize_statics_and_positional_and_unit_records() {
    let Some(case) = Case::new() else { return };
    case.write(
        "labels.shiki",
        r#"module labels
import tools.{Watch, Pt, UnitTag}
pub trait Label { fn label(self: Self) -> String }
pub derive Label for T {
  fn label(self: T) -> String { Watch.new().read(Pt(4), UnitTag).to_string() }
}
"#,
    );
    case.write(
        "tools.shiki",
        r#"module tools
pub struct Watch { pub x: Int }
pub struct Pt(Int)
pub struct UnitTag
impl Watch {
  pub fn new() -> Watch { Watch { x: 3 } }
  pub fn read(self: Watch, p: Pt, u: UnitTag) -> Int { self.x + p.0 }
}
"#,
    );
    case.prints(
        r#"import labels.{Label}
@derive(Label)
struct Data { n: Int }
fn main() effects { Console } { println(Data { n: 2 }.label()) }
"#,
        "7\n",
    );
}

#[test]
fn unchecked_construction_and_argument_rewrites_are_rejected() {
    let Some(case) = Case::new() else { return };
    case.rejects(r#"trait Flip { fn flip(self: Self) -> Self }
derive Flip for T { fn flip(self: T) -> T { construct(comptime for f in T.fields { -f.get(self) }) } }
@derive(Flip)
struct Range { lo: Int, hi: Int, invariant lo <= hi }
fn main() {}
"#, &["construct cannot bypass", "in derive template"]);
    case.rejects(r#"trait Flip { fn flip(self: Self) -> Self }
derive Flip for T { fn flip(self: T) -> T { construct(comptime for f in T.fields { -f.get(self) }) } }
@derive(Flip)
newtype Port = Int where self > 0
fn main() {}
"#, &["construct cannot bypass", "in derive template"]);
    case.rejects(
        r#"fn prefix(x: String = "default") -> String { x }
trait Label { fn label(self: Self) -> String }
derive Label for T { fn label(self: T) -> String { prefix() } }
@derive(Label)
struct Data { x: Int }
fn main() {}
"#,
        &["explicit positional arguments", "in derive template"],
    );
    case.rejects(
        r#"fn prefix(x: String) -> String { x }
trait Label { fn label(self: Self) -> String }
derive Label for T { fn label(self: T) -> String { prefix(x: "ok") } }
@derive(Label)
struct Data { x: Int }
fn main() {}
"#,
        &["explicit positional arguments", "in derive template"],
    );
    case.rejects(
        "trait A { fn count(self: Self) -> Int }
        derive A for T { fn count(self: T) -> Int {
          comptime for a in T.fields { comptime for b in T.fields { comptime for a in T.fields { let n = a.name } } }
          0
        } }
        @derive(A) struct S { x: Int }
        fn main() {}",
        &["duplicate reflection binding"],
    );
}

#[test]
fn builtin_derives_keep_private_bodies_out_of_the_interface() {
    let Some(case) = Case::new() else { return };
    case.write(
        "main.shiki",
        "import model\ntrait Marker {}\nderive Marker for T {}\nfn main() { let x = model.get() }",
    );
    let check = |value| {
        case.write("model.shiki", &format!("module model\n@derive(Eq, Ord, Default)\npub struct Data {{ pub x: Int }}\nfn private() -> Int {{ {value} }}\npub fn get() -> Data {{ Data {{ x: private() }} }}"));
        let out = case
            .cmd()
            .env("SHIKI_CACHE_TRACE", "1")
            .args(["check", "main.shiki"])
            .output()
            .unwrap();
        let log = text(&out.stderr);
        assert!(out.status.success(), "{log}");
        log
    };
    let cold = check(1);
    assert!(cold.contains("miss module @ "), "{cold}");
    let edit = check(2);
    assert!(
        edit.contains("miss module model ") && edit.contains("hit module @ "),
        "{edit}"
    );

    // A template with a body keeps its imported helpers exact (ADR 0419).
    case.write(
        "main.shiki",
        r#"import model
trait FromModel { fn number(self: Self) -> Int }
derive FromModel for T { fn number(self: T) -> Int { model.get().x } }
@derive(FromModel) struct Target {}
fn main() { let x = Target {}.number() }"#,
    );
    let _ = check(2);
    let edit = check(3);
    assert!(
        edit.contains("miss module model ") && edit.contains("miss module @ "),
        "{edit}"
    );
}

#[test]
fn affine_target_is_consumed_once() {
    let Some(case) = Case::new() else { return };
    let source = r#"trait Label { fn label(self: Self) -> String }
derive Label for T { fn label(self: T) -> String { T.name } }
@derive(Label)
affine struct Ticket { n: Int }
fn main() effects { Console } { println(Ticket { n: 1 }.label()) }
"#;
    // Affine records currently have Core support on the two host targets.
    case.check_targets(source, "Ticket\n", false);
    let twice = source.replace(
        "println(Ticket { n: 1 }.label())",
        "let x = Ticket { n: 1 }\n println(x.label())\n println(x.label())",
    );
    case.rejects(&twice, &["moved"]);
}

#[test]
fn lowering_keeps_use_and_definition_locations() {
    let Some(case) = Case::new() else { return };
    case.write(
        "defs.shiki",
        r#"module defs
pub trait Label { fn label(self: Self) -> String }
pub derive Label for T {
  fn label(self: T) -> String {
    let pattern = "{}"
    format(pattern, T.name)
  }
}
"#,
    );
    case.write(
        "main.shiki",
        r#"import defs.{Label}
@derive(Label)
struct S { x: Int }
fn main() effects { Console } { println(S { x: 1 }.label()) }
"#,
    );
    let out = case.run(&["run"]);
    let error = text(&out.stderr);
    assert!(!out.status.success());
    for part in [
        "SHK-B001",
        "main.shiki:2:9",
        "defs.shiki:4:",
        "in derive template",
    ] {
        assert!(error.contains(part), "{error}");
    }
}

#[test]
fn standard_derives_do_not_consume_user_expansion_limits() {
    let Some(case) = Case::new() else { return };
    let fields = (0..513)
        .map(|i| format!("x{i}: Int"))
        .collect::<Vec<_>>()
        .join(", ");
    // At twelve nodes per unit variant the user fold would exceed 16,384.
    let variants = (0..1366)
        .map(|i| format!("V{i}"))
        .collect::<Vec<_>>()
        .join(", ");
    let source = format!(
        "trait Marker {{}}\nderive Marker for T {{}}\n\
         @derive(Eq, Ord, Default)\nstruct Wide {{ {fields} }}\n\
         @derive(Eq, Ord, Default)\nenum Many {{ {variants} }}\nfn main() {{}}"
    );
    case.write("main.shiki", &source);
    let out = case.run(&["check"]);
    assert!(out.status.success(), "{}", text(&out.stderr));
}

#[test]
fn checked_constructors_still_validate_success_and_failure() {
    let Some(case) = Case::new() else { return };
    case.check_targets(
        r#"trait Marker {}
derive Marker for T {}
struct Range { lo: Int, hi: Int, invariant lo <= hi }
newtype Port = Int where self > 0
fn main() effects { Console } {
  println(Range.try_from(1, 5).is_ok())
  println(Range.try_from(5, 1).is_err())
  println(Port.try_from(1).is_ok())
  println(Port.try_from(0).is_err())
}
"#,
        "true\ntrue\ntrue\ntrue\n",
        false,
    );
}

// ADR 0424. The package boundary is intentional. Only the library defines
// the trait, format, template, primitive codecs and generic entry points.
const CBOR: &str = include_str!("derive_cbor/lib.shiki");
const CONSUMER: &str = include_str!("derive_cbor/main.shiki");

fn cbor_package() -> Option<Case> {
    let c = Case::new()?;
    for (dir, name, deps) in [
        ("", "demo", "[dependencies]\nwire = { path = \"wire\" }\n"),
        ("wire/", "wire", ""),
    ] {
        fs::create_dir_all(c.dir.path().join(dir).join("src")).unwrap();
        c.write(
            &format!("{dir}shiki.toml"),
            &format!(
                "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2026\"\n{deps}"
            ),
        );
    }
    c.write("wire/src/lib.shiki", CBOR);
    c.write("src/main.shiki", CONSUMER);
    Some(c)
}

#[test]
fn cbor_cross_package_roundtrip_native_and_wasi() {
    let Some(c) = cbor_package() else { return };
    // Independent vectors for {user: {id: 7}, xs: [1, null, 2]},
    // {Idle: {}}, {p: {"0": 4, "1": {id: 7}}} and {Named: {x: 9}}.
    let expected = concat!(
        "{\"json_id\":7}\n",
        "[162, 100, 117, 115, 101, 114, 161, 98, 105, 100, 7, 98, 120, 115, 131, 1, 246, 2]\n",
        "[161, 100, 73, 100, 108, 101, 160]\n",
        "[161, 97, 112, 162, 97, 48, 4, 97, 49, 161, 98, 105, 100, 7]\n",
        "[161, 101, 78, 97, 109, 101, 100, 161, 97, 120, 9]\n",
        "missing field id\nexpected integer\nunknown tag\n",
    );
    for (target, file) in [("native", "demo.exe"), ("wasm", "demo.wasm")] {
        let path = c.dir.path().join(file);
        let build = c
            .cmd()
            .args([
                "build",
                "src/main.shiki",
                "--pipeline=core",
                "--target",
                target,
                "-o",
            ])
            .arg(&path)
            .output()
            .unwrap();
        assert!(build.status.success(), "{target}: {}", text(&build.stderr));
        let run = if target == "native" {
            Command::new(path).output().unwrap()
        } else {
            if Command::new("wasmtime").arg("--version").output().is_err() {
                eprintln!("Skipping WASI execution because wasmtime is unavailable");
                continue;
            }
            Command::new("wasmtime").arg(path).output().unwrap()
        };
        assert!(run.status.success(), "{target}: {}", text(&run.stderr));
        assert_eq!(text(&run.stdout), expected, "{target}");
    }
}

#[test]
fn cbor_external_impl_and_incremental_template_edit() {
    let Some(c) = cbor_package() else { return };
    let check = |flags: &[&str]| {
        c.cmd()
            .env("SHIKI_CACHE_TRACE", "1")
            .args(["check", "src/main.shiki", "--format=json"])
            .args(flags)
            .output()
            .unwrap()
    };
    let cold = check(&[]);
    assert!(cold.status.success(), "{}", text(&cold.stderr));
    let hot = check(&[]);
    let trace = text(&hot.stderr);
    assert!(
        hot.status.success()
            && (trace.contains("hit module @ ") || trace.contains("hit graph check")),
        "{trace}"
    );
    let show = c
        .cmd()
        .args(["show", "Packet", "--impls", "--json"])
        .output()
        .unwrap();
    assert!(show.status.success(), "{show:?}");
    let doc: serde_json::Value = serde_json::from_slice(&show.stdout).unwrap();
    assert!(
        doc["impls"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["target"] == "main.Packet"
                && row["trait"] == "wire.CborCodec"
                && row["origin"] == "external-derive"),
        "{doc}"
    );
    // A new literal default changes generated code without changing any signature.
    let default_edit = CBOR.replace(
        r#"field rename: String = """#,
        r#"field rename: String = "z""#,
    );
    c.write("wire/src/lib.shiki", &default_edit);
    let defaults = check(&[]);
    let trace = text(&defaults.stderr);
    assert!(
        defaults.status.success() && trace.contains("miss module @ "),
        "{trace}"
    );
    assert!(check(&["--no-cache"]).status.success());

    // Edit only the template body. The previously checked consumer now
    // has a type error. Both routes must identify the same application.
    c.write(
        "wire/src/lib.shiki",
        &default_edit.replace("encode(f.get(self))?", "false"),
    );
    let edited = check(&[]);
    let uncached = check(&["--no-cache"]);
    for out in [&edited, &uncached] {
        let log = text(&out.stderr);
        assert!(
            !out.status.success()
                && log.contains("expected Array[Int]")
                && log.contains("main.shiki"),
            "{log}"
        );
    }
    let log = text(&edited.stderr);
    assert_eq!(log.lines().last().unwrap(), text(&uncached.stderr).trim());
    assert!(log.contains("miss module @ "), "{}", text(&edited.stderr));
}

#[test]
fn cbor_member_errors_point_to_the_bad_token() {
    let Some(c) = cbor_package() else { return };
    c.write(
        "wire/src/lib.shiki",
        &CBOR.replace("field rename:", "field skip: Bool = false, field rename:"),
    );
    for (decl, token, message) in [
        (
            "struct S { @attr(CborCodec, rename = 12) x: Int }",
            "12",
            "expected String",
        ),
        (
            "struct S { @attr(CborCodec, rename = \"x\", rename = \"y\") x: Int }",
            "rename",
            "duplicate derive attribute key",
        ),
        (
            "enum S { @attr(CborCodec, rename = \"x\") @attr(CborCodec, rename = \"y\") A }",
            "rename",
            "duplicate derive attribute key",
        ),
        (
            "enum S { A { @attr(CborCodec, typo = true) x: Int } }",
            "typo",
            "unknown derive attribute key",
        ),
        (
            "enum S { @attr(CborCodec, skip = true) A }",
            "skip",
            "not allowed on a variant",
        ),
        (
            "struct S { @attr(CborCodec, rename = \"x\") invariant true }",
            "attr",
            "must precede a field or variant",
        ),
        (
            "struct S { @attr(CborCodec, rename = \"x\") }",
            "attr",
            "must precede a field or variant",
        ),
        (
            "struct S { @attr(Other, rename = \"x\") x: Int }",
            "Other",
            "matching template",
        ),
    ] {
        let src =
            format!("import wire.{{CborCodec}}\n@derive(CborCodec)\n{decl}\nfn main() {{}}\n");
        c.write("src/main.shiki", &src);
        let out = c
            .cmd()
            .args(["check", "src/main.shiki", "--format=json"])
            .output()
            .unwrap();
        assert!(!out.status.success(), "{decl}");
        let diag: serde_json::Value =
            serde_json::from_slice(&out.stderr).unwrap_or_else(|e| panic!("{e}: {out:?}"));
        assert!(diag.to_string().contains(message), "{diag}");
        let start = src.rfind(token).unwrap();
        assert_eq!(diag["span"]["startByte"], start, "{diag}");
        assert_eq!(diag["span"]["endByte"], start + token.len(), "{diag}");
    }
}

#[test]
fn typed_options_are_scoped_and_defaults_are_literals() {
    let Some(c) = Case::new() else { return };
    c.write(
        "score.shiki",
        r#"module score
pub trait Score { fn score(self: Self) -> Int }
pub derive Score for T attributes(field weight: Int = -1, field active: Bool = true) {
  fn score(self: T) -> Int {
    let mut sum = 0
    comptime for f in T.fields {
      if f.attr.active { sum += f.get(self) * f.attr.weight }
    }
    sum
  }
}
"#,
    );
    c.check_targets(
        r#"import score as s
trait Title { fn title(self: Self) -> String }
derive Title for T attributes(field weight: String = "") {
  fn title(self: T) -> String {
    let mut text = ""
    comptime for f in T.fields { text += f.attr.weight }
    text
  }
}
@derive(s.Score, Title)
struct Data {
  @attr(s.Score, weight = 3) @attr(Title, weight = "a\u{21}") x: Int,
  @attr(s.Score, active = false) y: Int,
  z: Int,
}
fn main() effects { Console } {
  let d = Data { x: 5, y: 9, z: 2 }
  println(d.score())
  println(d.title())
}
"#,
        "13\na!\n",
        false,
    );
    for (schema, message) in [
        ("field k: Int = true", "expected Int"),
        (
            "field k: Bool = false, field k: Bool = true",
            "duplicate derive attribute key",
        ),
        (
            "field k: String = make()",
            "expected a String, Int or Bool literal",
        ),
        ("target k: Int = 0", "expected field or variant"),
    ] {
        c.rejects(
            &format!("trait Tag {{}}\nderive Tag for T attributes({schema}) {{}}\nfn main() {{}}"),
            &[message],
        );
    }
}

#[test]
fn matched_fields_can_rebuild_generic_variants() {
    let Some(c) = Case::new() else { return };
    c.check_targets(
        r#"trait CopyTag { fn copy_tag(self: Self) -> Self }
derive CopyTag for T {
  fn copy_tag(self: T) -> T {
    match_variants(self, comptime for v in T.variants {
      construct(comptime for f in v.fields { f.value })
    })
  }
}
@derive(Eq, CopyTag)
enum Tag[A] { Done, Part(A, Int), Named { item: A } }
fn main() effects { Console } {
  let values: Array[Tag[String]] = [Done, Part("a", 2), Named { item: "b" }]
  for x in values { println(x.copy_tag() == x) }
}
"#,
        "true\ntrue\ntrue\n",
        false,
    );
    c.rejects(
        r#"trait Bad { fn n(self: Self) -> Int }
derive Bad for T {
  fn n(self: T) -> Int {
    comptime for v in T.variants { comptime for f in v.fields { let x = f.value } }
    0
  }
}
@derive(Bad) enum Tag { Part(Int) }
fn main() {}
"#,
        &[
            "requires a field of a matched variant",
            "in derive template",
        ],
    );
}

#[test]
fn nested_variant_matches_keep_outer_bindings_and_share_the_budget() {
    let Some(c) = Case::new() else { return };
    let template = r#"trait Sum { fn sum(self: Self, other: Self) -> Int }
derive Sum for T {
  fn sum(self: T, other: T) -> Int {
    match_variants(self, comptime for a in T.variants {
      match_variants(other, comptime for b in T.variants {
        let mut total = 0
        comptime for x in a.fields { total += x.value }
        comptime for y in b.fields { total += y.value }
        total
      })
    })
  }
}
"#;
    c.check_targets(
        &format!(
            r#"{template}
@derive(Sum) enum Item {{ One(Int), Named {{ n: Int }} }}
fn main() effects {{ Console }} {{
  println(One(2).sum(One(3)))
  println(Named {{ n: 4 }}.sum(One(3)))
}}
"#
        ),
        "5\n7\n",
        false,
    );
    let variants = (0..40)
        .map(|i| format!("V{i}(Int)"))
        .collect::<Vec<_>>()
        .join(", ");
    c.rejects(
        &format!("{template}@derive(Sum) enum Item {{ {variants} }}\nfn main() {{}}"),
        &["derive expansion budget exceeded", "in derive template"],
    );
}

#[test]
fn declared_by_shape_helper_takes_precedence() {
    let Some(c) = Case::new() else { return };
    c.write(
        "math.shiki",
        r#"module math
pub trait Total { fn total(self: Self) -> Int }
fn by_shape(a: Int, b: Int) -> Int { a + b }
pub derive Total for T { fn total(self: T) -> Int { by_shape(2, 3) } }
"#,
    );
    c.check_targets(
        r#"import math.{Total}
fn by_shape(a: Int, b: Int) -> Int { 42 }
@derive(Total) struct S {}
fn main() effects { Console } { println(S {}.total()) }
"#,
        "5\n",
        false,
    );
}

#[test]
fn cbor_prelude_named_variants_in_same_and_external_modules() {
    let Some(c) = cbor_package() else { return };
    let body = r#"@derive(Eq, Ord, Default, CborCodec)
enum Choice { None, Some(Int) }
@derive(Eq, CborCodec)
enum Status { Ok(Int), Err(Int) }
fn main() effects { Console } {
  let a = Choice.None
  let b = Choice.Some(9)
  assert Choice.default() == a
  assert a.cmp(b) < 0
  assert b.cmp(Choice.Some(8)) > 0
  for x in [a, b] { assert decode[Choice](encode(x).unwrap()).unwrap() == x }
  for y in [Status.Ok(1), Status.Err(2)] { assert decode[Status](encode(y).unwrap()).unwrap() == y }
  println(decode[Choice]([161, 97, 63, 160]).unwrap_err())
}
"#;
    for header in [
        "import wire.{CborCodec, encode, decode}\n",
        CBOR.trim_start_matches("module lib"),
    ] {
        c.write("src/main.shiki", &format!("{header}\n{body}"));
        let out = c.cmd().args(["run", "src/main.shiki"]).output().unwrap();
        assert!(out.status.success(), "{}", text(&out.stderr));
        assert_eq!(text(&out.stdout), "unknown tag\n");
    }
}

#[test]
fn cbor_generic_statics_shared_tags_and_qualified_attributes() {
    let Some(c) = cbor_package() else { return };
    c.write(
        "src/main.shiki",
        r#"import wire as w
@derive(Eq, w.CborCodec)
struct Boxed[A] { @attr(w.CborCodec, rename = "x") value: A }
@derive(Eq, w.CborCodec)
enum Item[A] { Empty, Part(A) }
@derive(Eq, w.CborCodec)
enum Other { Empty, Part(Int) }
@derive(Eq, w.CborCodec)
struct Blank {}
fn main() effects { Console } {
  let b = Boxed { value: 7 }
  let i = Item.Part(9)
  let o = Other.Part(2)
  assert w.encode(b).unwrap() == [161, 97, 120, 7]
  assert w.encode(i).unwrap() == [161, 100, 80, 97, 114, 116, 161, 97, 48, 9]
  assert Boxed[Int].from_cbor(w.encode(b).unwrap()).unwrap() == b
  assert Item[Int].from_cbor(w.encode(i).unwrap()).unwrap() == i
  assert Other.from_cbor(w.encode(o).unwrap()).unwrap() == o
  assert w.encode(Blank {}).unwrap() == [160]
  assert Blank.from_cbor([160]).unwrap() == Blank {}
}
"#,
    );
    let out = c.cmd().args(["run", "src/main.shiki"]).output().unwrap();
    assert!(out.status.success(), "{}", text(&out.stderr));
}

#[test]
fn cbor_rejects_ambiguous_wire_names_in_both_directions() {
    let Some(c) = cbor_package() else { return };
    c.write(
        "src/main.shiki",
        r#"import wire.{CborCodec, encode, decode}
@derive(CborCodec)
struct Pair { x: Int, @attr(CborCodec, rename = "x") y: Int }
@derive(CborCodec)
enum E { A, @attr(CborCodec, rename = "A") B }
fn main() effects { Console } {
  println(encode(Pair { x: 1, y: 2 }).unwrap_err())
  println(decode[Pair]([161, 97, 120, 1]).unwrap_err())
  println(encode(A).unwrap_err())
  println(decode[E]([161, 97, 65, 160]).unwrap_err())
}
"#,
    );
    let out = c.cmd().args(["run", "src/main.shiki"]).output().unwrap();
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert_eq!(
        text(&out.stdout),
        "duplicate key x\nduplicate key x\nduplicate key A\nduplicate key A\n"
    );
}

#[test]
fn cbor_rejects_attributes_outside_derived_members() {
    let Some(c) = cbor_package() else { return };
    for (decl, token) in [
        ("@attr(CborCodec, rename = \"x\") struct S {}", "attr"),
        ("@attr(CborCodec, rename = \"x\") fn bad() {}", "attr"),
        (
            "@derive(CborCodec) enum E { A(@attr(CborCodec, rename = \"x\") Int) }",
            "@",
        ),
        (
            "struct S { @attr(CborCodec, rename = \"x\") n: Int }",
            "CborCodec",
        ),
    ] {
        let src = format!("import wire.{{CborCodec}}\n{decl}\nfn main() {{}}\n");
        c.write("src/main.shiki", &src);
        let out = c
            .cmd()
            .args(["check", "src/main.shiki", "--format=json"])
            .output()
            .unwrap();
        assert!(!out.status.success(), "{decl}");
        let diag: serde_json::Value = serde_json::from_slice(&out.stderr).unwrap();
        let start = src.rfind(token).unwrap();
        assert_eq!(diag["code"], "SHK-P001", "{diag}");
        assert_eq!(diag["span"]["startByte"], start, "{diag}");
        assert_eq!(diag["span"]["endByte"], start + token.len(), "{diag}");
    }
}
