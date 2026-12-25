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
        self.write("main.shiki", source);
        let mut targets: Vec<&[&str]> = vec![
            &["run"],
            &["run", "--target", "native", "--pipeline", "core"],
            &["run", "--target", "wasm-gc"],
        ];
        if Command::new("node").arg("--version").output().is_ok() {
            targets.push(&["run", "--target", "js"]);
        }
        for args in targets {
            let out = self.run(args);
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
    case.prints(source, expected);
    // Also force the Stage 2-only route for this otherwise portable source.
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
    for (expr, message) in [("T.size", "memory layout"), ("42", "expected String")] {
        let module = format!(
            "module labels\n\
             pub trait Label {{ fn label(self: Self) -> String }}\n\
             pub derive Label for T {{\n  fn label(self: T) -> String {{ {expr} }}\n}}\n"
        );
        case.write("labels.shiki", &module);
        case.rejects(
            USE,
            &[
                "main.shiki:2:9",
                "labels.shiki:4:",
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
