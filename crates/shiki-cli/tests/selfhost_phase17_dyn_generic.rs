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

const NOT_JS: [&[&str]; 3] = [
    &["run"],
    &["run", "--target", "native", "--pipeline", "core"],
    &["run", "--target", "wasm-gc"],
];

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
        let mut targets = NOT_JS.to_vec();
        if Command::new("node").arg("--version").output().is_ok() {
            targets.push(&["run", "--target", "js"]);
        } else {
            eprintln!("{name}: skipping JS Core (no node)");
        }
        self.prints_on(name, file, expected, &targets);
    }

    fn prints_on(&self, name: &str, file: &str, expected: &str, targets: &[&[&str]]) {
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

/// ADR 0393 could not tell `dyn Holder[Int]` from the bound `H: Holder[T]`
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

#[test]
fn an_alias_that_contains_itself_is_rejected() {
    let Some(case) = Case::new() else { return };
    let get = "trait Get[T] { fn get(self: Self) -> T }\n";
    for (name, aliases) in [
        ("tuple", "type Loop = dyn Get[(Int, Loop)]"),
        (
            "mutual",
            "type A = dyn Get[(Int, B)]\ntype B = Option[(A, Int)]",
        ),
        ("function", "type F = dyn Get[fn((Int, F)) -> Int]"),
        ("no object", "type P = (Int, P)"),
    ] {
        case.rejects(
            name,
            &format!("{get}{aliases}\nfn main() {{}}\n"),
            &["SHK-T002", "cyclic or deeply nested type alias"],
        );
    }
    // One alias may occur many times.
    case.prints(
        "shared alias",
        &format!(
            "{get}type Pair[T] = (T, T)
type Deep = dyn Get[Pair[Pair[Int]]]
struct S {{}}
impl Get[((Int, Int), (Int, Int))] for S {{ fn get(self: Self) -> Pair[Pair[Int]] {{ ((1, 2), (3, 4)) }} }}
fn main() effects {{ Console }} {{ let d: Deep = S {{}}\n println(d.get()) }}
"
        ),
        "((1, 2), (3, 4))\n",
    );
}

#[test]
fn supertraits_without_end_are_rejected() {
    let Some(case) = Case::new() else { return };
    let own = "is its own supertrait with other type arguments";
    let chain: String = (1..=12)
        .map(|i| format!("trait A{i}[T]: A{}[(T, T, T, T)] {{}}\n", i - 1))
        .collect();
    let wide: String = (0..300)
        .map(|i| format!("trait W{i}: Get[W{i}S] {{}}\nstruct W{i}S {{}}\n"))
        .collect();
    let all: Vec<String> = (0..300).map(|i| format!("W{i}")).collect();
    for (name, traits, bound, expected) in [
        (
            "direct",
            "trait Bad[T]: Bad[(T, T)] {}".to_owned(),
            "Bad[Int]",
            format!("trait 'Bad' {own}"),
        ),
        (
            "mutual",
            "trait P[T]: Q[(T, T)] {}\ntrait Q[T]: P[(T, T)] {}".to_owned(),
            "P[Int]",
            format!("trait 'P' {own}"),
        ),
        // The first trait only reaches the cycle.
        (
            "through another trait",
            "trait R: P[Int] {}\ntrait P[T]: P[Array[T]] {}".to_owned(),
            "R",
            format!("trait 'P' {own}"),
        ),
        (
            "ever larger arguments",
            format!("trait A0[T] {{}}\n{chain}"),
            "A12[Int]",
            "the supertraits of trait 'A4' exceed the limit of 256 instances".to_owned(),
        ),
        (
            "too many",
            format!(
                "trait Get[T] {{}}\n{wide}trait All: {} {{}}",
                all.join(" + ")
            ),
            "All",
            "the supertraits of trait 'All' exceed the limit of 256 instances".to_owned(),
        ),
    ] {
        case.rejects(
            name,
            &format!("{traits}\nfn f[X: {bound}](x: X) {{}}\nfn main() {{}}\n"),
            &["SHK-T007", &expected],
        );
    }
    // The parser expands no bound of an imported trait.
    case.write(
        "m.shiki",
        "module m\npub trait P[T]: Q[(T, T)] {}\npub trait Q[T]: P[(T, T)] {}\n",
    );
    case.rejects(
        "imported",
        "import m\nfn f(x: dyn m.P[Int]) {}\nfn main() {}\n",
        &["SHK-T007", &format!("trait 'P' {own}")],
    );
}

/// The supertraits of an object that takes no arguments can have some, and
/// can name further objects.
#[test]
fn a_plain_child_holds_the_bounds_of_its_generic_parents() {
    let Some(case) = Case::new() else { return };
    let head = "trait Holder[T: Eq] { fn item(self: Self) -> T }
trait Text[T: Codec] { fn text(self: Self) -> T }
trait Get[T] { fn get(self: Self) -> T }
struct No { v: Int }
";
    let eq = "No does not implement Eq, which Holder requires";
    let codec = "Set[Int] does not implement Codec, which Text requires";
    for (name, child, object, owed) in [
        ("Eq", "trait Child: Holder[No] {}", "Child", eq),
        ("Codec", "trait Child: Text[Set[Int]] {}", "Child", codec),
        (
            "grandchild",
            "trait Mid: Holder[No] {}\ntrait Child: Mid {}",
            "Child",
            eq,
        ),
        (
            "object in an argument",
            "trait Child: Get[Option[dyn Holder[No]]] {}",
            "Child",
            eq,
        ),
        (
            "object with a replaced parameter",
            "trait Child[T]: Get[dyn Holder[T]] {}",
            "Child[No]",
            eq,
        ),
    ] {
        case.rejects(
            name,
            &format!("{head}{child}\nfn f(x: dyn {object}) {{}}\nfn main() {{}}\n"),
            &["SHK-T007", owed],
        );
    }
    case.rejects(
        "objects without end",
        "trait Get[T] { fn get(self: Self) -> T }
trait P[T]: Get[dyn P[Option[T]]] {}
fn f(x: dyn P[Int]) {}
fn main() {}
",
        &["SHK-B001", "'P' need instances without end"],
    );
    case.prints(
        "bounds that hold",
        &with(
            head,
            "trait Child: Holder[Int] + Text[Array[Int]] {}
struct S {}
impl Holder[Int] for S { fn item(self: Self) -> Int { 4 } }
impl Text[Array[Int]] for S { fn text(self: Self) -> Array[Int] { [5] } }
impl Child for S {}
fn f(x: dyn Child) -> Int { x.item() + x.text()[0] }
fn main() effects { Console } { println(f(S {})) }
",
        ),
        "9\n",
    );
}

#[test]
fn an_object_names_nothing_that_its_user_chooses() {
    let Some(case) = Case::new() else { return };
    let head = "trait Get[T] { fn get(self: Self) -> T }
trait Source { type Item
 fn source(self: Self) -> Self.Item }
struct S {}
";
    let closed =
        "needs closed type arguments, and an associated type or open effect row is not one";
    let own = "method 'm' names an object with its own type parameter";
    for (name, source, expected) in [
        (
            "projection",
            "fn f[X: Source](x: dyn Get[Option[X.Item]]) {}",
            closed,
        ),
        (
            "projection in a field",
            "struct B[X: Source] { x: X\n get: Array[dyn Get[X.Item]] }",
            closed,
        ),
        (
            "projection of Self",
            "trait D { type Item\n fn m(self: Self) -> Option[dyn Get[Self.Item]] { None } }",
            closed,
        ),
        (
            "parameter of a method",
            "trait D[T] { fn m[U](self: Self, u: U, d: dyn Get[(T, U)]) -> Int }",
            own,
        ),
        (
            "parameter in a default body",
            "trait D[T] { fn m[U](self: Self, u: U) -> Int { let x: Option[dyn Get[U]] = None\n 1 } }
impl D[Int] for S {}",
            own,
        ),
        (
            "parameter in the default body of a plain trait",
            "trait D { fn m[U](self: Self, u: U) -> Int { let x: Option[dyn Get[U]] = None\n 1 } }",
            own,
        ),
    ] {
        case.rejects(
            name,
            &format!("{head}{source}\nfn main() {{}}\n"),
            &["SHK-T007", expected],
        );
    }
    // Each instance closes the parameters of the trait, and Self.
    case.prints(
        "parameters of the trait",
        &with(
            head,
            "trait D[T] { fn m(self: Self, x: T) -> Int { let d: Option[dyn Get[(Int, T)]] = None
 if d.is_none() { 1 } else { 2 } } }
impl D[Int] for S {}
fn main() effects { Console } { println(S {}.m(3)) }
",
        ),
        "1\n",
    );
    case.prints(
        "Self",
        &with(
            head,
            "trait D { fn m(self: Self) -> Int { let d: Option[dyn Get[Self]] = None
 if d.is_none() { 1 } else { 2 } } }
impl D for S {}
fn main() effects { Console } { println(S {}.m()) }
",
        ),
        "1\n",
    );
}

#[test]
fn the_case_of_an_import_alias_changes_nothing() {
    let Some(case) = Case::new() else { return };
    case.write(
        "m.shiki",
        "module m
pub trait Conv[T] { fn conv(self: Self, x: T) -> T }
pub struct Wrap[T] { pub v: T }
pub enum Light { On(Int), Off }
",
    );
    for alias in ["M", "k"] {
        case.prints(
            alias,
            &"import m as M
struct S {}
struct Field { d: Array[dyn M.Conv[M.Wrap[Int]]] }
impl M.Conv[M.Wrap[Int]] for S { fn conv(self: Self, x: M.Wrap[Int]) -> M.Wrap[Int] { M.Wrap { v: x.v + 1 } } }
fn f(d: dyn M.Conv[M.Wrap[Int]], w: M.Wrap[Int]) -> Int { d.conv(w).v }
fn g(x: Option[M.Light]) -> Int { match x { Some(M.On(n)) => n, Some(M.Light.Off) => 0, None => 9 } }
fn main() effects { Console } {
  let field = Field { d: [S {}] }
  println(f(field.d[0], M.Wrap { v: 2 }))
  println([g(Some(M.On(7))), g(Some(M.Light.Off)), g(None)])
}
"
            .replace("M.", &format!("{alias}."))
            .replace("as M", &format!("as {alias}")),
            "3\n[7, 0, 9]\n",
        );
        for (from, to) in [
            ("dyn M.Conv[M.Wrap[Int]]", "dyn M.Conv[M.Wrap[String]]"),
            ("M.Wrap[Int]", "M.Wrap[String]"),
        ] {
            case.rejects(
                to,
                &format!("import m as M\nfn wrong(x: {from}) -> {to} {{ x }}\nfn main() {{}}\n")
                    .replace("M.", &format!("{alias}."))
                    .replace("as M", &format!("as {alias}")),
                &["SHK-T001", "expected"],
            );
        }
    }
}

/// A type parameter that stands for an object becomes another object only in
/// an instance, after the source has been checked.
#[test]
fn a_bounded_parameter_that_is_an_object_converts() {
    let Some(case) = Case::new() else { return };
    case.prints(
        "erase",
        "trait Get[T] { fn get(self: Self) -> T }
trait Sub[T]: Get[T] {}
struct S { v: Int }
impl Get[Int] for S { fn get(self: Self) -> Int { self.v } }
impl Sub[Int] for S {}
fn erase[H: Get[Int]](x: H) -> dyn Get[Int] { x }
fn main() effects { Console } {
  let d: dyn Sub[Int] = S { v: 3 }
  println(erase(d).get())
  println(erase(S { v: 4 }).get())
  println(erase(erase(d)).get())
}
",
        "3\n4\n3\n",
    );
    case.prints(
        "several methods, instances and containers",
        "trait Named { fn name(self: Self) -> String }
trait Get[T] {
  fn get(self: Self) -> T
  fn put(self: Self, x: T) -> T
}
trait Sub[T]: Named + Get[T] + Get[String] {}
trait Low[T]: Sub[T] {}
struct S { v: Array[Int] }
struct Hold[H] { h: H }
impl Named for S { fn name(self: Self) -> String { \"S\" } }
impl Get[Array[Int]] for S {
  fn get(self: Self) -> Array[Int] { self.v }
  fn put(self: Self, x: Array[Int]) -> Array[Int] { self.v.concat(x) }
}
impl Get[String] for S {
  fn get(self: Self) -> String { \"s\" }
  fn put(self: Self, x: String) -> String { x + \"!\" }
}
impl Sub[Array[Int]] for S {}
impl Low[Array[Int]] for S {}
fn sub[H: Sub[Array[Int]]](x: H) -> dyn Sub[Array[Int]] { x }
fn numbers[H: Get[Array[Int]]](x: H) -> Option[dyn Get[Array[Int]]] { Some(x) }
fn texts[H: Get[String]](xs: Array[H]) -> Array[dyn Get[String]] { xs.iter().map(fn(x: H) -> dyn Get[String] { x }).collect() }
fn named[H: Named](x: Hold[H]) -> dyn Named { x.h }
fn main() effects { Console } {
  let d: dyn Low[Array[Int]] + Send + Sync = S { v: [1, 2] }
  println(numbers(d).unwrap().put([3]))
  println(numbers(sub(d)).unwrap().get())
  println(sub(d).name() + named(Hold { h: d }).name())
  for t in texts([d, S { v: [] }]) { println(t.put(t.get())) }
}
",
        "[1, 2, 3]\n[1, 2]\nSS\ns!\ns!\n",
    );
    case.prints(
        "plain traits next to a generic one",
        "trait Get { fn get(self: Self) -> Int }
trait Sub: Get {}
trait Other[T] { fn other(self: Self) -> T }
struct S { v: Int }
impl Get for S { fn get(self: Self) -> Int { self.v } }
impl Sub for S {}
impl Other[Int] for S { fn other(self: Self) -> Int { 1 } }
fn erase[H: Get](x: H) -> dyn Get { x }
fn main() effects { Console } {
  let d: dyn Sub = S { v: 3 }
  let o: dyn Other[Int] = S { v: 0 }
  println(erase(d).get() + o.other())
}
",
        "4\n",
    );
}

#[test]
fn a_conversion_keeps_the_effects_of_another_module() {
    let Some(case) = Case::new() else { return };
    case.write(
        "m.shiki",
        "module m
pub effect Ask() -> Int
pub trait Base[T] { fn ask(self: Self, x: T) -> T effects { Ask }
 fn with(self: Self, f: fn() -> T effects { Ask }) -> T effects { Ask, Console } }
pub trait Kid[T]: Base[T] {}
",
    );
    let head = "import m as lib
effect Ask() -> String
struct S {}
impl lib.Base[Int] for S {
  fn ask(self: Self, x: Int) -> Int effects { lib.Ask } { x + lib.Ask() }
  fn with(self: Self, f: fn() -> Int effects { lib.Ask }) -> Int effects { lib.Ask, Console } { println(\"with\")
 f() }
}
impl lib.Kid[Int] for S {}
fn both(d: dyn lib.Base[Int]) -> Int effects { lib.Ask, Console } { d.ask(1) + d.with(fn() effects { lib.Ask } { lib.Ask() }) }
";
    for (name, up) in [
        (
            "source",
            "fn up(x: dyn lib.Kid[Int]) -> dyn lib.Base[Int] { x }",
        ),
        (
            "instance",
            "fn up[H: lib.Base[Int]](x: H) -> dyn lib.Base[Int] { x }",
        ),
    ] {
        case.write(
            "main.shiki",
            &format!(
                "{head}{up}
fn main() effects {{ Console }} {{
  let d: dyn lib.Kid[Int] = S {{}}
  println(lib.Ask.handle(fn() effects {{ lib.Ask, Console }} {{ both(up(d)) }}, fn() -> Int {{ 41 }}))
}}
"
            ),
        );
        case.prints_on(name, "main.shiki", "with\n83\n", &NOT_JS);
        // JS Core has no methods with effects, whatever the trait.
        let out = case.run(&["run", "--target", "js", "main.shiki"]);
        assert!(!out.status.success(), "{name}: JS accepted");
        assert!(
            text(&out.stderr).contains("SHK-B001"),
            "{name}: {}",
            text(&out.stderr)
        );
    }
}

/// Core has no async method of an object (ADR 0352), so a conversion must not
/// turn one into a synchronous method.
#[test]
fn a_conversion_keeps_async_methods() {
    let Some(case) = Case::new() else { return };
    case.write(
        "m.shiki",
        "module m
pub trait Job[T] { async fn go(self: Self, x: T) -> T effects { Async } }
pub trait Kid[T]: Job[T] {}
",
    );
    let head = "import m
struct S {}
impl m.Job[Int] for S { async fn go(self: Self, x: Int) -> Int effects { Async } { x } }
impl m.Kid[Int] for S {}
";
    for (name, up) in [
        ("source", "fn up(x: dyn m.Kid[Int]) -> dyn m.Job[Int] { x }"),
        (
            "instance",
            "fn up[H: m.Job[Int]](x: H) -> dyn m.Job[Int] { x }",
        ),
    ] {
        case.write(
            "main.shiki",
            &format!(
                "{head}{up}
async fn main() effects {{ Console, Async }} {{
  let d: dyn m.Kid[Int] = S {{}}
  println(await up(d).go(4))
}}
"
            ),
        );
        let out = case.run(&["check", "main.shiki"]);
        assert!(out.status.success(), "{name}: {}", text(&out.stderr));
        for args in NOT_JS {
            let out = case.run(&[args, &["main.shiki"]].concat());
            let stderr = text(&out.stderr);
            assert!(!out.status.success(), "{name} {args:?}: accepted");
            assert!(
                stderr.contains("SHK-B001") && !stderr.contains("SHK-T007"),
                "{name} {args:?}: {stderr}"
            );
        }
    }
    // Stage 0 runs async methods of objects that are not generic.
    case.write(
        "main.shiki",
        "trait Job { async fn go(self: Self, x: Int) -> Int effects { Async } }
trait Kid: Job {}
struct S {}
impl Job for S { async fn go(self: Self, x: Int) -> Int effects { Async } { x } }
impl Kid for S {}
fn up(x: dyn Kid) -> dyn Job { x }
async fn main() effects { Console, Async } { println(await up(S {}).go(4)) }
",
    );
    let out = case.run(&["run", "main.shiki"]);
    assert_eq!(text(&out.stdout), "4\n", "{}", text(&out.stderr));
}

/// The parser lists the supertraits of a trait in the same file as bounds, and
/// the checker those of an imported one. Both must find two instances.
#[test]
fn an_inherited_instance_is_ambiguous_wherever_it_is_declared() {
    let Some(case) = Case::new() else { return };
    let traits = "trait Pick[T] { fn code(self: Self) -> Int }
trait Both: Pick[Int] + Pick[String] {}
trait Left: Pick[Int] {}
trait Right: Pick[String] {}
trait Again: Pick[Int] {}
";
    case.write(
        "m.shiki",
        &format!("module m\n{}", traits.replace("trait ", "pub trait ")),
    );
    for (head, at) in [(traits, ""), ("import m\n", "m.")] {
        for bounds in [
            format!("{at}Both"),
            format!("{at}Left + {at}Right"),
            format!("{at}Both + {at}Pick[Int]"),
        ] {
            case.rejects(
                &bounds,
                &format!(
                    "{head}fn read[X: {bounds}](x: X) -> Int {{ x.code() }}\nfn main() {{}}\n"
                ),
                &[
                    "SHK-T007",
                    "ambiguous method 'code' on X",
                    &format!("call it as {at}Pick[Int].code(x) or {at}Pick[String].code(x)"),
                ],
            );
        }
        case.prints(
            "named or single",
            &format!(
                "{head}struct S {{}}
impl {at}Pick[Int] for S {{ fn code(self: Self) -> Int {{ 1 }} }}
impl {at}Pick[String] for S {{ fn code(self: Self) -> Int {{ 2 }} }}
impl {at}Both for S {{}}
impl {at}Left for S {{}}
impl {at}Again for S {{}}
fn named[X: {at}Both](x: X) -> Int {{ {at}Pick[Int].code(x) * 10 + {at}Pick[String].code(x) }}
fn single[X: {at}Left + {at}Again](x: X) -> Int {{ x.code() }}
fn main() effects {{ Console }} {{ println([named(S {{}}), single(S {{}})]) }}
"
            ),
            "[12, 1]\n",
        );
    }
}

/// The module tables in the cache belong to one version of each module.
#[test]
fn a_change_of_an_imported_trait_or_object_invalidates_the_cache() {
    let Some(case) = Case::new() else { return };
    let library = "module m
pub trait Get[T] { fn get(self: Self) -> T }
pub trait Child: Get[No] {}
pub struct No { pub v: Int }
pub fn read(d: dyn Get[Int]) -> Int { d.get() }
";
    let main = "import m
struct S {}
impl m.Get[m.No] for S { fn get(self: Self) -> m.No { m.No { v: 1 } } }
impl m.Child for S {}
impl m.Get[Int] for S { fn get(self: Self) -> Int { 2 } }
fn child(d: dyn m.Child) -> Int { d.get().v }
fn main() effects { Console } { println(child(S {}) + m.read(S {})) }
";
    let bound = library.replace("Get[T] {", "Get[T: Eq] {");
    let argument = library.replace(
        "d: dyn Get[Int]) -> Int { d.get() }",
        "d: dyn Get[String]) -> Int { d.get().len() }",
    );
    for (changed, expected) in [
        (&bound, "No does not implement Eq"),
        (&argument, "S does not implement m.Get[String]"),
    ] {
        assert_ne!(changed, library);
        case.write("m.shiki", library);
        case.prints("before", main, "3\n");
        case.write("m.shiki", changed);
        case.rejects("after", main, &["SHK-T007", expected]);
    }
    case.write("m.shiki", library);
    case.prints("restored", main, "3\n");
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

/// Objects of generic traits (#724) over a type with a const parameter (#721)
/// that has several instances of one trait (#723), whose slots, calls and
/// function types carry generic effects and a group (#730).
#[test]
fn objects_compose_with_const_parameters_and_generic_effects() {
    let Some(case) = Case::new() else { return };
    case.prints(
        "composed",
        r#"trait Source[T] {
  fn next(self: Self) -> T effects { Cell[T] }
}

trait Named { fn name(self: Self) -> String }
trait Both[T]: Source[T] + Named {}

effect Cell[T] {
  fn read() -> T
  fn write(v: T)
}

effect Trace[T](v: T) -> Unit

effect group Io[T] = { Cell[T], Trace[String] }

struct Ring[const N: Nat] { step: Int }

fn size[const N: Nat](r: Ring[N]) -> Int { N * r.step }

impl[const N: Nat] Source[Int] for Ring[N] {
  fn next(self: Self) -> Int effects { Cell[Int] } {
    let v = Cell[Int].read() + N
    Cell[Int].write(v)
    v
  }
}

impl[const N: Nat] Source[String] for Ring[N] {
  fn next(self: Self) -> String effects { Cell[String] } {
    let v = Cell[String].read() + "." + N.to_string()
    Cell[String].write(v)
    v
  }
}

impl[const N: Nat] Named for Ring[N] { fn name(self: Self) -> String { "ring" + N.to_string() } }
impl[const N: Nat] Both[Int] for Ring[N] {}

fn pull(s: dyn Source[Int]) -> Int effects { Io[Int] } {
  Trace[String]("pull")
  s.next() * 100 + s.next()
}

fn hold(f: fn(dyn Source[Int]) -> Int effects { Io[Int] }, s: dyn Both[Int]) -> Int effects { Io[Int] } {
  Trace[String](s.name())
  let up: dyn Source[Int] = s
  f(up)
}

fn boxed[X: Source[T], T](s: X, like: Array[T]) -> Array[T] effects { Cell[T] } { [s.next(), s.next()] }

fn cells[T, R](start: T, body: fn() -> R effects { Cell[T] }) -> R {
  Cell[T].handle(body, { read: fn() { start }, write: fn(v: T) { () } })
}

fn traced(body: fn() -> Int effects { Io[Int] }) -> Int effects { Cell[Int], Console } {
  Trace[String].handle(body, fn(v: String) effects { Console } { println("trace " + v) })
}

fn main() effects { Console } {
  let r = Ring[3] { step: 2 }
  println(size(r))
  println(Cell[Int].handle(fn() effects { Cell[Int], Console } { traced(fn() effects { Io[Int] } { hold(pull, r) }) }, { read: fn() { 10 }, write: fn(v: Int) { () } }))
  println(cells("a", fn() effects { Cell[String] } { boxed(r, ["b"]) }))
  let five = Ring[5] { step: 1 }
  println(cells(1, fn() effects { Cell[Int] } { boxed(five, [1]) }))
}
"#,
        "6\ntrace ring3\ntrace pull\n1313\n[\"a.3\", \"a.3\"]\n[6, 6]\n",
    );
}
