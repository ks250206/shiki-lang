//! ADR 0322. Run the distributed CLI, including its interpreter handoff.
#![cfg(not(target_family = "wasm"))]
#[cfg(not(shiki_embedded_stage2))]
#[path = "selfhost/stage1.rs"]
mod stage1;

use std::{fs, path::Path, process::Command};

const SIMPLE: &str = r#"
trait Show: Base { fn show(self: Self) -> Int }
trait Base { fn base(self: Self, n: Int) -> Int }
struct S { n: Int }
impl Base for S { fn base(self: Self, n: Int) -> Int { self.n + n } }
impl Show for S { fn show(self: Self) -> Int { self.n } }
fn up(x: dyn Show) -> dyn Base { x }
"#;

const CHAIN: &str = r#"
trait Sub2: Sub1 { fn last(self: Self) -> String }
trait Sub1: Base { fn middle(self: Self) -> String }
trait Base { fn label(self: Self, suffix: String) -> String }
struct Word { text: String }
impl Base for Word { fn label(self: Self, suffix: String) -> String { self.text + suffix } }
impl Sub1 for Word { fn middle(self: Self) -> String { self.text } }
impl Sub2 for Word { fn last(self: Self) -> String { self.text } }
fn make() -> dyn Base {
  let d: dyn Sub2 = Word { text: "shiki" }
  d
}
fn main() effects { Console } {
  let obj = make()
  println(obj.label("!"))
  println(obj.label("?"))
}
"#;

const DIAMOND: &str = r#"
trait Base { fn base(self: Self, v: Int) -> Int { v } }
trait A: Base { fn a(self: Self) -> Int }
trait B: Base { fn b(self: Self) -> Int }
trait C: A + B { fn c(self: Self) -> Int }
struct S { n: Int }
impl Base for S { fn base(self: Self, v: Int) -> Int { self.n + v } }
impl A for S { fn a(self: Self) -> Int { self.n + 10 } }
impl B for S { fn b(self: Self) -> Int { self.n + 20 } }
impl C for S { fn c(self: Self) -> Int { self.n + 30 } }
struct Other {}
impl Base for Other { fn base(self: Self, v: Int) -> Int { 2 * v } }
impl A for Other { fn a(self: Self) -> Int { 1 } }
impl B for Other { fn b(self: Self) -> Int { 2 } }
impl C for Other { fn c(self: Self) -> Int { 3 } }
struct X {}
impl Base for X {}
struct Wrap { inner: dyn Base }
fn up(s: dyn C + Send + Sync) -> dyn Base + Send { return s }
fn call(x: dyn Base) -> Int { x.base(2) }
fn send(s: dyn C + Send) -> dyn Base + Send { s }
fn sync(s: dyn C + Sync) -> dyn Base + Sync { s }
fn main() effects { Console } {
  let d: dyn C + Send + Sync = S { n: 35 }
  let b: dyn B + Sync = d
  let a: dyn A + Send + Sync = d
  let other: dyn C = Other {}
  let xs: Array[dyn Base] = [d, X {}, up(d), other]
  let o: Option[dyn Base] = Some(d)
  let w = Wrap { inner: d }
  println(b.b())
  println(a.a())
  println(d.base(1))
  println(call(d))
  println(match o { Some(v) => v.base(3), None => 0 })
  println(w.inner.base(4))
  for x in xs { println(x.base(5)) }
  println(send(d).base(6))
  println(sync(d).base(7))
}
"#;

const GENERIC: &str = r#"
trait Base[T] { fn base(self: Self, v: T) -> T }
trait Show[T]: Base[T] { fn show(self: Self) -> T }
trait IntSub: Base[Int] { fn more(self: Self) -> Int }
struct S { n: Int }
impl Base[Int] for S { fn base(self: Self, v: Int) -> Int { self.n + v } }
impl Show[Int] for S { fn show(self: Self) -> Int { self.n } }
impl IntSub for S { fn more(self: Self) -> Int { 7 } }
fn up(s: dyn Show[Int]) -> dyn Base[Int] { s }
fn fixed(s: dyn IntSub) -> dyn Base[Int] { s }
fn main() effects { Console } {
  let d: dyn Show[Int] = S { n: 35 }
  println(up(d).base(7))
  println(fixed(S { n: 8 }).base(1))
}
"#;

// Review regressions: struct field shorthand, joins in either order and
// through blocks, a method name two supertraits declare, `_` parameters
// and an element of a tuple literal.
const MISC: &str = r#"
trait A { fn a(self: Self) -> Int }
trait C: A { fn c(self: Self) -> Int }
trait Left { fn tag(self: Self) -> Int }
trait Right { fn tag(self: Self) -> Int }
trait Leaf: Left + Right {}
trait W { fn calc(self: Self, _: Int, y: Int) -> Int }
trait WSub: W {}
struct S { n: Int }
impl A for S { fn a(self: Self) -> Int { self.n } }
impl C for S { fn c(self: Self) -> Int { 0 } }
impl Left for S { fn tag(self: Self) -> Int { 1 } }
impl Right for S { fn tag(self: Self) -> Int { 2 } }
impl Leaf for S {}
impl W for S { fn calc(self: Self, _: Int, y: Int) -> Int { y + self.n } }
impl WSub for S {}
struct Wrap { inner: dyn A }
fn wrap(inner: dyn C) -> Wrap { Wrap { inner } }
fn left(x: dyn Leaf) -> dyn Left { x }
fn right(x: dyn Leaf) -> dyn Right { x }
fn w(x: dyn WSub) -> dyn W { x }
fn main() effects { Console } {
  let c: dyn C = S { n: 5 }
  let a: dyn A = S { n: 7 }
  let x = if true { c } else { a }
  let y = if false { a } else { c }
  let z = if true { a } else { c }
  let k = match 1 { 0 => a, _ => c }
  let q = match 1 { 0 => { c }, _ => { a } }
  let t: (dyn A, Int) = (c, 1)
  println(x.a() + y.a() + z.a() + k.a() + q.a() + t.0.a())
  println(wrap(c).inner.a())
  println(left(S { n: 0 }).tag() * 10 + right(S { n: 0 }).tag())
  println(w(S { n: 3 }).calc(100, 4))
}
"#;

// An unrelated generic trait keeps its declaration.
const MAPPER: &str = r#"
trait Mapper[T] { fn map(self: Self, x: T) -> T }
struct Inc {}
impl Mapper[Int] for Inc { fn map(self: Self, x: Int) -> Int { x + 1 } }
fn run_map[M: Mapper[Int]](m: M, x: Int) -> Int { m.map(x) }
trait Base[T] { fn base(self: Self, v: T) -> T }
trait Sub[T]: Base[T] { fn sub(self: Self) -> T }
struct S { n: Int }
impl Base[Int] for S { fn base(self: Self, v: Int) -> Int { self.n + v } }
impl Sub[Int] for S { fn sub(self: Self) -> Int { self.n } }
fn up(s: dyn Sub[Int]) -> dyn Base[Int] { s }
fn main() effects { Console } {
  println(run_map(Inc {}, 41))
  println(up(S { n: 40 }).base(2))
}
"#;

const BOUNDED: &str = r#"
trait Base[T: Eq] { fn base(self: Self, v: T) -> T }
trait Sub[T: Eq]: Base[T] { fn sub(self: Self) -> T }
struct S { n: Int }
impl Base[Int] for S { fn base(self: Self, v: Int) -> Int { self.n + v } }
impl Sub[Int] for S { fn sub(self: Self) -> Int { self.n } }
fn up(s: dyn Sub[Int]) -> dyn Base[Int] { s }
fn main() effects { Console } { println(up(S { n: 40 }).base(2)) }
"#;

// The traits, and a type in their signatures, come from another module.
const LIBMOD: &str = r#"module libmod

pub struct Item { pub n: Int }
pub fn item(n: Int) -> Item { Item { n } }
pub trait Base { fn take(self: Self, x: Item) -> Item }
pub trait Child: Base { fn c(self: Self) -> Int }
pub struct S { pub n: Int }
impl Base for S { fn take(self: Self, x: Item) -> Item { Item { n: x.n + self.n } } }
impl Child for S { fn c(self: Self) -> Int { 1 } }
"#;

const IMPORTS: [&str; 3] = [
    "import libmod.{Base, Child, S, item}\n\nfn up(x: dyn Child) -> dyn Base { x }\nfn main() effects { Console } { println(up(S { n: 40 }).take(item(2)).n) }\n",
    "import libmod\n\nfn up(x: dyn libmod.Child) -> dyn libmod.Base { x }\nfn main() effects { Console } { println(up(libmod.S { n: 40 }).take(libmod.item(2)).n) }\n",
    "import libmod as m\n\nfn up(x: dyn m.Child) -> dyn m.Base { x }\nfn main() effects { Console } { println(up(m.S { n: 40 }).take(m.item(2)).n) }\n",
];

const DIAMOND_MOD: &str = r#"module diamond_mod

pub trait Left { fn tag(self: Self, n: Int) -> Int }
pub trait Right { fn tag(self: Self, n: Int) -> Int }
pub trait Leaf: Left + Right {}
pub struct Target {}
impl Left for Target { fn tag(self: Self, n: Int) -> Int { 10 + n } }
impl Right for Target { fn tag(self: Self, n: Int) -> Int { 20 + n } }
impl Leaf for Target {}
impl Target {
  pub fn tags(l: dyn Left, r: dyn Right) -> Int { l.tag(2) * 100 + r.tag(3) }
}
"#;

const TARGETS: [&[&str]; 6] = [
    &["check"],
    &["run"],
    &["run", "--target", "native"],
    &["run", "--target", "jit"],
    &["run", "--target", "js"],
    &["run", "--target", "wasm-gc"],
];

fn imported_diamonds(root: &Path) {
    fs::write(root.join("diamond_mod.shiki"), DIAMOND_MOD).unwrap();
    let qualified = |import: &str, m: &str| {
        format!(
            r#"{import}
fn tags() -> Int {{
  let d: dyn {m}.Leaf = {m}.Target {{}}
  let l: dyn {m}.Left = d
  let r: dyn {m}.Right = d
  l.tag(2) * 100 + r.tag(3)
}}
"#
        )
    };
    // Only the parameter types of Target.tags name the two parents.
    // The generated forwarders need a fresh import alias for both.
    let selective = r#"import diamond_mod.{Leaf, Target}
fn tags() -> Int {
  let d: dyn Leaf = Target {}
  Target.tags(d, d)
}
"#;
    for code in [
        qualified("import diamond_mod", "diamond_mod"),
        qualified("import diamond_mod as dm", "dm"),
        selective.to_owned(),
    ] {
        let main = format!("{code}fn main() effects {{ Console }} {{ println(tags()) }}");
        for args in TARGETS {
            cli(root, args, &main, "1223\n");
        }
        let test = format!("{code}@test\nfn dispatch() {{ assert tags() == 1223 }}");
        cli(root, &["test"], &test, "");
    }
    fs::remove_file(root.join("diamond_mod.shiki")).unwrap();
}

fn cli(root: &Path, args: &[&str], code: &str, expected: &str) {
    let file = root.join("main.shiki");
    let out = run(root, args, code);
    if expected.starts_with("SHK-") {
        assert!(
            !out.status.success() && String::from_utf8_lossy(&out.stderr).contains(expected),
            "{args:?} expected {expected} for {code}: {out:?}"
        );
    } else {
        assert!(out.status.success(), "{args:?} {code}: {out:?}");
        if args[0] == "run" {
            assert_eq!(
                String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n"),
                expected,
                "{args:?}"
            );
        }
    }
    assert_eq!(fs::read_to_string(file).unwrap(), code);
}

fn run(root: &Path, args: &[&str], code: &str) -> std::process::Output {
    fs::write(root.join("main.shiki"), code).unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_shiki"));
    cmd.current_dir(root)
        .env_remove("SHIKI_FRONTEND")
        .env_remove("SHIKI_STAGE2_BIN")
        .env_remove("SHIKI_TEST_EMITTER")
        .env_remove("SHIKI_PIPELINE_TRACE")
        .env_remove("SHIKI_TEST_FORCE_LEGACY_FALLBACK")
        .env("SHIKI_TEST_CACHE", root.join("cache"));
    #[cfg(not(shiki_embedded_stage2))]
    cmd.env("SHIKI_STAGE2_BIN", root.join("stage1.exe"));
    cmd.args(args).arg("main.shiki").output().unwrap()
}

#[test]
fn object_coercions() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    #[cfg(not(shiki_embedded_stage2))]
    stage1::build(&root.join("stage1.exe"));
    let simple = format!(
        "{SIMPLE}\nfn main() effects {{ Console }} {{ println(up(S {{ n: 40 }}).base(2)) }}"
    );
    imported_diamonds(root);
    for args in TARGETS {
        cli(root, args, &simple, "42\n");
        cli(root, args, CHAIN, "shiki!\nshiki?\n");
        cli(
            root,
            args,
            DIAMOND,
            "55\n45\n36\n37\n38\n39\n40\n5\n40\n10\n41\n42\n",
        );
        cli(root, args, GENERIC, "42\n9\n");
        cli(root, args, MISC, "34\n5\n12\n7\n");
        cli(root, args, MAPPER, "42\n42\n");
        cli(root, args, BOUNDED, "42\n");
        if args == ["check"] {
            // Stage 0 rejects the open bound itself (ADR 0161); Stage 2
            // checks it as it would without the object type.
            cli(
                root,
                args,
                &MAPPER.replace(
                    "fn run_map[M: Mapper[Int]](m: M, x: Int) -> Int",
                    "fn run_map[T, M: Mapper[T]](m: M, x: T) -> T",
                ),
                "",
            );
        }
        fs::write(root.join("libmod.shiki"), LIBMOD).unwrap();
        for code in IMPORTS {
            cli(root, args, code, "42\n");
        }
        fs::remove_file(root.join("libmod.shiki")).unwrap();
        for bad in [
            "fn bad(x: dyn Base) -> dyn Show { x }",
            "trait Unrelated {} fn bad(x: dyn Show) -> dyn Unrelated { x }",
            "fn bad(x: dyn Show) -> dyn Base + Send { x }",
            "fn bad(x: dyn Show + Send) -> dyn Base + Sync { x }",
            "fn bad(x: Array[dyn Show]) -> Array[dyn Base] { x }",
            "fn bad(x: Option[dyn Show]) -> Option[dyn Base] { x }",
            "fn bad(x: Map[String, dyn Show]) -> Map[String, dyn Base] { x }",
            "fn bad(x: (dyn Show, Int)) -> (dyn Base, Int) { x }",
        ] {
            cli(root, args, &format!("{simple}\n{bad}"), "SHK-T001");
        }
        cli(
            root,
            args,
            &format!("{GENERIC}\nfn bad(x: dyn Show[Int]) -> dyn Base[String] {{ x }}"),
            "SHK-T001",
        );
        for bad in [
            "trait Bad { fn copy(self: Self) -> Self } trait Child: Bad {} fn bad(x: dyn Child) -> dyn Bad { x } fn main() {}",
            "trait Bad { fn id[T](self: Self, x: T) -> T } trait Child: Bad {} fn bad(x: dyn Child) -> Int { 0 } fn main() {}",
            "trait Child: Eq {} fn bad(x: dyn Child) -> Int { 0 } fn main() {}",
        ] {
            cli(root, args, bad, "SHK-T007");
        }
    }
    // `shiki check` points into the source as written, not into the
    // elaborated or specialized one.
    for (code, start) in [
        (
            "trait Base { fn b(self: Self) -> Int }\ntrait Sub: Base {}\nfn up(x: dyn Sub) -> dyn Base { x }\nfn oops() -> Int { \"no\" }\n",
            111,
        ),
        (
            "trait Base[T] { fn base(self: Self, v: T) -> T }\ntrait Sub[T]: Base[T] { fn sub(self: Self) -> T }\nfn up(s: dyn Sub[Int]) -> dyn Base[Int] { s }\nfn oops(s: dyn Sub[Int]) -> Int { \"no\" }\n",
            177,
        ),
    ] {
        let out = run(root, &["check", "--format=json"], code);
        let text = String::from_utf8_lossy(&out.stderr).to_string()
            + &String::from_utf8_lossy(&out.stdout);
        let want = "\"line\":4,\"message\":\"expected Int, found String\"";
        let span = format!(
            "\"endByte\":{},\"file\":\"main.shiki\",\"startByte\":{start}",
            start + 8
        );
        assert!(
            !out.status.success() && text.contains(want) && text.contains(&span),
            "{code}: {out:?}"
        );
    }
    cli(
        root,
        &["run"],
        &format!("import std.math\n{simple}"),
        "42\n",
    );
    cli(
        root,
        &["test"],
        &format!("{SIMPLE}\n@test\nfn answer() {{ assert up(S {{ n: 40 }}).base(2) == 42 }}"),
        "",
    );
    cli(
        root,
        &["test"],
        &format!(
            "{SIMPLE}\n@before_each\nfn setup() -> Int {{ 40 }}\n@test\nfn answer(n: Int) {{ assert up(S {{ n: n }}).base(2) == 42 }}"
        ),
        "",
    );
}
