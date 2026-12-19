//! ADR 0319. Exercise the distributed CLI, including the in-memory handoff.
#![cfg(not(target_family = "wasm"))]
#[path = "selfhost/stage1.rs"]
mod stage1;

use std::{
    fs,
    process::{Command, Output},
};

const LIB: &str = r#"module util
fn port() -> Int { 80 }
pub fn connect(port: Int = port(), offset: Int = 1) -> Int { port + offset }
pub struct Counter { pub n: Int }
impl Counter {
  pub fn bump(self: Self, by: Int = 1) -> Int { self.n + by }
}
"#;

const PROGRAM: &str = r#"import util
fn log(x: Int) -> Int effects { Console } {
  println(x)
  x
}
fn sub(a: Int, b: Int) -> Int { a - b }
fn seal(key: Int, nonce: Int, aad: Int, plaintext: Int) -> Int {
  key + nonce + aad + plaintext
}
fn pad[T](xs: Array[T], extra: Array[T] = []) -> Int { xs.len() + extra.len() }
fn connect(port: Int = 80) -> Int { port }
fn greet(msg: String = "hello") -> String { msg }
struct Box[T] { value: T }
impl[T] Box[T] {
  fn create(value: T) -> Box[T] { Box { value } }
  fn size(self, k: Int = 1) -> Int { k }
}
struct Point { x: Int }
impl Point {
  fn make(x: Int = 3) -> Point { Point { x } }
}
fn main() effects { Console } {
  println(sub(b: log(1), a: log(2)))
  let key = 1
  let nonce = 2
  let aad = 3
  let msg = 4
  println(seal(key:, nonce:, aad:, plaintext: msg))
  println(pad[Int](xs: [1, 2]))
  println(pad([1], extra: [2, 3]))
  println(util.connect())
  println(util.connect(offset: 2, port: 90))
  let c = util.Counter { n: 5 }
  println(c.bump())
  println(c.bump(by: 4))
  let b = Box[Int].create(value: 42)
  println(b.value + b.size() + b.size(k: 2))
  println(Point.make().x + Point.make(x: 4).x)
  let name = "Ada"
  println(f"res={connect(port: 8080)}")
  println(greet(msg: f"hi {name}"))
  println(greet())
  println(match [1, 2, 3].slice(start: 1, end: 3) { Some(xs) => xs.len(), None => 0 })
}
"#;

fn success(output: Output) -> String {
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout)
        .unwrap()
        .replace("\r\n", "\n")
}

#[test]
fn named_and_default_arguments() {
    let dir = tempfile::tempdir().unwrap();
    let stage = dir.path().join("stage.exe");
    stage1::build(&stage);
    let cli = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_shiki"))
            .current_dir(dir.path())
            .env("SHIKI_STAGE2_BIN", &stage)
            .env_remove("SHIKI_FRONTEND")
            .env_remove("SHIKI_PIPELINE_TRACE")
            .env_remove("SHIKI_TEST_FORCE_LEGACY_FALLBACK")
            .args(args)
            .output()
            .unwrap()
    };
    let src = dir.path().join("main.shiki");
    let lib = dir.path().join("util.shiki");
    fs::write(&src, PROGRAM).unwrap();
    fs::write(&lib, LIB).unwrap();
    success(cli(&["check", "main.shiki"]));
    // No annotated functions. The prover reports "typed" with exit 1.
    let proof = cli(&["prove", "main.shiki", "--format=json"]);
    assert_eq!(proof.status.code(), Some(1), "{proof:?}");
    let report: serde_json::Value = serde_json::from_slice(&proof.stdout).unwrap();
    assert_eq!(report["status"], "typed");
    assert!(
        report["functions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["function"] == "util::connect")
    );
    let expected = "1\n2\n1\n10\n2\n3\n81\n92\n6\n9\n45\n7\nres=8080\nhi Ada\nhello\n2\n";
    assert_eq!(success(cli(&["run", "main.shiki"])), expected);
    for target in ["native", "jit", "js", "wasm-gc"] {
        eprintln!("checking {target}");
        assert_eq!(
            success(cli(&["run", "main.shiki", "--target", target])),
            expected
        );
    }
    assert_eq!(fs::read_to_string(&src).unwrap(), PROGRAM);
    assert_eq!(fs::read_to_string(&lib).unwrap(), LIB);
    fs::write(&src, "import util\n@test fn example(){let port=7\nassert util.connect(port:)==8\nassert util.connect()==81}").unwrap();
    success(cli(&["fmt", "main.shiki"]));
    success(cli(&["fmt", "--check", "main.shiki"]));
    success(cli(&["test", "main.shiki"]));
    fs::write(&src, "import std.geometry\nfn main() effects { Console } { println(geometry.vec2(y: 1.0, x: 2.0).x) }").unwrap();
    assert_eq!(success(cli(&["run", "main.shiki"])), "2\n");
    fs::write(&src, "import util.{connect}\nfn main() effects { Console } { let port = 999\nprintln(connect(offset: 2)) }").unwrap();
    assert_eq!(success(cli(&["run", "main.shiki"])), "82\n");
    if Command::new("z3").arg("-version").output().is_ok() {
        fs::write(
            &lib,
            "module util\npub fn choose(a: Int, b: Int = 10) -> Int\nensures result == a\n{ a }",
        )
        .unwrap();
        fs::write(
            &src,
            "import util\nfn caller() -> Int\nensures result == 12\n{ util.choose(a: 12) }",
        )
        .unwrap();
        let report = success(cli(&["prove", "main.shiki", "--format=json"]));
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&report).unwrap()["status"],
            "verified"
        );
    }
    for (input, code, span) in [
        (r#"extern "C" fn f(a: Int = 0) -> Int"#, "SHK-P001", "="),
        (
            "trait Test { fn foo(self: Self, a: Int = 1) }",
            "SHK-P001",
            "=",
        ),
        ("fn foo() { let g = fn(x: Int = 2) { x } }", "SHK-P001", "="),
        ("fn f(a: Int, b: Int) { f(a: 1, 2) }", "SHK-P001", "2"),
        ("fn f(a: Int) { f(unknown: 1) }", "SHK-T002", "unknown"),
        ("fn f(a: Int) { f(a: 1, a: 2) }", "SHK-T002", "a"),
        ("fn f(a: Int) { f(1, a: 2) }", "SHK-T002", "a"),
        ("fn f(a: Int) { f(1, 2) }", "SHK-T002", "f"),
        ("fn f(a: Int, b: Int) { f(b: 1) }", "SHK-T002", "f"),
        ("fn f(a: Int = false) {}", "SHK-T001", "false"),
        ("fn f(a: Int = 1, b: Int) {}", "SHK-P001", "b"),
        ("fn f(a: Int, b: Int = a) {}", "SHK-N001", "a"),
        (
            "fn f(g: fn(Int) -> Int) { let y = g(x: 1) }",
            "SHK-T002",
            "x",
        ),
        (
            "fn f(a: Unit = println(1)) effects { Console } {}",
            "SHK-E001",
            "println",
        ),
    ] {
        fs::write(&src, input).unwrap();
        let out = cli(&["check", "main.shiki", "--format=json"]);
        assert!(!out.status.success(), "{input}");
        let error: serde_json::Value = serde_json::from_slice(&out.stderr).unwrap();
        assert_eq!(error["code"], code, "{input}: {error}");
        let start = error["span"]["startByte"].as_u64().unwrap() as usize;
        let end = error["span"]["endByte"].as_u64().unwrap() as usize;
        assert_eq!(&input[start..end], span, "{input}: {error}");
    }
}
