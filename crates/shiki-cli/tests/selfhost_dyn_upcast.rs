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

fn cli(root: &Path, args: &[&str], code: &str, expected: &str) {
    let file = root.join("main.shiki");
    fs::write(&file, code).unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_shiki"));
    cmd.current_dir(root)
        .env_remove("SHIKI_FRONTEND")
        .env_remove("SHIKI_STAGE2_BIN")
        .env_remove("SHIKI_PIPELINE_TRACE")
        .env_remove("SHIKI_TEST_FORCE_LEGACY_FALLBACK")
        .env("SHIKI_TEST_CACHE", root.join("cache"));
    #[cfg(not(shiki_embedded_stage2))]
    cmd.env("SHIKI_STAGE2_BIN", root.join("stage1.exe"));
    let out = cmd.args(args).arg("main.shiki").output().unwrap();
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

#[test]
fn object_coercions() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    #[cfg(not(shiki_embedded_stage2))]
    stage1::build(&root.join("stage1.exe"));
    let simple = format!(
        "{SIMPLE}\nfn main() effects {{ Console }} {{ println(up(S {{ n: 40 }}).base(2)) }}"
    );
    for args in [
        &["check"][..],
        &["run"],
        &["run", "--target", "native"],
        &["run", "--target", "jit"],
        &["run", "--target", "js"],
        &["run", "--target", "wasm-gc"],
    ] {
        cli(root, args, &simple, "42\n");
        cli(root, args, CHAIN, "shiki!\nshiki?\n");
        cli(
            root,
            args,
            DIAMOND,
            "55\n45\n36\n37\n38\n39\n40\n5\n40\n10\n41\n42\n",
        );
        cli(root, args, GENERIC, "42\n9\n");
        for bad in [
            "fn bad(x: dyn Base) -> dyn Show { x }",
            "trait Unrelated {} fn bad(x: dyn Show) -> dyn Unrelated { x }",
            "fn bad(x: dyn Show) -> dyn Base + Send { x }",
            "fn bad(x: dyn Show + Send) -> dyn Base + Sync { x }",
            "fn bad(x: Array[dyn Show]) -> Array[dyn Base] { x }",
            "fn bad(x: Option[dyn Show]) -> Option[dyn Base] { x }",
        ] {
            cli(root, args, &format!("{simple}\n{bad}"), "SHK-T001");
        }
        cli(
            root,
            args,
            &format!("{GENERIC}\nfn bad(x: dyn Show[Int]) -> dyn Base[String] {{ x }}"),
            "SHK-T001",
        );
        cli(
            root,
            args,
            "trait Bad { fn copy(self: Self) -> Self } trait Child: Bad {} fn bad(x: dyn Child) -> dyn Bad { x } fn main() {}",
            "SHK-T007",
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
