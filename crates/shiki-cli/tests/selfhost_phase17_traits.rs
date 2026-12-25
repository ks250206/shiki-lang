//! Phase 17.2c trait orthogonalization (ADR 0391, #723):
//! - F1: bounds on the type parameters of traits and of their methods
//! - F2: the impl that the checker selects is the one that every target runs
//! - F3: impls for certain type arguments (`impl Tag for Box[Int]`), coherence
//!   by unification without priorities, and the orphan rule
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

    /// Every target prints `expected`. Native builds use Core alone.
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
            let out = self.run(&args);
            assert!(
                out.status.success(),
                "{name} {args:?}: {}",
                text(&out.stderr)
            );
            assert_eq!(text(&out.stdout), expected, "{name} {args:?}");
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

const TYPES: &str = "trait Tag {
  fn tag(self: Self) -> String
  fn twice(self: Self) -> String { self.tag() + \"/\" + self.tag() }
}
struct Box[T] { v: T }
struct Pair[A, B] { a: A, b: B }
";

const BOUNDS: &str = "trait Clone { fn clone(self: Self) -> Self }
impl Clone for Int { fn clone(self: Self) -> Self { self + 100 } }
struct M { k: Int }
struct No { v: Int }
";

fn with(head: &str, rest: &str) -> String {
    format!("{head}{rest}")
}

#[test]
fn bounds_on_traits_and_methods_hold_in_bodies_and_at_calls() {
    let Some(case) = Case::new() else { return };
    case.prints(
        "f1",
        &with(
            BOUNDS,
            r#"trait Mapper {
  fn map[U: Clone](self: Self, x: U) -> U
  fn both[U: Clone + Eq](self: Self, x: U) -> Bool { self.map(x) == x.clone() }
}
impl Mapper for M { fn map[U: Clone](self: Self, x: U) -> U { x.clone() } }
trait Holder[T: Eq] {
  fn item(self: Self) -> T
  fn holds(self: Self, x: T) -> Bool { self.item() == x }
}
impl Holder[Int] for M { fn item(self: Self) -> Int { self.k } }
struct W[X] { x: X }
impl[X: Eq] Holder[X] for W[X] { fn item(self: Self) -> X { self.x } }
trait Conv[T] { fn conv(self: Self) -> T }
impl Conv[Int] for M { fn conv(self: Self) -> Int { self.k } }
impl Conv[String] for M { fn conv(self: Self) -> String { "m" } }
trait Reads[T] { fn read[U: Conv[T]](self: Self, u: U) -> T { u.conv() } }
impl Reads[Int] for No {}
impl Reads[String] for M {}
fn use_it[X: Mapper](m: X) -> Int { m.map(7) }
fn has[T: Eq, H: Holder[T]](h: H, x: T) -> Bool { h.holds(x) }
fn main() effects { Console } {
  let m = M { k: 3 }
  println(m.map(1).to_string())
  println(m.both(2).to_string())
  println(use_it(m).to_string())
  println(m.holds(3).to_string())
  println(W { x: "q" }.holds("r").to_string())
  println(has(m, 3).to_string())
  println(No { v: 1 }.read(m).to_string())
  println(m.read(m))
}
"#,
        ),
        "101\ntrue\n107\ntrue\nfalse\ntrue\n3\nm\n",
    );
    case.prints(
        "a trait object of a bounded trait",
        r#"trait Holder[T: Eq] {
  fn item(self: Self) -> T
  fn holds(self: Self, x: T) -> Bool { self.item() == x }
}
struct M { k: Int }
struct W[X] { x: X }
impl Holder[Int] for M { fn item(self: Self) -> Int { self.k } }
impl Holder[String] for M { fn item(self: Self) -> String { "m" } }
impl[X: Eq] Holder[X] for W[X] { fn item(self: Self) -> X { self.x } }
fn main() effects { Console } {
  let d: dyn Holder[Int] = M { k: 3 }
  println(d.holds(4).to_string() + d.item().to_string())
  println(W { x: "q" }.holds("q").to_string())
}
"#,
        "false3\ntrue\n",
    );
}

#[test]
fn bounds_reject_what_they_do_not_allow() {
    let Some(case) = Case::new() else { return };
    let mapper = "trait Mapper { fn map[U: Clone](self: Self, x: U) -> U { x.clone() } }
impl Mapper for M {}
";
    let holder = "trait Holder[T: Eq] { fn item(self: Self) -> T }\n";
    for (name, rest, expected) in [
        (
            "a default body needs a bound for each operation",
            "trait Same { fn same[U](self: Self, a: U, b: U) -> Bool { a == b }
 fn other[U: Clone](self: Self, a: U) -> Bool { a == a } }
fn main() {}
"
            .to_owned(),
            vec!["SHK-T001", "'equality' is not defined for U"],
        ),
        (
            "a bound does not provide other methods",
            "trait Other { fn m[U: Clone](self: Self, u: U) -> U { u.missing() } }\nfn main() {}\n"
                .to_owned(),
            vec!["no method 'missing' on U"],
        ),
        (
            "a direct call",
            format!("{mapper}fn main() {{ let _ = M {{ k: 1 }}.map(No {{ v: 1 }}) }}\n"),
            vec!["SHK-T007", "No does not implement Clone"],
        ),
        (
            "a call through a bound",
            format!(
                "{mapper}fn f[X: Mapper](x: X) {{ let _ = x.map(No {{ v: 1 }}) }}\nfn main() {{}}\n"
            ),
            vec!["SHK-T007", "No does not implement Clone"],
        ),
        (
            "a call with an open type parameter",
            format!(
                "{mapper}fn f[X: Mapper, V](x: X, v: V) {{ let _ = x.map(v) }}\nfn main() {{}}\n"
            ),
            vec!["SHK-T007", "V does not implement Clone"],
        ),
        (
            "an impl gives a type without the trait's bound",
            format!(
                "{holder}impl Holder[M] for No {{ fn item(self: Self) -> M {{ M {{ k: 1 }} }} }}\nfn main() {{}}\n"
            ),
            vec!["SHK-T007", "M does not implement Eq", "type parameter T"],
        ),
        (
            "a bound gives a type without the trait's bound",
            format!("{holder}fn f[X, H: Holder[X]](h: H) -> X {{ h.item() }}\nfn main() {{}}\n"),
            vec!["SHK-T007", "X does not implement Eq", "type parameter T"],
        ),
        (
            "an impl requires more than the trait",
            "trait Plain { fn m[U](self: Self, u: U) -> U }
impl Plain for M { fn m[U: Clone](self: Self, u: U) -> U { u.clone() } }
fn main() {}
"
            .to_owned(),
            vec!["SHK-T007", "must not require more than the trait"],
        ),
    ] {
        case.rejects(name, &with(BOUNDS, &rest), &expected);
    }
}

#[test]
fn an_impl_may_require_less_than_its_trait() {
    let Some(case) = Case::new() else { return };
    case.prints(
        "weaker",
        &with(
            BOUNDS,
            "trait Mapper { fn map[U: Clone](self: Self, x: U) -> U }
impl Mapper for M { fn map[U](self: Self, x: U) -> U { x } }
fn main() effects { Console } { println(M { k: 1 }.map(2).to_string()) }
",
        ),
        "2\n",
    );
    // Callers see the bound of the trait.
    case.rejects(
        "the bound of the trait",
        &with(
            BOUNDS,
            "trait Mapper { fn map[U: Clone](self: Self, x: U) -> U }
impl Mapper for M { fn map[U](self: Self, x: U) -> U { x } }
fn f[X: Mapper](x: X) { let _ = x.map(No { v: 1 }) }
fn main() {}
",
        ),
        &["No does not implement Clone"],
    );
}

#[test]
fn specialized_impls_dispatch_by_the_type_arguments() {
    let Some(case) = Case::new() else { return };
    case.prints(
        "f3",
        &with(
            TYPES,
            r#"impl Tag for Box[Int] { fn tag(self: Self) -> String { "int " + self.v.to_string() } }
impl Tag for Box[String] {
  fn tag(self: Self) -> String { "str " + self.v }
  fn twice(self: Self) -> String { "own " + self.v }
}
impl[T: Tag] Tag for Box[Box[T]] { fn tag(self: Self) -> String { "[" + self.v.v.tag() + "]" } }
impl[A] Tag for Pair[Int, A] { fn tag(self: Self) -> String { "first " + self.a.to_string() } }
impl Tag for Pair[String, Int] { fn tag(self: Self) -> String { "second " + self.b.to_string() } }
impl[A] Tag for Pair[Bool, Pair[A, A]] { fn tag(self: Self) -> String { "same" } }
impl Tag for Array[Int] { fn tag(self: Self) -> String { "ints " + self.len().to_string() } }
impl Tag for (Int, String) { fn tag(self: Self) -> String { "tuple " + self.1 } }
impl Display for Box[Int] { fn to_string(self: Self) -> String { "<" + self.v.to_string() + ">" } }
impl Display for Pair[Int, String] { fn to_string(self: Self) -> String { self.b } }
fn show[T: Tag](x: T) -> String { x.tag() + "|" + x.twice() }
fn all[T: Tag](xs: Array[T]) -> String { xs.iter().map(fn(x: T) { x.tag() }).collect().join(",") }
fn main() effects { Console } {
  println(Box { v: 1 }.tag())
  println(Box { v: "a" }.tag())
  println(show(Box { v: 2 }))
  println(show(Box { v: "b" }))
  println(show(Box { v: Box { v: Box { v: 3 } } }))
  println(Box { v: Box { v: [1, 2] } }.tag())
  println(show(Pair { a: 3, b: true }))
  println(show(Pair { a: "k", b: 4 }))
  println(Pair { a: true, b: Pair { a: 1, b: 2 } }.tag())
  println(show((5, "t")))
  println(Tag.tag(Box { v: 9 }))
  println(all([Box { v: 1 }, Box { v: 2 }]))
  let xs: Array[dyn Tag] = [Box { v: 5 }, Box { v: "z" }]
  for x in xs { println(x.twice()) }
  println(f"{Box { v: 8 }} {Pair { a: 1, b: "p" }}")
}
"#,
        ),
        "int 1\nstr a\nint 2|int 2/int 2\nstr b|own b\n[int 3]|[int 3]/[int 3]\n[ints 2]\nfirst 3|first 3/first 3\nsecond 4|second 4/second 4\nsame\ntuple t|tuple t/tuple t\nint 9\nint 1,int 2\nint 5/int 5\nown z\n<8> p\n",
    );
}

#[test]
fn one_type_can_implement_several_instances_of_a_trait() {
    let Some(case) = Case::new() else { return };
    case.prints(
        "conv",
        r#"struct Box[T] { v: T }
trait Conv[T] {
  fn conv(self: Self) -> T
  fn list(self: Self) -> Array[T] {
    let first = self.conv()
    [first, self.conv()]
  }
}
impl Conv[Int] for Box[Int] { fn conv(self: Self) -> Int { self.v } }
impl Conv[String] for Box[Int] { fn conv(self: Self) -> String { "s" } }
impl Conv[String] for Box[String] { fn conv(self: Self) -> String { self.v } }
trait Make { type Out
 fn make(n: Int) -> Self
 fn out(self: Self) -> Self.Out }
impl Make for Box[Int] { type Out = Int
 fn make(n: Int) -> Self { Box { v: n } }
 fn out(self: Self) -> Int { self.v } }
impl Make for Box[String] { type Out = String
 fn make(n: Int) -> Self { Box { v: "n" + n.to_string() } }
 fn out(self: Self) -> String { self.v } }
impl Add for Box[Int] { type Output = Box[Int]
 fn add(self: Self, o: Self) -> Self { Box { v: self.v + o.v } } }
impl From[Bool] for Box[Int] { fn from(b: Bool) -> Self { Box { v: if b { 1 } else { 0 } } } }
fn text[T: Conv[String]](x: T) -> String { x.conv() }
fn build[T: Make](n: Int) -> T { T.make(n) }
fn main() effects { Console } {
  let n: Int = Box { v: 5 }.conv()
  println(n.to_string())
  println(text(Box { v: 5 }) + text(Box { v: "z" }))
  let strings: Array[String] = Box { v: 6 }.list()
  let ints: Array[Int] = Box { v: 6 }.list()
  println(strings[1] + ints[1].to_string() + Box { v: "y" }.list()[0])
  println(Box[Int].make(1).out().to_string() + Box[String].make(2).out())
  let b: Box[String] = build(3)
  println(b.out())
  println((Box { v: 2 } + Box { v: 3 }).v.to_string())
  let f: Box[Int] = Box[Int].from(true)
  println(f.v.to_string())
}
"#,
        "5\nsz\ns6y\n1n2\nn3\n5\n1\n",
    );
}

/// A default body and a blanket impl know their type by the trait alone
/// (ADR 0160), whatever else the type declares.
#[test]
fn shared_bodies_never_call_an_inherent_method_of_the_same_name() {
    let Some(case) = Case::new() else { return };
    case.prints(
        "inherent",
        r#"struct Box[T] { v: T }
impl[T] Box[T] {
  fn item(self: Self) -> Int { 100 }
  fn tag(self: Self) -> String { "inherent" }
}
trait Bounded[T: Eq] { fn item(self: Self) -> T
  fn one(self: Self) -> Array[T] { let x: T = self.item(); [x] } }
trait Free[T] { fn item(self: Self) -> T
  fn two(self: Self) -> Array[T] { [self.item(), self.item()] } }
trait Tag { fn tag(self: Self) -> String }
trait Loud { fn loud(self: Self) -> String }
impl Bounded[Int] for Box[Int] { fn item(self: Self) -> Int { self.v } }
impl Free[Int] for Box[Int] { fn item(self: Self) -> Int { self.v + 1 } }
impl Tag for Box[Int] { fn tag(self: Self) -> String { "trait" } }
impl[T: Tag] Loud for T { fn loud(self: Self) -> String { self.tag() + "!" } }
fn main() effects { Console } {
  let b = Box { v: 1 }
  println(b.one()[0].to_string() + b.two()[1].to_string() + b.item().to_string())
  println(b.loud() + b.tag())
}
"#,
        "12100\ntrait!inherent\n",
    );
}

#[test]
fn a_type_without_a_matching_impl_is_rejected() {
    let Some(case) = Case::new() else { return };
    let head = with(
        TYPES,
        "impl Tag for Box[Int] { fn tag(self: Self) -> String { \"i\" } }\nfn show[T: Tag](x: T) -> String { x.tag() }\n",
    );
    for (name, rest, expected) in [
        (
            "method",
            "fn main() { let _ = Box { v: \"s\" }.tag() }\n",
            "no method 'tag' on Box[String]",
        ),
        (
            "bound",
            "fn main() { let _ = show(Box { v: \"s\" }) }\n",
            "Box[String] does not implement Tag",
        ),
        (
            "every instance",
            "fn f[T](x: Box[T]) -> String { show(x) }\nfn main() {}\n",
            "Box[T] does not implement Tag",
        ),
        (
            "trait object",
            "fn main() { let _: dyn Tag = Box { v: \"s\" } }\n",
            "Box[String] does not implement Tag",
        ),
        (
            "supertrait",
            "trait Sub: Tag { fn sub(self: Self) -> Int }
impl Sub for Box[String] { fn sub(self: Self) -> Int { 1 } }
fn main() {}
",
            "supertrait Tag",
        ),
    ] {
        case.rejects(name, &with(&head, rest), &["error[SHK-", expected]);
    }
}

#[test]
fn coherence_rejects_every_overlap() {
    let Some(case) = Case::new() else { return };
    let body = " { fn tag(self: Self) -> String { \"\" } }\n";
    for (name, first, second, expected) in [
        (
            "blanket parameter and argument",
            "impl[T] Tag for Box[T]",
            "impl Tag for Box[Int]",
            "no implementation takes priority",
        ),
        (
            "the order does not matter",
            "impl Tag for Box[Int]",
            "impl[T] Tag for Box[T]",
            "no implementation takes priority",
        ),
        (
            "bounds do not separate impls",
            "impl[T: Mark] Tag for Box[T]",
            "impl Tag for Box[Int]",
            "no implementation takes priority",
        ),
        (
            "duplicate",
            "impl Tag for Box[Int]",
            "impl Tag for Box[Int]",
            "duplicate trait implementation",
        ),
        (
            "partial patterns",
            "impl[A] Tag for Pair[A, Int]",
            "impl[B] Tag for Pair[String, B]",
            "no implementation takes priority",
        ),
        (
            "repeated parameters",
            "impl[A] Tag for Pair[A, A]",
            "impl Tag for Pair[Int, Int]",
            "no implementation takes priority",
        ),
        (
            "every type",
            "impl[T: Mark] Tag for T",
            "impl Tag for Box[Int]",
            "blanket impl",
        ),
    ] {
        let source = format!(
            "{TYPES}trait Mark {{ fn mark(self: Self) -> Int }}\n{first}{body}{second}{body}fn main() {{}}\n"
        );
        case.rejects(name, &source, &["SHK-T007", expected]);
    }
    // Patterns that no type meets twice live side by side.
    case.prints(
        "disjoint",
        &with(
            TYPES,
            "impl[A] Tag for Pair[A, Int] { fn tag(self: Self) -> String { \"1\" } }
impl[B] Tag for Pair[B, String] { fn tag(self: Self) -> String { \"2\" } }
fn main() effects { Console } { println(Pair { a: 1, b: 2 }.tag() + Pair { a: 1, b: \"\" }.tag()) }
",
        ),
        "12\n",
    );
}

const LIB: &str = "module lib
pub trait Tag { fn tag(self: Self) -> String
 fn loud(self: Self) -> String { self.tag() + \"!\" } }
pub trait Holder[T: Eq] { fn item(self: Self) -> T
 fn holds(self: Self, x: T) -> Bool { self.item() == x } }
pub trait Twice[T] { fn one(self: Self) -> T
 fn two(self: Self) -> Array[T] { [self.one(), self.one()] } }
pub struct Box[T] { pub v: T }
impl Tag for Box[Int] { fn tag(self: Self) -> String { \"int\" } }
";

#[test]
fn modules_share_specialized_impls_and_follow_the_orphan_rule() {
    let Some(case) = Case::new() else { return };
    case.write("lib.shiki", LIB);
    let head = "import lib\nimport lib.{Tag, Holder, Twice, Box}\nstruct Local { v: Int }\n";
    let source = with(
        head,
        r#"impl Tag for Box[Local] { fn tag(self: Self) -> String { "local" } }
impl Holder[Int] for Local { fn item(self: Self) -> Int { self.v } }
impl Twice[String] for Box[Local] { fn one(self: Self) -> String { "t" } }
fn show[T: Tag](x: T) -> String { x.loud() }
fn main() effects { Console } {
  println(show(Box { v: 1 }) + show(Box { v: Local { v: 1 } }))
  println(Local { v: 4 }.holds(4).to_string())
  println(Box { v: Local { v: 1 } }.two()[1])
}
"#,
    );
    case.prints("modules", &source, "int!local!\ntrue\nt\n");
    // The second run reads the module tables of the first (cache v3).
    case.prints("cached modules", &source, "int!local!\ntrue\nt\n");

    for (name, item, expected) in [
        (
            "a foreign trait for a foreign type",
            "impl Tag for Box[Bool] { fn tag(self: Self) -> String { \"\" } }",
            "orphan rule",
        ),
        (
            "a local type in the trait arguments is not enough",
            "impl Twice[Local] for Box[Bool] { fn one(self: Self) -> Local { Local { v: 1 } } }",
            "orphan rule",
        ),
        (
            "a duplicate in another module",
            "impl Tag for Box[Int] { fn tag(self: Self) -> String { \"\" } }",
            "SHK-T007",
        ),
    ] {
        case.rejects(
            name,
            &format!("{head}{item}\nfn main() {{}}\n"),
            &["SHK-T007", expected],
        );
    }
}

/// `crates/shiki-interpreter/tests/guide.rs` runs the other examples on Stage 0.
#[test]
fn guide_examples_print_what_the_guide_says() {
    let Some(case) = Case::new() else { return };
    let docs = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/src/content/docs");
    for page in ["next/traits.md", "en/next/traits.md"] {
        let page = fs::read_to_string(docs.join(page)).unwrap();
        for name in ["trait-bounds.shiki", "specialized-impls.shiki"] {
            let (_, rest) = page
                .split_once(&format!("```text title=\"{name}\"\n"))
                .unwrap_or_else(|| panic!("no {name}"));
            let mut blocks = rest.split("```");
            let source = blocks.next().unwrap();
            let output = blocks.nth(1).unwrap().split_once('\n').unwrap().1;
            case.prints(name, source, output);
        }
    }
}

const FORMS: [(&str, &str, &str); 3] = [
    (
        "specialized.shiki",
        "specialized trait impl",
        "trait Tag { fn tag(self: Self) -> String }
struct Box[T] { v: T }
impl Tag for Box[Int] { fn tag(self: Self) -> String { \"i\" } }
fn main() effects { Console } { println(Box { v: 1 }.tag()) }
",
    ),
    (
        "parameter.shiki",
        "bounded trait type parameter",
        "trait Holder[T: Eq] { fn item(self: Self) -> T }
impl Holder[Int] for Int { fn item(self: Self) -> Int { self } }
fn main() effects { Console } { println(1.item().to_string()) }
",
    ),
    (
        "method.shiki",
        "bounded trait method type parameter",
        "trait Id { fn id[U: Eq](self: Self, u: U) -> U { u } }
impl Id for Int {}
fn main() effects { Console } { println(1.id(1).to_string()) }
",
    ),
];

#[test]
fn stage_0_alone_names_the_form_and_runs_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let mut files: Vec<(String, &str)> = Vec::new();
    for (file, reason, source) in FORMS {
        fs::write(dir.path().join(file), source).unwrap();
        files.push((file.to_owned(), reason));
    }
    fs::write(dir.path().join("lib.shiki"), LIB).unwrap();
    fs::write(
        dir.path().join("imports.shiki"),
        "import lib\nfn main() {}\n",
    )
    .unwrap();
    files.push(("imports.shiki".to_owned(), "bounded trait type parameter"));
    for (file, reason) in files {
        for command in ["check", "run"] {
            let out = shiki(dir.path(), None)
                .env("SHIKI_FRONTEND", "stage0")
                .args([command, &file])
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
    // The same forms of Edition 2026 stay with Stage 0.
    fs::write(
        dir.path().join("ordinary.shiki"),
        "trait Tag { fn tag(self: Self) -> String\n fn id[U](self: Self, u: U) -> U { u } }
struct Box[T] { v: T }
impl[T: Eq] Tag for Box[T] { fn tag(self: Self) -> String { \"b\" } }
fn main() effects { Console } { println(Box { v: 1 }.tag()) }
",
    )
    .unwrap();
    let out = shiki(dir.path(), None)
        .env("SHIKI_FRONTEND", "stage0")
        .args(["run", "ordinary.shiki"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert_eq!(text(&out.stdout), "b\n");
}

#[test]
fn stage_2_forms_never_fall_back() {
    let Some(case) = Case::new() else { return };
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
    case.write(
        "tested.shiki",
        "trait Tag { fn tag(self: Self) -> String }
struct Box[T] { v: T }
impl Tag for Box[Int] { fn tag(self: Self) -> String { \"i\" } }
@test
fn tagged() { assert Box { v: 1 }.tag() == \"i\" }
",
    );
    let out = case.run(&["test", "tested.shiki"]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    // An ordinary trait keeps every route.
    case.write(
        "ordinary.shiki",
        "trait Tag { fn tag(self: Self) -> String }
struct Box[T] { v: T }
impl[T: Eq] Tag for Box[T] { fn tag(self: Self) -> String { \"b\" } }
fn main() effects { Console } { println(Box { v: 1 }.tag()) }
",
    );
    let out = case.run(&["run", "--pipeline", "legacy", "ordinary.shiki"]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert_eq!(text(&out.stdout), "b\n");
}
