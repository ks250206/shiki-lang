//! Phase 17.2c trait orthogonalization (ADR 0393, #723):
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
        "SHIKI_TEST_EMITTER",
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

    /// The interpreter prints `expected`, and so does the native program that
    /// Stage 2 builds without the host.
    fn prints_natively(&self, name: &str, source: &str, expected: &str) {
        self.write("main.shiki", source);
        let out = self.run(&["run", "main.shiki"]);
        assert!(out.status.success(), "{name}: {}", text(&out.stderr));
        assert_eq!(text(&out.stdout), expected, "{name}");
        let build = ["build", "--target", "native", "--pipeline", "core"];
        let out = self.run(&[&build[..], &["main.shiki", "-o", "app"]].concat());
        assert!(out.status.success(), "{name}: {}", text(&out.stderr));
        let out = Command::new(self.dir.path().join("app")).output().unwrap();
        assert!(out.status.success(), "{name}: {}", text(&out.stderr));
        assert_eq!(text(&out.stdout), expected, "{name} native");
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

/// `Out = Int` in a bound constrains an associated type. It is no argument of
/// the instance that `Swap[Int]` names.
#[test]
fn a_bound_with_an_associated_type_names_its_instance() {
    let Some(case) = Case::new() else { return };
    case.prints(
        "equations",
        r#"trait Swap[T] {
  type Out
  fn swap(self: Self, x: T) -> Self.Out
}
struct P { x: Int }
struct Q { k: Int }
impl Swap[Int] for P {
  type Out = Int
  fn swap(self: Self, x: Int) -> Int { x + self.x }
}
impl Swap[String] for P {
  type Out = String
  fn swap(self: Self, x: String) -> String { x + "!" }
}
trait Use {
  fn both[X: Swap[Int, Out = Int]](self: Self, x: X) -> Int
}
impl Use for Q {
  fn both[X: Swap[Int, Out = Int]](self: Self, x: X) -> Int { Swap[Int].swap(x, self.k) }
}
fn text[X: Swap[String, Out = String]](x: X) -> String { Swap[String].swap(x, "s") }
fn pick[X: Swap[Int, Out = Int] + Swap[String, Out = String]](x: X) -> (Int, String) {
  (Swap[Int].swap(x, 1), text(x))
}
fn main() effects { Console } {
  println(Q { k: 40 }.both(P { x: 2 }))
  println(pick(P { x: 2 }))
}
"#,
        "42\n(3, \"s!\")\n",
    );
}

/// `Use` has a bounded method, which only Stage 2 compiles. Without it the
/// Stage 0 lowering takes the program for wasm-gc and rejects equations.
const SWAP: &str = r#"trait Swap[T] {
  type Out
  fn swap(self: Self, x: T) -> Self.Out
}
struct P { x: Int }
impl Swap[Int] for P {
  type Out = Int
  fn swap(self: Self, x: Int) -> Int { x + self.x }
}
impl Swap[String] for P {
  type Out = String
  fn swap(self: Self, x: String) -> String { x + "!" }
}
trait Use {
  fn int[X: Swap[Int, Out = Int] + Swap[String]](self: Self, x: X) -> Int
}
struct Q { k: Int }
impl Use for Q {
  fn int[X: Swap[String] + Swap[Int, Out = Int]](self: Self, x: X) -> Int { Swap[Int].swap(x, self.k) }
}
"#;

/// Each equation belongs to the instance that its bound names, in whichever
/// order the bounds stand (ADR 0149, ADR 0161).
#[test]
fn equations_of_two_instances_do_not_depend_on_their_order() {
    let Some(case) = Case::new() else { return };
    for (name, bounds) in [
        (
            "int-first",
            "Swap[Int, Out = Int] + Swap[String, Out = String]",
        ),
        (
            "string-first",
            "Swap[String, Out = String] + Swap[Int, Out = Int]",
        ),
    ] {
        case.prints(
            name,
            &format!(
                r#"{SWAP}fn first[X: {bounds}](x: X) -> Int {{ Swap[Int].swap(x, 1) }}
fn second[X: {bounds}](x: X) -> String {{ Swap[String].swap(x, "s") }}
fn both[X: {bounds}](x: X) -> (Int, String) {{ (first(x), second(x)) }}
fn main() effects {{ Console }} {{
  println(first(P {{ x: 2 }}))
  println(second(P {{ x: 2 }}))
  println(both(P {{ x: 3 }}))
  println(Q {{ k: 4 }}.int(P {{ x: 5 }}))
}}
"#
            ),
            "3\ns!\n(4, \"s!\")\n9\n",
        );
        case.rejects(
            name,
            &format!(
                "{SWAP}fn f[X: {bounds}](x: X) -> Int {{ Swap[String].swap(x, \"s\") }}\nfn main() {{}}\n"
            ),
            &["SHK-T001", "expected Int, found String"],
        );
    }
}

/// Only a trait that declares the associated type tells it: neither a
/// supertrait nor another bound without one makes it ambiguous, and a trait
/// hides the type of its supertrait.
#[test]
fn bounds_without_the_associated_type_do_not_make_it_ambiguous() {
    let Some(case) = Case::new() else { return };
    case.prints(
        "supertrait",
        r#"trait Named { fn name(self: Self) -> String }
trait Swap[T]: Named {
  type Out
  fn swap(self: Self, x: T) -> Self.Out
}
trait Src {
  type Item
  fn get(self: Self) -> Self.Item
}
trait Sub: Src {
  type Item
  fn sub(self: Self) -> Self.Item
}
trait Use { fn go[X: Swap[Int, Out = Int]](self: Self, x: X) -> Int }
struct P { x: Int }
impl Named for P { fn name(self: Self) -> String { "p" } }
impl Swap[Int] for P {
  type Out = Int
  fn swap(self: Self, x: Int) -> Int { x + self.x }
}
impl Src for P {
  type Item = Int
  fn get(self: Self) -> Int { self.x }
}
impl Sub for P {
  type Item = String
  fn sub(self: Self) -> String { "sub" }
}
impl Src for Int {
  type Item = String
  fn get(self: Self) -> String { "int" }
}
impl Use for P { fn go[X: Swap[Int, Out = Int]](self: Self, x: X) -> Int { Swap[Int].swap(x, self.x) } }
fn f[X: Swap[Int, Out = Int]](x: X) -> Int { Swap[Int].swap(x, 1) }
fn open[X: Named + Swap[Int]](x: X) -> X.Out { Swap[Int].swap(x, x.name().len()) }
fn told[X: Swap[Int, Out = Int]](x: X) -> Int { open(x) + 1 }
fn item[X: Display + Eq + Add + Src](x: X) -> X.Item { x.get() }
fn text[X: Display + Eq + Add + Src[Item = String]](x: X) -> String { item(x) + "!" }
fn hidden[X: Sub[Item = String] + Src[Item = Int]](x: X) -> (Int, String) { (x.get(), x.sub()) }
fn main() effects { Console } {
  let p = P { x: 2 }
  println((f(p), told(p), p.go(p)))
  println(text(3))
  println(hidden(p))
}
"#,
        "(3, 4, 4)\nint!\n(2, \"sub\")\n",
    );
}

/// The type of a call must have the associated types that the bounds require.
/// The bounds of a generic caller answer for its own parameters (ADR 0149).
#[test]
fn a_mismatched_associated_type_does_not_meet_an_equation() {
    let Some(case) = Case::new() else { return };
    let wants = "fn f[X: Swap[Int, Out = String]](x: X) -> String { Swap[Int].swap(x, 1) }\n";
    let wrong = "Swap[Int].Out of P is Int, but a bound requires Swap[Int, Out = String]";
    for (name, rest, message) in [
        ("call", "fn main() { let _ = f(P { x: 1 }) }\n", wrong),
        (
            "function value",
            "fn main() {\n  let g: fn(P) -> String = f\n  let _ = g(P { x: 1 })\n}\n",
            wrong,
        ),
        (
            "method",
            "impl Q { fn go[X: Swap[Int, Out = String]](self: Self, x: X) {} }\nfn main() { Q { k: 1 }.go(P { x: 1 }) }\n",
            wrong,
        ),
        (
            "trait method",
            "trait Go { fn go[X: Swap[Int, Out = String]](self: Self, x: X) }\nfn g[U: Go](u: U) { u.go(P { x: 1 }) }\nfn main() {}\n",
            wrong,
        ),
        (
            "generic caller",
            "fn g[X: Swap[Int]](x: X) -> String { f(x) }\nfn main() {}\n",
            "Swap[Int].Out of X is X.Out, but a bound requires Swap[Int, Out = String]",
        ),
        (
            "caller with another equation",
            "fn g[X: Swap[Int, Out = Int] + Swap[String, Out = String]](x: X) -> String { f(x) }\nfn main() {}\n",
            "Swap[Int].Out of X is Int, but a bound requires Swap[Int, Out = String]",
        ),
        (
            "operator",
            "struct M { v: Int }\nimpl Add for M {\n  type Output = Int\n  fn add(self: Self, o: Self) -> Int { self.v + o.v }\n}\nfn total[T: Add[T, Output = T]](a: T, b: T) -> T { a + b }\nfn main() { let _ = total(M { v: 1 }, M { v: 2 }) }\n",
            "Add.Output of M is Int, but a bound requires Add[Output = M]",
        ),
        (
            "ambiguous result",
            "fn g[X: Swap[Int] + Swap[String]](x: X) -> X.Out { Swap[Int].swap(x, 1) }\nfn main() { let _ = g(P { x: 1 }) }\n",
            "ambiguous associated type 'Out' of P",
        ),
        (
            "unknown associated type",
            "fn g[X: Swap[Int, Nope = Int]](x: X) {}\nfn main() {}\n",
            "Swap[Int] has no associated type Nope",
        ),
    ] {
        case.rejects(
            name,
            &format!("{SWAP}{wants}{rest}"),
            &["SHK-T007", message],
        );
    }
    case.prints(
        "met",
        &format!(
            r#"{SWAP}fn f[R, X: Swap[Int, Out = R]](x: X) -> R {{ Swap[Int].swap(x, 1) }}
fn g[X: Swap[Int, Out = Int]](x: X) -> Int {{ f(x) }}
fn total[T: Add[T, Output = T]](a: T, b: T) -> T {{ a + b }}
fn main() effects {{ Console }} {{
  println(f(P {{ x: 1 }}) + g(P {{ x: 2 }}))
  println((total(1, 2), total("a", "b")))
}}
"#
        ),
        "5\n(3, \"ab\")\n",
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

const MARKED: &str = "trait Mark { fn mark(self: Self) -> Int }
struct No { v: Int }
struct Yes { v: Int }
impl Mark for Yes { fn mark(self: Self) -> Int { self.v } }
@derive(Eq)
struct Box[T] { v: T }
struct Pair[A, B] { a: A, b: B }
";

/// A form that only Stage 2 accepts. The distributed CLI leaves ordinary
/// single files to the Stage 0 backends for some targets.
const ONLY_STAGE_2: &str = "trait Only[T: Eq] { fn only(self: Self) -> T }\n";

#[test]
fn every_call_form_owes_the_bounds_of_the_trait_method() {
    let Some(case) = Case::new() else { return };
    let head = with(
        MARKED,
        "trait Mapper[T] { fn map[U: Mark](self: Self, x: U) -> U }
struct M { k: Int }
impl Mapper[Int] for M { fn map[U](self: Self, x: U) -> U { x } }
fn via[X: Mapper[Int], U: Mark](m: X, x: U) -> U { m.map(x) }
fn open[U: Mark](m: M, x: U) -> U { m.map(x) }
",
    );
    for (name, call) in [
        ("method", "M { k: 1 }.map(no)"),
        ("qualified", "Mapper.map(M { k: 1 }, no)"),
        ("instance", "Mapper[Int].map(M { k: 1 }, no)"),
        ("bounded generic", "via(M { k: 1 }, no)"),
        ("generic", "open(M { k: 1 }, no)"),
    ] {
        case.rejects(
            name,
            &with(
                &head,
                &format!("fn main() {{ let no = No {{ v: 1 }}\n let _ = {call} }}\n"),
            ),
            &["SHK-T007", "No does not implement Mark"],
        );
    }
    for (name, rest, expected) in [
        (
            "generic argument",
            "fn f[U](m: M, x: U) -> U { m.map(x) }\nfn main() {}\n",
            "U does not implement Mark",
        ),
        (
            "bounded receiver",
            "fn f[X: Mapper[Int], U](m: X, x: U) -> U { m.map(x) }\nfn main() {}\n",
            "U does not implement Mark",
        ),
        (
            "associated function",
            "trait Make { fn make[U: Mark](x: U) -> Int }
impl Make for M { fn make[U](x: U) -> Int { 1 } }
fn main() { let _ = M.make(No { v: 1 }) }
",
            "No does not implement Mark",
        ),
    ] {
        case.rejects(name, &with(&head, rest), &["SHK-T007", expected]);
    }
    case.prints(
        "a type that has the bound",
        &with(
            &head,
            "fn main() effects { Console } {
  let m = M { k: 1 }
  println(m.map(Yes { v: 1 }).v)
  println(Mapper.map(m, Yes { v: 2 }).v)
  println(Mapper[Int].map(m, Yes { v: 3 }).v)
  println(via(m, Yes { v: 4 }).v)
  println(open(m, Yes { v: 5 }).v)
}
",
        ),
        "1\n2\n3\n4\n5\n",
    );
}

/// `Codec` has no declaration and is checked by structure, yet a use of an
/// impl or a trait method owes it like any other bound.
#[test]
fn codec_bounds_are_owed_like_any_other() {
    let Some(case) = Case::new() else { return };
    let head = "trait Tag { fn tag(self: Self) -> Int }
struct Pair[A, B] { a: A, b: B }
impl[A: Codec] Tag for Pair[Int, A] { fn tag(self: Self) -> Int { 1 } }
trait Keep { fn keep[U: Codec](self: Self, x: U) -> Int }
trait Hold[T] {
  fn hold[U: Codec](self: Self, x: U) -> Int
  fn inherited[U: Codec](self: Self, x: U) -> Int { 4 }
}
struct M { k: Int }
impl Keep for M { fn keep[U](self: Self, x: U) -> Int { 2 } }
impl Hold[Int] for M { fn hold[U](self: Self, x: U) -> Int { 3 } }
fn via[X: Keep, U: Codec](m: X, x: U) -> Int { m.keep(x) }
";
    case.rejects(
        "impl",
        &with(
            head,
            "fn bad(x: Pair[Int, Set[Int]]) -> Int { x.tag() }\nfn main() {}\n",
        ),
        &["SHK-T007", "Set[Int] does not implement Codec"],
    );
    for call in [
        "m.keep(s)",
        "Keep.keep(m, s)",
        "m.hold(s)",
        "Hold[Int].hold(m, s)",
        "m.inherited(s)",
        "via(m, s)",
    ] {
        case.rejects(
            call,
            &format!(
                "{head}fn main() {{ let m = M {{ k: 1 }}\n let s: Set[Int] = Set.new()\n let _ = {call} }}\n"
            ),
            &["SHK-T007", "Set[Int] does not implement Codec"],
        );
    }
    for (name, source) in [
        (
            "generic impl",
            "fn f[U](x: Pair[Int, U]) -> Int { x.tag() }\nfn main() {}\n",
        ),
        (
            "generic method",
            "fn f[U](m: M, x: U) -> Int { m.keep(x) }\nfn main() {}\n",
        ),
    ] {
        case.rejects(
            name,
            &with(head, source),
            &["SHK-T007", "U does not implement Codec"],
        );
    }
    case.prints(
        "types with a codec",
        &with(
            head,
            "fn f[U: Codec](x: Pair[Int, U]) -> Int { x.tag() }
fn main() effects { Console } {
  let m = M { k: 1 }
  println(Pair { a: 1, b: \"x\" }.tag() + f(Pair { a: 1, b: [2] }))
  println(m.keep([1]) + Keep.keep(m, 1) + via(m, true))
  println(m.hold(\"a\") + Hold[Int].hold(m, 1) + m.inherited(1))
}
",
        ),
        "2\n6\n10\n",
    );
}

#[test]
fn trait_objects_owe_the_bounds_of_the_trait_parameters() {
    let Some(case) = Case::new() else { return };
    let head = "trait Holder[T: Eq] { fn holds(self: Self, x: T) -> Bool }
struct M { k: Int }
struct No { f: fn(Int) -> Int }
impl Holder[Int] for M { fn holds(self: Self, x: Int) -> Bool { x == self.k } }
fn ask(h: dyn Holder[Int]) -> Bool { h.holds(1) }
";
    let bad = "impl Holder[No] for M { fn holds(self: Self, x: No) -> Bool { true } }\n";
    let owed = "No does not implement Eq, which Holder requires of its type parameter T";
    for (name, rest, at) in [
        ("impl", format!("{bad}fn main() {{}}\n"), "main.shiki:6:"),
        (
            "parameter",
            "fn f(h: dyn Holder[No]) {}\nfn main() {}\n".to_owned(),
            "main.shiki:6:13",
        ),
        (
            "result",
            "fn f() -> Option[dyn Holder[No]] { None }\nfn main() {}\n".to_owned(),
            "main.shiki:6:22",
        ),
        (
            "field",
            "struct S { h: dyn Holder[No] }\nfn main() {}\n".to_owned(),
            "main.shiki:6:19",
        ),
        (
            "both",
            format!("{bad}fn f(h: dyn Holder[No]) {{}}\nfn main() {{ f(M {{ k: 1 }}) }}\n"),
            "main.shiki:",
        ),
    ] {
        case.rejects(name, &with(head, &rest), &["SHK-T007", owed, at]);
    }
    case.rejects(
        "supertrait of the object",
        &with(
            MARKED,
            "trait P[T: Mark] { fn p(self: Self) -> Int }
trait Q[T]: P[T] { fn q(self: Self) -> Int }
fn f(x: dyn Q[No]) {}
fn main() {}
",
        ),
        &["SHK-T007", "No does not implement Mark, which P requires"],
    );
    case.prints(
        "an argument that has the bound",
        &with(
            head,
            "fn main() effects { Console } {
  println(ask(M { k: 1 }))
  println(ask(M { k: 2 }))
}
",
        ),
        "true\nfalse\n",
    );
}

#[test]
fn a_written_instance_selects_its_own_impl() {
    let Some(case) = Case::new() else { return };
    // The bound sends the program to Stage 2 on the web targets too.
    let head = "trait Pick[T: Eq] {
  fn id(self: Self) -> T
  fn code(self: Self) -> Int { 1 }
}
struct M { k: Int }
impl Pick[Int] for M { fn id(self: Self) -> Int { self.k } }
";
    let over = "impl Pick[String] for M {
  fn id(self: Self) -> String { \"s\" }
  fn code(self: Self) -> Int { 2 }
}
";
    let plain = "impl Pick[String] for M { fn id(self: Self) -> String { \"s\" } }\n";
    case.prints(
        "default and override",
        &with(
            head,
            &with(
                over,
                "fn main() effects { Console } {
  let x = M { k: 7 }
  println(Pick[Int].code(x))
  println(Pick[String].code(x))
  println(Pick[Int].id(x))
  println(Pick[String].id(x))
}
",
            ),
        ),
        "1\n2\n7\ns\n",
    );
    case.prints(
        "the only impl",
        &with(
            head,
            "fn main() effects { Console } { println(M { k: 1 }.code() + Pick.code(M { k: 1 })) }\n",
        ),
        "2\n",
    );
    for (name, impls, call, expected) in [
        (
            "no such instance",
            over,
            "Pick[Bool].code(M { k: 1 })",
            "Pick[Bool]",
        ),
        (
            "no such instance of a method",
            over,
            "Pick[Bool].id(M { k: 1 })",
            "Pick[Bool]",
        ),
        (
            "one other impl",
            "",
            "Pick[Bool].code(M { k: 1 })",
            "Pick[Bool]",
        ),
        (
            "two defaults",
            plain,
            "M { k: 1 }.code()",
            "ambiguous method 'code'",
        ),
        (
            "two defaults, qualified",
            plain,
            "Pick.code(M { k: 1 })",
            "ambiguous method 'code'",
        ),
        (
            "default and override",
            over,
            "M { k: 1 }.code()",
            "ambiguous method 'code'",
        ),
    ] {
        case.rejects(
            name,
            &format!("{head}{impls}fn main() {{ let _ = {call} }}\n"),
            &["SHK-T007", expected],
        );
    }
}

#[test]
fn an_operator_without_an_operand_type_means_its_own_type() {
    let Some(case) = Case::new() else { return };
    let own = "impl Add for Box[Int] { type Output = Int\n fn add(self: Self, rhs: Self) -> Int { 1 } }\n";
    let written = "impl Add[Box[Int]] for Box[Int] { type Output = Int\n fn add(self: Self, rhs: Box[Int]) -> Int { 2 } }\n";
    let main = "fn main() effects { Console } { println(Box { v: 1 } + Box { v: 2 }) }\n";
    for (name, impls) in [
        ("implicit first", format!("{own}{written}")),
        ("written first", format!("{written}{own}")),
    ] {
        case.rejects(
            name,
            &format!("{MARKED}{impls}{main}"),
            &["SHK-T007", "duplicate trait implementation"],
        );
    }
    case.prints(
        "another operand",
        &format!(
            "{MARKED}{own}impl Add[Int] for Box[Int] {{ type Output = Int\n fn add(self: Self, rhs: Int) -> Int {{ rhs }} }}
fn main() effects {{ Console }} {{ println(Box {{ v: 1 }} + Box {{ v: 2 }})\n println(Box {{ v: 1 }} + 5) }}
"
        ),
        "1\n5\n",
    );
}

#[test]
fn every_use_of_an_impl_owes_the_bounds_of_the_impl() {
    let Some(case) = Case::new() else { return };
    let head = with(
        MARKED,
        "trait Tag[T] {
  fn own(self: Self) -> T
  fn inherited(self: Self) -> Int { 5 }
}
impl[A: Mark] Tag[Int] for Pair[Int, A] { fn own(self: Self) -> Int { self.b.mark() } }
impl[A: Mark] Add for Pair[Int, A] { type Output = Int
 fn add(self: Self, rhs: Self) -> Int { self.b.mark() + rhs.b.mark() } }
impl[A: Mark] Neg for Pair[Int, A] { type Output = Int
 fn neg(self: Self) -> Int { 0 - self.b.mark() } }
impl[A: Mark] Ord for Box[Array[A]] { fn cmp(self: Self, other: Self) -> Int { self.v.len() - other.v.len() } }
struct Wrap[A] { v: A }
impl[A: Mark] From[A] for Wrap[Array[A]] { fn from(x: A) -> Wrap[Array[A]] { Wrap { v: [x] } } }
fn fails[A](x: A) -> Result[Int, A] { Err(x) }
",
    );
    let uses = [
        ("direct", "pair.own()", "3"),
        ("inherited default", "pair.inherited()", "5"),
        ("qualified", "Tag.inherited(pair)", "5"),
        ("instance", "Tag[Int].own(pair)", "3"),
        ("operator", "pair + pair", "6"),
        ("prefix operator", "-pair", "-3"),
        ("comparison", "Box { v: [x] } < Box { v: [x, x] }", "true"),
        (
            "sort key",
            "[1].sort_by_key(fn(n: Int) { Box { v: [x] } }).len()",
            "1",
        ),
        ("conversion", "into(x).v.len()", "1"),
        (
            "error conversion",
            "(match raised(x) { Ok(_) => 0, Err(e) => e.v.len() })",
            "1",
        ),
    ];
    for (name, value, _) in uses {
        let source = format!(
            "{head}fn into(x: No) -> Wrap[Array[No]] {{ {} }}
fn raised(x: No) -> Result[Int, Wrap[Array[No]]] {{ {} }}
fn main() effects {{ Console }} {{ let x = No {{ v: 3 }}\n let pair = Pair {{ a: 1, b: x }}\n println({value}) }}
",
            if name == "conversion" { "Wrap.from(x)" } else { "Wrap { v: [x] }" },
            if name == "error conversion" {
                "let n = fails(x)?\n Ok(n)"
            } else {
                "Ok(1)"
            },
        );
        case.rejects(name, &source, &["error[SHK-T", "No"]);
    }
    let lines: String = uses
        .iter()
        .map(|(_, value, _)| format!("  println({value})\n"))
        .collect();
    let expected: String = uses.iter().map(|(.., out)| format!("{out}\n")).collect();
    case.prints(
        "a type that has the bound",
        &format!(
            "{head}fn into(x: Yes) -> Wrap[Array[Yes]] {{ Wrap.from(x) }}
fn raised(x: Yes) -> Result[Int, Wrap[Array[Yes]]] {{ let n = fails(x)?\n Ok(n) }}
fn main() effects {{ Console }} {{\n  let x = Yes {{ v: 3 }}\n  let pair = Pair {{ a: 1, b: x }}\n{lines}}}
"
        ),
        &expected,
    );
    // In a generic function the type parameter has to declare the bound.
    case.rejects(
        "generic",
        &with(
            &head,
            "fn f[B](x: Pair[Int, B]) -> Int { x.inherited() }\nfn main() {}\n",
        ),
        &["SHK-T007", "B does not implement Mark"],
    );
    case.prints(
        "bounded generic",
        &with(
            &head,
            "fn f[B: Mark](x: Pair[Int, B]) -> Int { x.inherited() + x.own() }
fn main() effects { Console } { println(f(Pair { a: 1, b: Yes { v: 2 } })) }
",
        ),
        "7\n",
    );
    // Every value has a text. The impl gives it only to types that meet its
    // bounds, also where a generic function prints them.
    case.prints(
        "text",
        &with(
            MARKED,
            "impl[A: Mark] Display for Box[Array[A]] { fn to_string(self: Self) -> String { \"marked\" } }
fn show[T](x: T) -> String { x.to_string() }
fn main() effects { Console } {
  println(Box { v: [Yes { v: 1 }] })
  println(Box { v: [No { v: 1 }] })
  println(show(Box { v: [Yes { v: 1 }] }))
  println(show(Box { v: [No { v: 1 }] }))
}
",
        ),
        "marked\nBox { v: [No { v: 1 }] }\nmarked\nBox { v: [No { v: 1 }] }\n",
    );
}

#[test]
fn an_impl_proves_the_bounds_of_its_supertrait() {
    let Some(case) = Case::new() else { return };
    let head = with(
        MARKED,
        "trait Parent { fn p(self: Self) -> Int }
trait Child: Parent { fn c(self: Self) -> Int { self.p() } }
impl[T: Mark] Parent for Box[T] { fn p(self: Self) -> Int { self.v.mark() } }
",
    );
    for (name, target) in [
        ("closed", "impl Child for Box[No] {}"),
        ("open", "impl[T] Child for Box[T] {}"),
        ("nested", "impl[T: Mark] Child for Box[Array[T]] {}"),
    ] {
        case.rejects(
            name,
            &format!("{head}{target}\nfn main() {{}}\n"),
            &["SHK-T007", "supertrait Parent"],
        );
    }
    for target in [
        "impl Child for Box[Yes] {}",
        "impl[T: Mark] Child for Box[T] {}",
    ] {
        case.prints(
            target,
            &format!(
                "{ONLY_STAGE_2}{head}{target}\nfn main() effects {{ Console }} {{ println(Box {{ v: Yes {{ v: 4 }} }}.c()) }}\n"
            ),
            "4\n",
        );
    }
}

#[test]
fn qualified_calls_reach_generic_methods_on_every_target() {
    let Some(case) = Case::new() else { return };
    case.prints(
        "qualified",
        "trait Mapper {
  fn map[U: Eq](self: Self, x: U) -> U
  fn same[U: Eq](self: Self, x: U) -> Bool { self.map(x) == x }
}
trait Gen[T] { fn gen[U: Eq](self: Self, x: U, y: T) -> (U, T) }
struct M { k: Int }
impl Mapper for M { fn map[U: Eq](self: Self, x: U) -> U { x } }
impl Gen[Int] for M { fn gen[U: Eq](self: Self, x: U, y: Int) -> (U, Int) { (x, y + self.k) } }
impl Gen[String] for M { fn gen[U: Eq](self: Self, x: U, y: String) -> (U, String) { (x, y + \"!\") } }
fn through[X: Mapper](m: X) -> Int { Mapper.map(m, 4) }
fn main() effects { Console } {
  let m = M { k: 1 }
  println(Mapper.map(m, 1))
  println(Mapper.map(m, \"x\"))
  println(Mapper.same(m, 2))
  println(Gen[Int].gen(m, \"a\", 1))
  println(Gen[String].gen(m, true, \"b\"))
  println(through(m))
}
",
        "1\nx\ntrue\n(\"a\", 2)\n(true, \"b!\")\n4\n",
    );
}

#[test]
fn an_associated_type_can_borrow_a_local_value() {
    let Some(case) = Case::new() else { return };
    case.rejects(
        "projection",
        "trait Source { type Item\n fn s(self: Self) -> Int }
fn leak[T: Source](t: T, local x: T.Item) -> T.Item { x }
fn main() {}
",
        &["SHK-T016", "local 'x' cannot be returned from 'leak'"],
    );
    // The prelude is exempt from the check.
    let view = "fn main() effects { Console } { let xs = [1, 2, 3]\n println(xs.view(0, 2).contains(2)) }\n";
    case.prints("view", &with(ONLY_STAGE_2, view), "true\n");
    case.write("ordinary.shiki", view);
    let out = case.run(&["run", "ordinary.shiki"]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert_eq!(text(&out.stdout), "true\n");
}

/// Two instances of a trait share a default body, whose types are recorded for
/// the first one. Only a native build gives each impl a copy of the body, and
/// lowering must not take the types of one instance for another.
#[test]
fn a_default_body_never_has_the_types_of_another_instance() {
    let Some(case) = Case::new() else { return };
    case.write(
        "shared.shiki",
        "struct P {}
trait Pick[T] {
  fn pick(self: Self, i: Int, d: T) -> (Int, T) { (i, d) }
}
impl Pick[Int] for P {}
impl Pick[String] for P {}
@test fn picks() { assert Pick[Int].pick(P {}, 0, 1) == (0, 1) && Pick[String].pick(P {}, 3, \"s\") == (3, \"s\") }
fn main() effects { Console } {
  println((Pick[Int].pick(P {}, 0, 1), Pick[String].pick(P {}, 3, \"s\")))
}
",
    );
    for target in ["interpreter", "native", "js", "wasm"] {
        if target == "js" && Command::new("node").arg("--version").output().is_err() {
            eprintln!("skipping JS (no node)");
            continue;
        }
        let out = case.run(&["run", "--target", target, "shared.shiki"]);
        assert!(out.status.success(), "{target}: {}", text(&out.stderr));
        assert_eq!(text(&out.stdout), "((0, 1), (3, \"s\"))\n", "{target}");
    }
    let out = case.run(&["test", "shared.shiki"]);
    assert!(out.status.success(), "{}", text(&out.stderr));
}

/// Instances share a default body without a copy, so its types must be right
/// for each of them: also for one impl with type arguments of its own, which
/// inherits the body for `Tag[Int]` and `Tag[String]`.
#[test]
fn the_instances_of_a_generic_impl_share_a_default_body() {
    let Some(case) = Case::new() else { return };
    let wrap = "struct Wrap[X] { value: X }\n";
    let get = "trait Tag[T] {
  fn get(self: Self) -> T
  fn both(self: Self) -> Array[T] {
    let y: T = self.get()
    [y, self.get()]
  }
}
";
    let both = "fn main() effects { Console } {
  println((Wrap { value: 42 }.both(), Wrap { value: \"s\" }.both()))
}
";
    let size = "trait Tag[T] {
  fn get(self: Self) -> T
  fn size(self: Self) -> Int {
    let count = fn() -> Int { self.get().len() }
    count()
  }
}
impl[X] Tag[Array[X]] for Wrap[X] { fn get(self: Self) -> Array[X] { [self.value, self.value] } }
";
    let programs = [
        (
            "no type of the instance",
            "struct Wrap[X] { value: X }
trait Tag[T] {
  fn tag(self: Self) -> Int { 1 }
}
impl[X] Tag[X] for Wrap[X] {}
fn main() effects { Console } {
  println(Wrap { value: 42 }.tag())
}
"
            .to_string(),
            "1\n",
        ),
        (
            "types of the instance",
            format!(
                "{wrap}{get}impl[X] Tag[X] for Wrap[X] {{ fn get(self: Self) -> X {{ self.value }} }}\n{both}"
            ),
            "([42, 42], [\"s\", \"s\"])\n",
        ),
        // The parameter of the impl has the name of the parameter of the trait.
        (
            "one name for two parameters",
            format!(
                "{wrap}{get}impl[T] Tag[Array[T]] for Wrap[T] {{ fn get(self: Self) -> Array[T] {{ [self.value] }} }}\n{both}"
            ),
            "([[42], [42]], [[\"s\"], [\"s\"]])\n",
        ),
        (
            "a generic and a concrete impl",
            format!(
                "{wrap}struct P {{}}
trait Pick[T] {{
  fn pick(self: Self, i: Int, d: T) -> (Int, T) {{ (i, d) }}
}}
impl[X] Pick[X] for Wrap[X] {{}}
impl Pick[String] for P {{}}
fn main() effects {{ Console }} {{
  println((Wrap {{ value: 42 }}.pick(0, 1), P {{}}.pick(3, \"s\")))
}}
"
            ),
            "((0, 1), (3, \"s\"))\n",
        ),
        // This body needs an array, but of any elements.
        (
            "a body for some instances",
            format!(
                "{wrap}{size}fn main() effects {{ Console }} {{
  println((Wrap {{ value: 42 }}.size(), Wrap {{ value: \"s\" }}.size()))
}}
"
            ),
            "(2, 2)\n",
        ),
    ];
    let mut targets = vec!["wasm", "wasm-gc"];
    if Command::new("node").arg("--version").output().is_ok() {
        targets.push("js");
    } else {
        eprintln!("skipping JS (no node)");
    }
    for (name, source, expected) in &programs {
        case.write("main.shiki", source);
        let out = case.run(&["check", "main.shiki"]);
        assert!(out.status.success(), "{name} check: {}", text(&out.stderr));
        let build = ["build", "--target", "native", "--pipeline", "core"];
        let out = case.run(&[&build[..], &["main.shiki", "-o", "app"]].concat());
        assert!(out.status.success(), "{name} native: {}", text(&out.stderr));
        let out = Command::new(case.dir.path().join("app")).output().unwrap();
        assert!(out.status.success(), "{name} native: {}", text(&out.stderr));
        assert_eq!(text(&out.stdout), *expected, "{name} native");
        for target in &targets {
            let out = case.run(&["run", "--target", target, "main.shiki"]);
            assert!(
                out.status.success(),
                "{name} {target}: {}",
                text(&out.stderr)
            );
            assert_eq!(text(&out.stdout), *expected, "{name} {target}");
        }
    }
    // The types of `Tag[Array[X]]` are not those of `Tag[String]`: a target
    // copies the body or refuses the program.
    let mixed = format!(
        "{wrap}{size}struct P {{}}
impl Tag[String] for P {{ fn get(self: Self) -> String {{ \"abc\" }} }}
fn main() effects {{ Console }} {{
  println((Wrap {{ value: 42 }}.size(), P {{}}.size()))
}}
"
    );
    case.write("main.shiki", &mixed);
    case.write("copied.shiki", &with(ONLY_STAGE_2, &mixed));
    for target in &targets {
        let out = case.run(&["run", "--target", target, "main.shiki"]);
        // JS now instantiates defaults on every build, just like Native.
        if *target == "js" {
            assert!(out.status.success(), "{target}: {}", text(&out.stderr));
            assert_eq!(text(&out.stdout), "(2, 3)\n", "{target}");
        } else {
            assert!(!out.status.success(), "{target}: {}", text(&out.stdout));
            assert_eq!(text(&out.stdout), "", "{target}");
        }
        let out = case.run(&["run", "--target", target, "copied.shiki"]);
        assert!(out.status.success(), "{target}: {}", text(&out.stderr));
        assert_eq!(text(&out.stdout), "(2, 3)\n", "{target}");
    }
}

/// The same for the impls of several types, with concrete type arguments.
#[test]
fn the_impls_of_several_types_share_a_default_body() {
    let Some(case) = Case::new() else { return };
    case.write(
        "main.shiki",
        r#"struct A {}
struct B {}
trait Tag[T] {
  fn get(self: Self) -> T
  fn tag(self: Self) -> Int { 1 }
  fn tagged(self: Self) -> (T, Int) {
    let y = self.get()
    (y, self.tag())
  }
}
impl Tag[Int] for A { fn get(self: Self) -> Int { 7 } }
impl Tag[String] for B { fn get(self: Self) -> String { "s" } }
fn main() effects { Console } {
  println((A {}.tag(), B {}.tag(), A {}.tagged(), B {}.tagged()))
}
"#,
    );
    for target in ["interpreter", "native", "wasm", "wasm-gc", "js"] {
        if target == "js" && Command::new("node").arg("--version").output().is_err() {
            eprintln!("skipping JS (no node)");
            continue;
        }
        // A native run can otherwise fall back to the interpreter.
        let core: &[&str] = if target == "native" {
            &["--pipeline", "core"]
        } else {
            &[]
        };
        let out = case.run(&[&["run", "--target", target], core, &["main.shiki"]].concat());
        assert!(out.status.success(), "{target}: {}", text(&out.stderr));
        assert_eq!(
            text(&out.stdout),
            "(1, 1, (7, 1), (\"s\", 1))\n",
            "{target}"
        );
    }
}

/// A default body writes the type parameters of its trait, which are the types
/// of the instance there, as in the signatures of the methods it calls
/// (ADR 0161).
#[test]
fn a_default_body_writes_the_types_of_its_instance() {
    let Some(case) = Case::new() else { return };
    case.prints_natively(
        "annotations",
        r#"trait Pick[T] {
  fn elems(self: Self) -> Array[T]
  fn first(self: Self) -> Option[T] {
    let xs: Array[T] = self.elems()
    let keep = fn(x: T) -> Option[T] { Some(x) }
    match xs.get(0) {
      Some(v) => {
        let w: T = v
        keep(w)
      },
      None => None,
    }
  }
  fn wrap[U](self: Self, x: U) -> (Array[U], Array[T]) {
    let ys: Array[U] = [x]
    let zs: Array[T] = self.elems()
    (ys, zs)
  }
}
trait Make[T] {
  fn zero(self: Self) -> T {
    let v: T = T.default()
    v
  }
  fn reads(self: Self, s: String) -> Bool { match T.parse(s) { Ok(_) => true, Err(_) => false } }
}
struct P { x: Int }
impl Pick[String] for P { fn elems(self: Self) -> Array[String] { [self.x.to_string()] } }
impl Make[String] for P {}
impl Make[Int] for P {}
fn main() effects { Console } {
  let p = P { x: 1 }
  println((p.first(), p.wrap(1.5)))
  println((Make[Int].zero(p), Make[String].zero(p), Make[Int].reads(p, "x"), Make[String].reads(p, "x")))
}
"#,
        "(Some(\"1\"), ([1.5], [\"1\"]))\n(0, \"\", false, true)\n",
    );
}

const CONV: &str = r#"trait Conv[T] {
  fn conv(self: Self) -> T
}
trait Keep[T] {
  fn keep(self: Self, x: T) -> T { x }
}
trait Swap[T] {
  type Out
  fn swap(self: Self, x: T) -> Self.Out
}
trait Pair[T] {
  fn pair[U](self: Self, x: U) -> (T, U)
}
struct P { x: Int }
impl Conv[Int] for P { fn conv(self: Self) -> Int { self.x } }
impl Conv[String] for P { fn conv(self: Self) -> String { "s" } }
impl Keep[Int] for P {}
impl Keep[String] for P {}
impl Swap[Int] for P {
  type Out = Int
  fn swap(self: Self, x: Int) -> Int { x + self.x }
}
impl Swap[String] for P {
  type Out = String
  fn swap(self: Self, x: String) -> String { x + "!" }
}
impl Pair[Int] for P { fn pair[U](self: Self, x: U) -> (Int, U) { (self.x, x) } }
impl Pair[String] for P { fn pair[U](self: Self, x: U) -> (String, U) { ("p", x) } }
"#;

/// The expected type picks one of two instances, through a bound or on a
/// value, also as the value of a block, a branch or an arm (ADR 0161).
#[test]
fn the_expected_type_picks_an_instance() {
    let Some(case) = Case::new() else { return };
    case.prints_natively(
        "expected types",
        &with(
            CONV,
            r#"trait Build[T] {
  fn build(v: T) -> Self
}
impl Build[Int] for P { fn build(v: Int) -> Self { P { x: v } } }
fn both[X: Conv[Int] + Conv[String]](x: X) -> (Int, String) {
  let a: Int = x.conv()
  let b: String = x.conv()
  (a, b)
}
fn swapped[X: Swap[Int, Out = Int] + Swap[String, Out = String]](x: X) -> (Int, String) {
  let a: Int = x.swap(1)
  let b: String = x.swap("s")
  (a, b)
}
fn paired[X: Pair[Int] + Pair[String]](x: X) -> (String, Bool) { x.pair(true) }
fn branch(p: P, short: Bool) -> String { if short { p.keep("a") } else { p.keep("bb") } }
fn arm(p: P, n: Int) -> Int {
  match n {
    0 => p.keep(5),
    _ => p.conv(),
  }
}
fn main() effects { Console } {
  let p: P = P.build(2)
  println((both(p), swapped(p), paired(p)))
  println((branch(p, true), branch(p, false), arm(p, 0), arm(p, 1)))
  let written: (String, Bool) = p.pair[Bool](true)
  let inferred: (Int, Char) = p.pair('c')
  println((written, inferred))
}
"#,
        ),
        "((2, \"s\"), (3, \"s!\"), (\"p\", true))\n(\"a\", \"bb\", 5, 2)\n((\"p\", true), (2, 'c'))\n",
    );
    for (name, rest, expected) in [
        (
            "no expected type",
            "fn f[X: Conv[Int] + Conv[String]](x: X) -> Int { x.conv() + 1 }\nfn main() {}\n",
            "ambiguous method 'conv' in trait bounds: Conv[Int] and Conv[String] each declare it",
        ),
        (
            "no such result",
            "fn f[X: Conv[Int] + Conv[String]](x: X) -> Bool { let y: Bool = x.conv()\n y }\nfn main() {}\n",
            "ambiguous method 'conv' in trait bounds: Conv[Int] and Conv[String] each declare it",
        ),
        (
            "equal associated types",
            "fn f[X: Swap[Int, Out = Int] + Swap[String, Out = Int]](x: X) -> Int { x.swap(1) }\nfn main() {}\n",
            "ambiguous method 'swap' in trait bounds: Swap[Int] and Swap[String] each declare it",
        ),
        (
            "associated function",
            "trait Make[T] { fn make(n: Int) -> Option[T] }
fn f[X: Make[Int] + Make[String]](x: X) -> Option[String] { X.make(1) }
fn main() {}
",
            "ambiguous associated function 'make' in trait bounds",
        ),
    ] {
        case.rejects(name, &with(CONV, rest), &["error[SHK-T007]", expected]);
    }
}

/// `T.default()` of a fixed-width or narrow number, also inside a derived
/// Default. The Wasm targets rejected one.
#[test]
fn numbers_of_every_width_have_a_default() {
    let Some(case) = Case::new() else { return };
    let source = r#"@derive(Default)
struct Pair[T] { a: T, b: T }
@derive(Default)
struct All { a: U8, b: I32, c: U64, d: F32, e: F16 }
fn main() effects { Console } {
  println((Pair[U8].default(), Pair[F32].default(), U64.default()))
  println(All.default())
}
"#;
    let expected = "(Pair { a: 0, b: 0 }, Pair { a: 0, b: 0 }, 0)
All { a: 0, b: 0, c: 0, d: 0, e: 0 }
";
    case.prints_natively("defaults", source, expected);
    for target in ["wasm", "wasip2", "wasm-gc"] {
        let out = case.run(&[
            "run",
            "--target",
            target,
            "--pipeline",
            "core",
            "main.shiki",
        ]);
        assert!(out.status.success(), "{target}: {}", text(&out.stderr));
        assert_eq!(text(&out.stdout), expected, "{target}");
    }
}

#[test]
fn a_derived_impl_counts_for_coherence() {
    let Some(case) = Case::new() else { return };
    for (derived, name, member) in [
        (
            "Display",
            "Display",
            "fn to_string(self: Self) -> String { \"\" }",
        ),
        (
            "Eq",
            "Eq",
            "fn eq(self: Self, other: Self) -> Bool { true }",
        ),
        ("Eq, Hash", "Hash", "fn hash(self: Self) -> Int { 0 }"),
    ] {
        for (declared, target, expected) in [
            ("S { v: Int }", "S", "duplicate trait implementation"),
            (
                "S[T] { v: T }",
                "S[Int]",
                "conflicting trait implementation",
            ),
        ] {
            // Equality has no handwritten impl at all (ADR 0104).
            let expected = if name == "Display" {
                expected.to_owned()
            } else {
                format!("{name} is structural and cannot be implemented by hand")
            };
            case.rejects(
                &format!("{name} for {target}"),
                &format!(
                    "@derive({derived})\nstruct {declared}\nimpl {name} for {target} {{ {member} }}\nfn main() {{}}\n"
                ),
                &["SHK-T007", &expected],
            );
        }
    }
}

#[test]
fn a_malformed_type_parameter_list_is_a_syntax_error() {
    let Some(case) = Case::new() else { return };
    for source in [
        "impl[,T] Tag for Box[T] {}",
        "impl[T,,U] Tag for Box[T] {}",
        "trait P[,T: Eq] {}",
        "trait P { fn p[,U: Eq](self: Self) }",
    ] {
        case.rejects(
            source,
            &format!("{TYPES}{source}\nfn main() {{}}\n"),
            &["error[SHK-P001]"],
        );
    }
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
    // The second run reads the module tables of the first.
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
        for command in ["fmt", "lint", "doc"] {
            let out = case.run(&[command, file]);
            assert!(
                out.status.success(),
                "{command} {file}: {}",
                text(&out.stderr)
            );
        }
        for args in [
            &["run", "--pipeline", "legacy"][..],
            &["run", "--target", "native", "--pipeline", "legacy"],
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
