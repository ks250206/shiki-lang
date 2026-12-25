//! Phase 17.2d structural closed `dyn Generic[Int]` (ADR 0395, #724):
//! - objects of generic traits from any module, next to bounds of the same trait
//! - upcasts to generic and plain supertraits, and Send/Sync markers
//! - the bounds of trait parameters, object safety and closed arguments
//! - an unchanged Core IR: each instance is a trait ID of its own
//! - fail-closed `requires_stage2` routing of these forms
//!
//! Without a Stage 2 only the Stage 0 guidance is tested. The others need
//! `SHIKI_TEST_STAGE2` or an embedded Stage 2 (`SHIKI_STAGE2_DIR`).
#![cfg(not(target_family = "wasm"))]

use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

const TRACE: &str = "trace.jsonl";

fn stage2_bin() -> Option<Option<PathBuf>> {
    if cfg!(shiki_embedded_stage2) {
        Some(None)
    } else {
        std::env::var_os("SHIKI_TEST_STAGE2")
            .or_else(|| std::env::var_os("SHIKI_STAGE2_BIN"))
            .map(|s| Some(fs::canonicalize(s).expect("Stage 2 binary path")))
    }
}

fn shiki(dir: &Path, stage2: Option<&Path>) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_shiki"));
    cmd.current_dir(dir)
        .env("SHIKI_CACHE_DIR", dir.join("cache"))
        .env("SHIKI_PIPELINE_TRACE", dir.join(TRACE));
    for name in [
        "SHIKI_NO_CACHE",
        "SHIKI_FRONTEND",
        "SHIKI_PIPELINE",
        "SHIKI_STAGE2_BIN",
        "SHIKI_STAGE2_HANDOFF",
        "SHIKI_TEST_FORCE_LEGACY_FALLBACK",
    ] {
        cmd.env_remove(name);
    }
    if let Some(bin) = stage2 {
        cmd.env("SHIKI_STAGE2_BIN", bin);
    }
    cmd
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

struct Case {
    dir: tempfile::TempDir,
    stage: Option<PathBuf>,
}

impl Case {
    fn new() -> Option<Self> {
        let Some(stage) = stage2_bin() else {
            eprintln!("skipping (no Stage 2 binary)");
            return None;
        };
        let dir = tempfile::tempdir().unwrap();
        Some(Self { dir, stage })
    }

    fn run(&self, args: &[&str]) -> Output {
        shiki(self.dir.path(), self.stage.as_deref())
            .args(args)
            .output()
            .unwrap()
    }

    fn write(&self, file: &str, source: &str) {
        let path = self.dir.path().join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, source).unwrap();
    }

    /// Every target prints `expected` from Core. Nothing goes to Stage 0.
    fn prints(&self, name: &str, source: &str, expected: &str) {
        self.write("main.shiki", source);
        self.prints_file(name, "main.shiki", expected);
    }

    fn prints_file(&self, name: &str, file: &str, expected: &str) {
        let mut targets: Vec<&[&str]> = vec![
            &["run"],
            &["run", "--target", "native", "--pipeline", "core"],
            &["run", "--target", "wasm-gc"],
        ];
        if Command::new("node").arg("--version").output().is_ok() {
            targets.push(&["run", "--target", "js"]);
        } else {
            eprintln!("{name}: skipping JS Core (no node)");
        }
        for args in targets {
            let mut args = args.to_vec();
            args.push(file);
            let trace = self.dir.path().join(TRACE);
            let _ = fs::remove_file(&trace);
            let out = self.run(&args);
            assert!(
                out.status.success(),
                "{name} {args:?}: {}",
                text(&out.stderr)
            );
            assert_eq!(text(&out.stdout), expected, "{name} {args:?}");
            let routes = fs::read_to_string(&trace).unwrap();
            assert!(!routes.is_empty(), "{name} {args:?}: no route");
            for line in routes.lines() {
                let route: serde_json::Value = serde_json::from_str(line).unwrap();
                assert_eq!(route["actualRoute"], "core", "{name} {args:?}: {line}");
                assert!(route["reason"].is_null(), "{name} {args:?}: {line}");
                assert_ne!(route["frontend"], "stage0", "{name} {args:?}: {line}");
            }
        }
    }

    /// Checking and running both fail with each part of `expected`.
    fn rejects(&self, name: &str, source: &str, expected: &[&str]) {
        self.write("main.shiki", source);
        for command in ["check", "run"] {
            let out = self.run(&[command, "main.shiki"]);
            let stderr = text(&out.stderr);
            assert!(
                !out.status.success() && out.stdout.is_empty(),
                "{name} {command}: accepted, printed {}",
                text(&out.stdout)
            );
            for part in expected {
                assert!(
                    stderr.contains(part),
                    "{name} {command}: no {part:?} in {stderr}"
                );
            }
        }
    }
}

const LIB: &str = "module m
pub trait Base { fn name(self: Self) -> String }
pub trait Super[T] { fn sup(self: Self, x: T) -> T }
pub trait Conv[T]: Super[T] + Base {
  fn conv(self: Self, x: T) -> Option[T]
  fn both(self: Self, x: T) -> Array[T] { [self.sup(x), x] }
}
pub trait Holder[T: Eq] { fn holds(self: Self, x: T) -> Bool }
pub trait Mixed[T] { fn id[U](self: Self, x: U) -> U
 fn v(self: Self) -> T }
pub trait Copy[T] { fn copy(self: Self, x: T) -> Self }
pub trait Same[T] { fn same(self: Self, o: Self) -> Bool
 fn t(self: Self) -> T }
pub trait Source[T] { type Out
 fn get(self: Self, x: T) -> Self.Out }
pub trait Make[T] { fn make(x: T) -> Int }
pub struct No { pub v: Int }
pub fn hold[T: Eq, H: Holder[T]](h: H, x: T) -> Bool { h.holds(x) }
pub fn run(c: dyn Conv[Int], x: Int) -> Int { c.conv(x).unwrap_or(0) + c.both(x).len() }
";

const LOCAL: &str = "import m
struct S { k: Int }
impl m.Base for S { fn name(self: Self) -> String { \"S\" } }
impl m.Super[Int] for S { fn sup(self: Self, x: Int) -> Int { x + self.k } }
impl m.Conv[Int] for S { fn conv(self: Self, x: Int) -> Option[Int] { Some(x * self.k) } }
impl m.Super[String] for S { fn sup(self: Self, x: String) -> String { x + \"!\" } }
impl m.Conv[String] for S { fn conv(self: Self, x: String) -> Option[String] { None } }
impl m.Holder[Int] for S { fn holds(self: Self, x: Int) -> Bool { x == self.k } }
";

fn with(head: &str, rest: &str) -> String {
    format!("{head}{rest}")
}

fn imported() -> Option<Case> {
    let case = Case::new()?;
    case.write("m.shiki", LIB);
    Some(case)
}

#[test]
fn objects_of_an_imported_generic_trait_run_on_every_target() {
    let Some(case) = imported() else { return };
    let source = with(
        LOCAL,
        "type IntConv = dyn m.Conv[Int]
fn ask(h: dyn m.Holder[Int], x: Int) -> Bool { h.holds(x) }
fn near[T: Eq, H: m.Holder[T]](h: H, x: T) -> Bool { h.holds(x) }
fn main() effects { Console } {
  let s = S { k: 3 }
  let c: dyn m.Conv[Int] = s
  println(m.run(c, 5))
  let t: dyn m.Conv[String] = s
  println(t.both(\"a\"))
  println(t.conv(\"a\"))
  println([ask(s, 3), near(s, 4), m.hold(s, 3)])
  let xs: Array[IntConv] = [s, S { k: 10 }]
  for x in xs { println(x.both(1)) }
}
",
    );
    let expected = "17\n[\"a!\", \"a\"]\nNone\n[true, false, true]\n[4, 1]\n[11, 1]\n";
    case.prints("imported", &source, expected);
    // The second run reads the module tables of the first.
    case.prints("cached", &source, expected);

    let renamed = source
        .replace("dyn m.Holder[", "dyn Holder[")
        .replace(" m.", " lib.")
        .replace("(m.", "(lib.")
        .replace("import m\n", "import m as lib\nimport m.{Holder}\n");
    case.prints("alias and selected name", &renamed, expected);
}

/// ADR 0391 could not tell `dyn Holder[Int]` from the bound `H: Holder[T]`
/// in one module.
#[test]
fn an_object_and_a_bound_share_a_trait_in_one_module() {
    let Some(case) = Case::new() else { return };
    case.prints(
        "one module",
        "trait Holder[T: Eq] {
  fn item(self: Self) -> T
  fn holds(self: Self, x: T) -> Bool { self.item() == x }
}
struct S { v: Int }
impl Holder[Int] for S { fn item(self: Self) -> Int { self.v } }
impl Holder[String] for S { fn item(self: Self) -> String { \"s\" } }
fn object(h: dyn Holder[Int], x: Int) -> Bool { h.holds(x) }
fn bound[T: Eq, H: Holder[T]](h: H, x: T) -> Bool { h.holds(x) }
fn fixed[H: Holder[String]](h: H) -> String { h.item() }
fn main() effects { Console } {
  let s = S { v: 4 }
  let d: dyn Holder[Int] = s
  let e: dyn Holder[String] = s
  println([object(s, 4), object(d, 5), bound(s, 4), bound(d, 4), bound(e, \"t\")])
  println(fixed(s) + fixed(e))
}
",
        "[true, false, true, true, false]\nss\n",
    );
}

#[test]
fn objects_convert_to_their_supertraits() {
    let Some(case) = imported() else { return };
    case.prints(
        "imported",
        &with(
            LOCAL,
            "fn up(c: dyn m.Conv[Int]) -> dyn m.Super[Int] { c }
fn base(c: dyn m.Conv[Int]) -> dyn m.Base { c }
fn text(c: dyn m.Conv[String]) -> dyn m.Super[String] { c }
fn main() effects { Console } {
  let s = S { k: 3 }
  println(up(s).sup(1))
  println(base(s).name())
  println(text(s).sup(\"a\"))
}
",
        ),
        "4\nS\na!\n",
    );
    let family = "trait Named { fn name(self: Self) -> String }
trait Get[T] {
  fn get(self: Self) -> T
  fn twice(self: Self) -> Array[T] { [self.get(), self.get()] }
}
trait Mid[A, B]: Get[(A, B)] + Named { fn mid(self: Self, a: A) -> B }
trait Low[T]: Mid[T, Option[T]] {}
struct S { v: Int }
impl Named for S { fn name(self: Self) -> String { \"S\" } }
impl Get[(Int, Option[Int])] for S { fn get(self: Self) -> (Int, Option[Int]) { (self.v, None) } }
impl Mid[Int, Option[Int]] for S { fn mid(self: Self, a: Int) -> Option[Int] { Some(a + self.v) } }
impl Low[Int] for S {}
";
    case.prints(
        "arguments built from arguments",
        &with(
            family,
            "fn mid(x: dyn Low[Int]) -> dyn Mid[Int, Option[Int]] { x }
fn get(x: dyn Low[Int]) -> dyn Get[(Int, Option[Int])] { x }
fn named(x: dyn Mid[Int, Option[Int]]) -> dyn Named { x }
fn main() effects { Console } {
  let low: dyn Low[Int] = S { v: 7 }
  println(low.mid(1))
  println(low.twice())
  println(get(low).twice())
  println(mid(low).mid(2))
  println(named(mid(low)).name() + low.name())
}
",
        ),
        "Some(8)\n[(7, None), (7, None)]\n[(7, None), (7, None)]\nSome(9)\nSS\n",
    );
    for (name, body) in [
        (
            "other arguments",
            "fn f(x: dyn m.Conv[Int]) -> dyn m.Super[String] { x }",
        ),
        ("down", "fn f(x: dyn m.Super[Int]) -> dyn m.Conv[Int] { x }"),
        (
            "same trait",
            "fn f(x: dyn m.Super[Int]) -> dyn m.Super[String] { x }",
        ),
        (
            "inside an array",
            "fn f(x: Array[dyn m.Conv[Int]]) -> Array[dyn m.Super[Int]] { x }",
        ),
    ] {
        case.rejects(
            name,
            &format!("import m\n{body}\nfn main() {{}}\n"),
            &["SHK-T001", "expected"],
        );
    }
}

#[test]
fn two_instances_of_one_supertrait_stay_apart() {
    let Some(case) = Case::new() else { return };
    let head = "trait Get[T] {
  fn get(self: Self) -> T
  fn twice(self: Self) -> Array[T] { [self.get(), self.get()] }
}
trait Both: Get[Int] + Get[String] { fn both(self: Self) -> String { \"both\" } }
struct S { v: Int }
impl Get[Int] for S { fn get(self: Self) -> Int { self.v } }
impl Get[String] for S { fn get(self: Self) -> String { \"s\" }
 fn twice(self: Self) -> Array[String] { [\"o\"] } }
impl Both for S {}
";
    case.prints(
        "two instances",
        &with(
            head,
            "fn ints(d: dyn Both) -> dyn Get[Int] { d }
fn texts(d: dyn Both) -> dyn Get[String] { d }
fn main() effects { Console } {
  let d: dyn Both = S { v: 7 }
  println(d.both())
  println(ints(d).twice())
  println(texts(d).twice())
  println(Get[Int].get(d))
  println(Get[String].get(d))
}
",
        ),
        "both\n[7, 7]\n[\"o\"]\n7\ns\n",
    );
    case.rejects(
        "which one",
        &with(head, "fn f(d: dyn Both) -> Int { d.get() }\nfn main() {}\n"),
        &[
            "SHK-T007",
            "ambiguous method 'get' on dyn Both",
            "Get[Int].get(x) or Get[String].get(x)",
        ],
    );
}

#[test]
fn objects_hold_the_bounds_of_the_trait_parameters() {
    let Some(case) = imported() else { return };
    let owed = "No does not implement Eq, which m.Holder requires of its type parameter T";
    for (name, source, at) in [
        ("parameter", "fn f(h: dyn m.Holder[m.No]) {}", "2:13"),
        (
            "result",
            "fn f(h: Int) -> Option[dyn m.Holder[m.No]] { None }",
            "2:28",
        ),
        ("field", "struct B { h: Array[dyn m.Holder[m.No]] }", "2:25"),
        ("alias", "type H = dyn m.Holder[m.No]", "2:14"),
        (
            "local",
            "fn f() { let x: Option[dyn m.Holder[m.No]] = None }",
            "2:28",
        ),
    ] {
        case.rejects(
            name,
            &format!("import m\n{source}\nfn main() {{}}\n"),
            &["SHK-T007", owed, &format!("main.shiki:{at}")],
        );
    }
    case.rejects(
        "one module",
        "trait Holder[T: Eq] { fn holds(self: Self, x: T) -> Bool }
struct No { v: Int }
fn f(h: dyn Holder[No]) {}
fn main() {}
",
        &[
            "SHK-T007",
            "No does not implement Eq, which Holder requires",
        ],
    );
    case.rejects(
        "a supertrait of the object",
        "import m
trait Sub[T]: m.Holder[T] {}
fn f(h: dyn Sub[m.No]) {}
fn main() {}
",
        &["SHK-T007", owed],
    );
    case.rejects(
        "a type without the instance",
        &with(
            LOCAL,
            "fn main() { let h: dyn m.Holder[String] = S { k: 1 } }\n",
        ),
        &["SHK-T007", "S does not implement m.Holder[String]"],
    );
}

#[test]
fn markers_follow_an_instance() {
    let Some(case) = imported() else { return };
    case.prints(
        "markers",
        &with(
            LOCAL,
            "fn weak(d: dyn m.Conv[Int] + Send + Sync) -> dyn m.Super[Int] + Send { d }
fn main() effects { Console } {
  let d: dyn m.Conv[Int] + Send + Sync = S { k: 2 }
  println(weak(d).sup(3))
  let plain: dyn m.Super[Int] = weak(d)
  println(plain.sup(4))
  let sent: dyn m.Conv[Int] + Send = S { k: 5 }
  let base: dyn m.Base = sent
  println(base.name() + sent.sup(1).to_string())
}
",
        ),
        "5\n6\nS6\n",
    );
    let cell = "import m
struct C { c: Cell[Int] }
impl m.Super[Int] for C { fn sup(self: Self, x: Int) -> Int { x } }
";
    // The object itself may hold a Cell. JS Core has no `State` effect.
    case.write(
        "cell.shiki",
        &with(
            cell,
            "fn main() effects { State, Console } {
  let d: dyn m.Super[Int] = C { c: Cell.new(1) }
  println(d.sup(1))
}
",
        ),
    );
    let out = case.run(&["run", "cell.shiki"]);
    assert_eq!(text(&out.stdout), "1\n", "{}", text(&out.stderr));
    for markers in ["Send", "Send + Sync"] {
        case.rejects(
            markers,
            &with(
                cell,
                &format!(
                    "fn main() effects {{ State }} {{ let d: dyn m.Super[Int] + {markers} = C {{ c: Cell.new(1) }} }}\n"
                ),
            ),
            &["SHK-T007", "C does not implement Send"],
        );
    }
    for (from, to) in [
        ("m.Super[Int]", "m.Super[Int] + Send"),
        ("m.Super[Int] + Send", "m.Super[Int] + Sync"),
        ("m.Conv[Int]", "m.Super[Int] + Send"),
    ] {
        case.rejects(
            to,
            &format!("import m\nfn f(x: dyn {from}) -> dyn {to} {{ x }}\nfn main() {{}}\n"),
            &["SHK-T001", &format!("expected dyn {to}, found dyn {from}")],
        );
    }
}

#[test]
fn a_generic_trait_without_object_safety_has_no_object() {
    let Some(case) = imported() else { return };
    for (object, why) in [
        ("m.Mixed", "method 'id' is generic"),
        ("m.Copy", "method 'copy' returns Self"),
        (
            "m.Same",
            "method 'same' takes Self in a parameter other than self",
        ),
        ("m.Source", "it declares the associated type 'Out'"),
        ("m.Make", "'make' is an associated function without self"),
        (
            "Kid",
            "its supertrait m.Mixed cannot: method 'id' is generic",
        ),
    ] {
        case.rejects(
            object,
            &format!(
                "import m\ntrait Kid[T]: m.Mixed[T] {{}}\nfn f(x: dyn {object}[Int]) {{}}\nfn main() {{}}\n"
            ),
            &[
                "SHK-T007",
                &format!("trait '{object}' cannot be used as dyn {object}"),
                why,
                "main.shiki:3:13",
            ],
        );
    }
}

#[test]
fn an_object_type_is_closed_and_finite() {
    let Some(case) = imported() else { return };
    for (name, source, expected) in [
        (
            "a type parameter",
            "fn f[T](x: dyn m.Super[T]) {}",
            &["SHK-T007", "dyn m.Super[T] needs closed type arguments"][..],
        ),
        (
            "no arguments",
            "fn f(x: dyn m.Super) {}",
            &["SHK-T002", "takes 1 type argument, found 0"],
        ),
        (
            "too many arguments",
            "fn f(x: dyn m.Base[Int]) {}",
            &["SHK-T002", "takes 0 type arguments, found 1"],
        ),
        (
            "an unknown trait",
            "fn f(x: dyn m.Nope[Int]) {}",
            &["SHK-N001"],
        ),
        (
            "no trait",
            "struct Box[T] { v: T }\nfn f(x: dyn Box[Int]) {}",
            &["SHK-T007", "dyn requires a trait"],
        ),
    ] {
        case.rejects(
            name,
            &format!("import m\n{source}\nfn main() {{}}\n"),
            expected,
        );
    }
    // Like other instances, those of an object are made by the lowering.
    case.write(
        "main.shiki",
        "trait A[T] { fn a(self: Self, x: T) -> Int { 1 }
 fn n(self: Self) -> dyn A[Array[T]] }
fn f(x: dyn A[Int]) -> Int { x.a(1) }
fn main() {}
",
    );
    let out = case.run(&["run", "main.shiki"]);
    let stderr = text(&out.stderr);
    assert!(!out.status.success(), "accepted");
    for part in [
        "SHK-B001",
        "'A' need instances without end",
        "main.shiki:1:7",
    ] {
        assert!(stderr.contains(part), "{stderr}");
    }
}

#[test]
fn objects_compose_with_other_types() {
    let Some(case) = Case::new() else { return };
    case.prints(
        "several parameters and containers",
        r#"trait Fold[A, B] { fn step(self: Self, acc: A, x: B) -> A }
struct Add { by: Int }
struct Join { sep: String }
struct Reg {
  fs: Map[String, dyn Fold[Int, Int]]
  last: Option[dyn Fold[Array[String], (Int, String)]]
}
impl Fold[Int, Int] for Add { fn step(self: Self, acc: Int, x: Int) -> Int { acc + x + self.by } }
impl Fold[Array[String], (Int, String)] for Join {
  fn step(self: Self, acc: Array[String], x: (Int, String)) -> Array[String] { acc.push(x.0.to_string() + self.sep + x.1) }
}
fn all(f: dyn Fold[Int, Int], xs: Array[Int]) -> Int {
  let mut a = 0
  for x in xs { a = f.step(a, x) }
  a
}
fn main() effects { Console } {
  let r = Reg { fs: Map.new().insert("add", Add { by: 1 }), last: Some(Join { sep: ":" }) }
  println(all(r.fs.get("add").unwrap(), [1, 2, 3]))
  if let Some(j) = r.last { println(j.step(["z"], (1, "a"))) }
}
"#,
        "9\n[\"z\", \"1:a\"]\n",
    );
    case.prints(
        "generic impls and objects as arguments",
        "trait Get[T] { fn get(self: Self) -> T }
struct Box[T] { v: T }
struct Wrap { inner: dyn Get[Int] }
impl[T] Get[T] for Box[T] { fn get(self: Self) -> T { self.v } }
impl[T] Get[Array[T]] for (T, T) { fn get(self: Self) -> Array[T] { [self.0, self.1] } }
impl Get[dyn Get[Int]] for Wrap { fn get(self: Self) -> dyn Get[Int] { self.inner } }
fn pick[T, G: Get[T]](g: G) -> T { g.get() }
fn main() effects { Console } {
  let a: dyn Get[Int] = Box { v: 1 }
  let b: dyn Get[String] = Box { v: \"x\" }
  let c: dyn Get[Array[Int]] = (1, 2)
  let d: dyn Get[dyn Get[Int]] = Wrap { inner: a }
  let s: String = pick(b)
  println(s + b.get())
  println(c.get())
  println(d.get().get())
}
",
        "xx\n[1, 2]\n1\n",
    );
}

/// The Core IR, its verifier and every backend see an ordinary trait: the
/// declared traits keep their IDs and the instances follow them.
#[test]
fn an_instance_is_a_core_trait_without_arguments() {
    let Some(case) = Case::new() else { return };
    case.write(
        "main.shiki",
        "trait Get[T] { fn get(self: Self) -> T }
trait Plain { fn plain(self: Self) -> Int }
struct S {}
impl Get[Int] for S { fn get(self: Self) -> Int { 1 } }
impl Get[String] for S { fn get(self: Self) -> String { \"s\" } }
impl Plain for S { fn plain(self: Self) -> Int { 2 } }
fn main() effects { Console } {
  let p: dyn Plain = S {}
  let i: dyn Get[Int] = S {}
  let s: dyn Get[String] = S {}
  println(p.plain() + i.get())
  println(s.get())
}
",
    );
    let out = case.run(&["build", "main.shiki", "--emit", "core-json"]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    let bundle: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(bundle["abi"], 3);
    let names: Vec<_> = bundle["core"]["traits"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["Get", "Plain", "Get[Int]", "Get[String]"]);
}

/// `crates/shiki-interpreter/tests/guide.rs` runs the other examples on Stage 0.
#[test]
fn the_guide_example_prints_what_the_guide_says() {
    let Some(case) = Case::new() else { return };
    let docs = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/src/content/docs");
    for page in ["next/traits.md", "en/next/traits.md"] {
        let text = fs::read_to_string(docs.join(page)).unwrap();
        let (_, rest) = text
            .split_once("```text title=\"generic-objects.shiki\"\n")
            .unwrap_or_else(|| panic!("no example in {page}"));
        let mut blocks = rest.split("```");
        let source = blocks.next().unwrap();
        let output = blocks.nth(1).unwrap().split_once('\n').unwrap().1;
        case.prints(page, source, output);
    }
}

const FORMS: [(&str, &str, &str); 2] = [
    (
        "object.shiki",
        "generic trait object (dyn Generic[...])",
        "trait Get[T] { fn get(self: Self) -> T }
impl Get[Int] for Int { fn get(self: Self) -> Int { self } }
fn main() effects { Console } { let d: dyn Get[Int] = 1\n println(d.get()) }
",
    ),
    (
        "supertrait.shiki",
        "supertrait with type arguments",
        "trait Get[T] { fn get(self: Self) -> T }
trait Sub[T]: Get[T] {}
impl Get[Int] for Int { fn get(self: Self) -> Int { self } }
impl Sub[Int] for Int {}
fn main() effects { Console } { println(1.get()) }
",
    ),
];

#[test]
fn stage_0_alone_names_the_form_and_runs_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let mut files: Vec<(&str, &str)> = Vec::new();
    for (file, reason, source) in FORMS {
        fs::write(dir.path().join(file), source).unwrap();
        files.push((file, reason));
    }
    // The form can be in an imported file only, or name an imported trait.
    fs::write(
        dir.path().join("lib.shiki"),
        "module lib\npub trait Get[T] { fn get(self: Self) -> T }\n",
    )
    .unwrap();
    fs::write(
        dir.path().join("middle.shiki"),
        "module middle\nimport lib\npub fn of(x: dyn lib.Get[Int]) -> Int { x.get() }\n",
    )
    .unwrap();
    fs::write(
        dir.path().join("imports.shiki"),
        "import middle\nfn main() {}\n",
    )
    .unwrap();
    files.push(("imports.shiki", FORMS[0].1));
    for (file, reason) in files {
        for command in ["check", "run"] {
            let out = shiki(dir.path(), None)
                .env("SHIKI_FRONTEND", "stage0")
                .args([command, file])
                .output()
                .unwrap();
            let stderr = text(&out.stderr);
            assert!(
                !out.status.success() && out.stdout.is_empty(),
                "{command} {file}"
            );
            for part in ["SHK-B002", "distributed Shiki CLI", reason] {
                assert!(stderr.contains(part), "{command} {file}: {stderr}");
            }
        }
    }
    // A plain object stays with Stage 0.
    fs::write(
        dir.path().join("ordinary.shiki"),
        "trait Base { fn name(self: Self) -> String }
trait Get: Base { fn get(self: Self) -> Int }
impl Base for Int { fn name(self: Self) -> String { \"int\" } }
impl Get for Int { fn get(self: Self) -> Int { self } }
fn main() effects { Console } { let d: dyn Get = 4\n println(d.name() + d.get().to_string()) }
",
    )
    .unwrap();
    let out = shiki(dir.path(), None)
        .env("SHIKI_FRONTEND", "stage0")
        .args(["run", "ordinary.shiki"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert_eq!(text(&out.stdout), "int4\n");
}

#[test]
fn stage_2_forms_never_fall_back() {
    let Some(case) = imported() else { return };
    for (file, reason, source) in FORMS {
        case.write(file, source);
        for args in [
            &["run", "--pipeline", "legacy"][..],
            &["run", "--target", "native", "--pipeline", "legacy"],
            &["lint"],
            &["doc"],
        ] {
            let mut args = args.to_vec();
            args.push(file);
            let out = case.run(&args);
            let stderr = text(&out.stderr);
            assert!(
                !out.status.success() && out.stdout.is_empty(),
                "{args:?}: {}",
                text(&out.stdout)
            );
            assert!(
                stderr.contains("SHK-B001") && stderr.contains(reason),
                "{args:?}: {stderr}"
            );
        }
    }
    // `shiki test` runs on Core.
    for (expected, passes) in [("3", true), ("4", false)] {
        case.write(
            "tested.shiki",
            &with(
                LOCAL,
                &format!(
                    "fn up(x: dyn m.Conv[Int]) -> dyn m.Super[Int] {{ x }}
@test
fn converts() {{ assert up(S {{ k: 1 }}).sup(2) == {expected} }}
"
                ),
            ),
        );
        let out = case.run(&["test", "tested.shiki"]);
        let shown = text(&out.stdout) + &text(&out.stderr);
        assert_eq!(out.status.success(), passes, "{shown}");
        assert_eq!(shown.contains("SHK-R003"), !passes, "{shown}");
    }
}
