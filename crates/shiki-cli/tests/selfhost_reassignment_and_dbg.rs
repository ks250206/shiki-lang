//! ADR 0321. Run against both the Rust adapter and packaged Stage 2.
#![cfg(not(target_family = "wasm"))]
use std::{
    fs,
    process::{Command, Output},
};
use tempfile::TempDir;

struct Case(TempDir);

impl Case {
    fn new(src: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("case.shiki"), src).unwrap();
        Self(dir)
    }
    fn command(&self, args: &[&str]) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_shiki"));
        c.current_dir(self.0.path())
            .env_remove("SHIKI_NO_DBG")
            .args(args);
        c
    }
    fn run(&self, args: &[&str]) -> Output {
        let out = self.command(args).output().unwrap();
        assert!(out.status.success(), "{args:?} {out:?}");
        out
    }
}

const TRACE: &str = r#"fn inc(x: Int) -> Int { dbg!(x + 1) }
fn mark(x: Int) -> Int effects { Console } {
  println(x)
  x
}
fn main() effects { Console } {
  dbg!()
  let pair = dbg!(mark(1), mark(2),)
  println(pair)
  println(inc(7))
}"#;

#[test]
fn exact_output_and_order() {
    let c = Case::new(TRACE);
    c.run(&["check", "case.shiki"]);
    for target in ["interpreter", "jit", "native", "js", "wasm-gc"] {
        let out = c.run(&["run", "case.shiki", "--target", target]);
        assert_eq!(out.stdout, b"1\n2\n(1, 2)\n8\n", "{target}");
        assert_eq!(
            String::from_utf8(out.stderr).unwrap(),
            "[case.shiki:7]\n[case.shiki:8] mark(1) = 1\n[case.shiki:8] mark(2) = 2\n[case.shiki:1] x + 1 = 8\n",
            "{target}"
        );
    }
}

#[test]
fn disabled_traces_still_evaluate() {
    let c = Case::new(TRACE);
    for target in ["interpreter", "jit", "native", "js", "wasm-gc"] {
        let out = c.run(&["run", "case.shiki", "--target", target, "--no-dbg"]);
        assert_eq!(out.stdout, b"1\n2\n(1, 2)\n8\n", "{target}");
        assert!(out.stderr.is_empty(), "{target} {out:?}");
    }
    let out = c
        .command(&["run", "case.shiki"])
        .env("SHIKI_NO_DBG", "1")
        .output()
        .unwrap();
    assert!(out.status.success() && out.stderr.is_empty(), "{out:?}");
    assert_eq!(out.stdout, b"1\n2\n(1, 2)\n8\n");
    fs::write(c.0.path().join("shiki.toml"),"[package]\nname=\"example\"\nversion=\"0.1.0\"\nedition=\"2026\"\n[build]\ndebug_trace=false\n").unwrap();
    let out = c.run(&["run", "case.shiki"]);
    assert!(out.stderr.is_empty(), "{out:?}");
    assert_eq!(out.stdout, b"1\n2\n(1, 2)\n8\n");
}

#[test]
fn snapshots_survive_reassignment() {
    let c = Case::new(
        r#"
struct Counter { n: Int }
impl Counter {
  fn step(self: Counter) -> Counter { Counter { n: self.n + 1 } }
}
struct Boxed { xs: Array[Int] }
fn main() effects { Console } {
  let mut xs = [1]
  let a = xs
  xs .= push(2).push(3)
  assert a == [1]
  assert xs == [1, 2, 3]
  let mut m: Map[String, Int] = Map.new()
  let b = m
  m .= insert("x", 4)
  assert b.len() == 0
  assert m.len() == 1
  let mut s: Set[Int] = Set.new()
  let c = s
  s .= insert(5)
  assert c.len() == 0
  assert s.len() == 1
  let mut text = " hi "
  let d = text
  text .= trim().to_uppercase()
  assert d == " hi "
  assert text == "HI"
  let mut counter = Counter { n: 1 }
  let e = counter
  counter .= step().step()
  assert e.n == 1
  assert counter.n == 3
  let mut box = Boxed { xs: [4] }
  let f = box
  box.xs .= push(5)
  assert f.xs == [4]
  assert box.xs == [4, 5]
  println(dbg!(xs, m, s, text, counter))
}
"#,
    );
    for target in ["interpreter", "js"] {
        let out = c.run(&["run", "case.shiki", "--target", target]);
        let text = String::from_utf8(out.stderr).unwrap();
        for expected in [
            "xs = [1, 2, 3]",
            "m = Map{\"x\": 4}",
            "s = Set{5}",
            "text = HI",
            "counter = Counter { n: 3 }",
        ] {
            assert!(text.contains(expected), "{target} {text}");
        }
    }
}

#[test]
fn affine_and_nested_expressions() {
    let c = Case::new(
        r#"affine struct Token { n: Int }
fn dbg(x: Int) -> Int { x }
fn main() {
  let t = Token { n: 4 }
  let moved = dbg!(t)
  assert moved.n == 4
  assert dbg!(dbg(dbg!(1 + 2))) == 3
  assert "dbg!(x) .=" == "dbg!(x) .="
}"#,
    );
    let out = c.run(&["run", "case.shiki"]);
    assert_eq!(
        String::from_utf8(out.stderr).unwrap(),
        "[case.shiki:5] t = Token { n: 4 }\n[case.shiki:7] 1 + 2 = 3\n[case.shiki:7] dbg(dbg!(1 + 2)) = 3\n"
    );
}

#[test]
fn host_handoff_and_effects() {
    let c = Case::new(
        "import std.math\nfn main() { let mut x = [1]; x .= push(2); assert dbg!(x.len()) == 2; assert math.pi() > 3.0 }",
    );
    let out = c.run(&["run", "case.shiki"]);
    assert_eq!(out.stderr, b"[case.shiki:2] x.len() = 2\n");
    let c = Case::new(
        "@before_each\nfn setup() -> Int { dbg!(42) }\n@test\nfn answer(n: Int) { let mut xs = [1]; xs .= push(n); assert xs[1] == 42 }",
    );
    c.run(&["test", "case.shiki", "--no-dbg"]);
    for (source, code) in [
        ("fn f() { let xs = [1]; xs .= push(2) }", "SHK-T004"),
        ("fn f() { let _ = dbg!(println(1)) }", "SHK-E001"),
    ] {
        let out = Case::new(source)
            .command(&["check", "case.shiki"])
            .output()
            .unwrap();
        assert!(
            !out.status.success() && String::from_utf8_lossy(&out.stderr).contains(code),
            "{out:?}"
        );
    }
}

#[test]
fn syntax_and_formatting() {
    if !cfg!(shiki_embedded_stage2) && std::env::var_os("SHIKI_STAGE2_BIN").is_none() {
        return;
    }
    let c = Case::new("fn f(){let mut xs=[1];xs.=push(2)}");
    c.run(&["fmt", "case.shiki"]);
    c.run(&["fmt", "--check", "case.shiki"]);
    assert!(
        fs::read_to_string(c.0.path().join("case.shiki"))
            .unwrap()
            .contains("xs .= push(2)")
    );
    for rhs in ["push", "2", "(push(1))"] {
        let out = Case::new(&format!("fn f() {{ let mut xs=[1]; xs .= {rhs} }}"))
            .command(&["check", "case.shiki"])
            .output()
            .unwrap();
        assert!(
            !out.status.success() && String::from_utf8_lossy(&out.stderr).contains("SHK-P001"),
            "{out:?}"
        );
    }
}

#[test]
fn projections_and_postfix_chains() {
    let case = Case::new(
        r#"
struct Container { n: Int }
impl Container {
  fn keep[T](self: Container, guard: T) -> Container { self }
  fn update(self: Container) -> Option[Container] { Some(Container { n: self.n + 1 }) }
}
fn demo() -> Option[Int] {
  let mut x = Container { n: 1 }
  x .= keep[Int](2)
  x .= update()?
  Some(x.n)
}
fn main() {
  let mut matrix = [[1]]
  let previous = matrix
  matrix[0] .= push(2)
  assert previous == [[1]]
  assert matrix == [[1, 2]]
  assert demo() == Some(2)
}
"#,
    );
    case.run(&["run", "case.shiki"]);
}

#[test]
fn runtime_suppression_keeps_built_artifacts_usable() {
    let c = Case::new("fn main() effects { Console } { println(dbg!(7)) }");
    for (target, file) in [("js", "app.mjs"), ("native", "app.exe")] {
        c.run(&["build", "case.shiki", "--target", target, "-o", file]);
        let path = c.0.path().join(file);
        let mut cmd = if target == "js" {
            let mut node = Command::new("node");
            node.arg(path);
            node
        } else {
            Command::new(path)
        };
        let enabled = cmd.env_remove("SHIKI_NO_DBG").output().unwrap();
        assert!(enabled.status.success(), "{enabled:?}");
        assert_eq!(enabled.stderr, b"[case.shiki:1] 7 = 7\n");
        let disabled = cmd.env("SHIKI_NO_DBG", "1").output().unwrap();
        assert!(
            disabled.status.success() && disabled.stderr.is_empty(),
            "{disabled:?}"
        );
        assert_eq!(disabled.stdout, b"7\n");
    }
}

#[test]
fn display_matches_across_targets() {
    let c = Case::new(
        r#"
struct Pair { a: Int, b: Bool }
enum Mode { On(Int), Off }
fn main() {
  let opt: Option[Int] = Some(1)
  let res: Result[Int, String] = Ok(2)
  let pair = Pair { a: 3, b: true }
  let tag = Mode.On(4)
  let _ = dbg!(1)
  let _ = dbg!(1.5)
  let _ = dbg!(false)
  let _ = dbg!('式')
  let _ = dbg!("hello")
  let _ = dbg!([1, 2])
  let _ = dbg!(opt)
  let _ = dbg!(res)
  let _ = dbg!((1, true))
  let _ = dbg!(pair)
  let _ = dbg!(tag)
}
"#,
    );
    let reference = c.run(&["run", "case.shiki"]);
    assert_eq!(
        String::from_utf8_lossy(&reference.stderr).lines().count(),
        11
    );
    for t in ["js", "native", "wasm-gc"] {
        let out = c.run(&["run", "case.shiki", "--target", t]);
        assert_eq!(
            String::from_utf8_lossy(&out.stderr),
            String::from_utf8_lossy(&reference.stderr),
            "{t}"
        );
    }
}

#[test]
fn await_continuation_and_disabled_build() {
    let c = Case::new(
        r#"struct Counter { n: Int }
impl Counter {
  async fn step(self: Counter) -> Counter effects { Async } { Counter { n: self.n + 1 } }
}
async fn main() effects { Async } {
  let mut value = Counter { n: 3 }
  value .= step().await
  assert value.n == 4
}"#,
    );
    c.run(&["run", "case.shiki"]);
    let c = Case::new(TRACE);
    c.run(&[
        "build",
        "case.shiki",
        "--target",
        "js",
        "--no-dbg",
        "-o",
        "quiet.mjs",
    ]);
    let out = Command::new("node")
        .arg(c.0.path().join("quiet.mjs"))
        .env_remove("SHIKI_NO_DBG")
        .output()
        .unwrap();
    assert!(out.status.success() && out.stderr.is_empty(), "{out:?}");
    assert_eq!(out.stdout, b"1\n2\n(1, 2)\n8\n");
}
