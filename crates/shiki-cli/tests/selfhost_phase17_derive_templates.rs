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
fn code(t: Token) -> String { t.x.to_string() }
pub derive Label for T {
  fn label(self: T) -> String {
    let t: Token = token()
    code(t) + T.name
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
        "7S\n",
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
    case.write(
        "labels.shiki",
        r#"module labels
pub trait Label { fn label(self: Self) -> String }
pub derive Label for T: Display {
  fn label(self: T) -> String { format("{}!", T.name) }
}
"#,
    );
    case.prints(
        r#"import labels.{Label}
trait Display { fn local(self: Self) -> Int }
fn format(x: Int) -> Int { x }
@derive(Label)
struct Box[A] { x: A }
fn main() effects { Console } { println(Box { x: 2 }.label()) }
"#,
        "Box!\n",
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
