//! ADR 0319. Exercise the distributed CLI, including the in-memory handoff.
#![cfg(not(target_family = "wasm"))]
#[cfg(not(shiki_embedded_stage2))]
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

const CRYPTO: &str = r#"import std.crypto
fn size(extra: Int = 1) -> Int { extra }
fn main() effects { Console } {
  let key: Array[Int] = [0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31]
  let nonce: Array[Int] = [1,2,3,4,5,6,7,8,9,10,11,12]
  let aad: Array[Int] = [9,8]
  let msg: Array[Int] = [65, 66, 67]
  let ct = crypto.aes256gcm_seal(key:, nonce:, aad:, plaintext: msg).unwrap()
  println(ct.len())
  println(size())
}
"#;
const FIXTURE: &str = r#"fn add(a: Int, b: Int = 10) -> Int { a + b }
@before_each
fn setup() {}
@test
fn t_named() { assert add(b: 5, a: 2) == 7
assert add(2) == 12 }
"#;
const GROUP: &str = r#"fn sub(a: Int, b: Int) -> Int { a - b }
fn main() effects { Console } {
  println((sub(b: 1, a: 5)))
  println(f"val={sub(b: 1, a: 5)}")
}
"#;
const ASYNC: &str = r#"async fn af(a: Int = 10, b: Int = 1) -> Int effects { Async } { a - b }
async fn main() effects { Async, Console } {
  let n = await af(b: 2, a: 5)
  println(n)
}
"#;
const TRANSITIVE: &str = r#"import factory
fn main() effects { Console } {
  let c = factory.make()
  println(c.bump())
}
"#;
const FACTORY: &str = r#"module factory
import nested.util
pub fn make() -> util.Counter { util.Counter { n: 10 } }
"#;
const UTIL: &str = r#"module nested.util
pub struct Counter { pub n: Int }
impl Counter { pub fn bump(self: Self, by: Int = 1) -> Int { self.n + by } }
pub struct Box[T] { pub v: T }
impl[T] Box[T] { pub fn create(v: T) -> Box[T] { Box { v } } }
"#;
const ASSOC: &str = r#"import nested.util
fn main() effects { Console } {
  let b = util.Box[Int].create(v: 42)
  println(b.v)
}
"#;
const GENERIC: &str = r#"fn empty_arr[T](xs: Array[T] = []) -> Array[T] { xs }
fn zero_len[T]() -> Int { empty_arr[T]().len() }
fn f[T](n: Int = zero_len[T]()) -> Int { n }
fn with_default[T: Default](x: T = T.default()) -> T { x }
fn main() effects { Console } {
  println(empty_arr[(Int, Int)]().len())
  println(f[Int]())
  println(with_default[Int]())
}
"#;
const SELF: &str = r#"struct Point { x: Int }
impl Point {
  fn zero() -> Point { Point { x: 0 } }
  fn other(self: Self, x: Self = Self.zero()) -> Int { x.x }
}
struct Box[T] { v: T }
impl[T] Box[T] {
  fn get(self: Self, other: Option[Self] = None) -> T { other.unwrap_or(self).v }
}
fn main() effects { Console } {
  println(Point.zero().other())
  let b = Box { v: 42 }
  println(b.get())
}
"#;
const TRAIT: &str = r#"trait Calc { fn sub(self: Self, a: Int, b: Int) -> Int }
struct S { base: Int }
impl Calc for S { fn sub(self: Self, a: Int, b: Int) -> Int { self.base + a - b } }
fn via(d: dyn Calc) -> Int { d.sub(b: 3, a: 5) }
fn main() effects { Console } {
  println(S { base: 10 }.sub(b: 3, a: 5))
  println(via(S { base: 10 }))
}
"#;

/// The receiver of `.=` is the place before it, which has no name to bind. The
/// key and the receiver come first, then the arguments in source order.
const REASSIGN: &str = r#"struct P { a: Int, b: Int }
impl P {
  fn mix(self: Self, a: Int, b: Int = 7, c: Int = 1) -> Self {
    P { a: self.a * 10 + a, b: self.b * 10 + b * c }
  }
  fn each(self: Self, f: fn(Int) -> Int, a: Int) -> Self { P { a: f(self.a), b: a } }
}
struct Box { p: P, ps: Map[String, Array[P]] }
fn step(n: Int) -> Int effects { Console } {
  print(f"<{n}>")
  n
}
fn may(n: Int) -> Result[Int, String] { if n > 0 { Ok(n) } else { Err("no") } }
fn show(p: P) effects { Console } { println(f" {p.a} {p.b}") }
fn early(n: Int) -> Result[P, String] {
  let mut p = P { a: 0, b: 0 }
  p .= mix(b: 1, a: may(n)?)
  Ok(p)
}
fn main() effects { Console } {
  let mut p = P { a: 1, b: 1 }
  p .= mix(b: 2, a: 3)
  p .= mix(c: 2, a: 3)
  show(p)
  let mut xs = [p, p]
  let old = xs
  xs[0] .= mix(b: 2, a: 3)
  xs[step(1)] .= mix(b: step(2), a: step(3))
  show(xs[1])
  show(xs[0])
  show(old[1])
  let mut m = Map.new().insert(1, p).insert(2, p)
  m[1] .= mix(b: 2, a: 3)
  m[step(2)] .= mix(c: step(4), a: step(5))
  show(m.get(1).unwrap())
  show(m.get(2).unwrap())
  let mut box = Box { p, ps: Map.new().insert("k", [p]) }
  box.p .= mix(b: step(1), a: 2)
  box.ps["k"][step(0)] .= mix(b: step(5), a: step(6)).mix(b: 1, a: step(7))
  show(box.p)
  show(box.ps.get("k").unwrap()[0])
  p = P { a: 1, b: 1 }
  p .= mix(1, 2).mix(b: step(6), a: step(7)).mix(b: step(8), a: 9)
  show(p)
  let mut q = 0
  q = 5
  p .= mix(b: q, a: q)
  p .= each(a: q, f: fn(x) { x + 1 })
  p .= mix(b: p.mix(b: step(1), a: 2).a, a: p.a)
  if q == 5 { p .= mix(b: step(3), a: 1) }
  show(p)
  show(p)
  println(f"{early(0).is_err()} {early(4).unwrap().a}")
}
"#;
const REASSIGN_OUT: &str = " 133 134
<1><2><3> 1333 1342
 1333 1342
 133 134
<2><4><5> 1333 1342
 1335 1368
<1><0><5><6><7> 1332 1341
 13367 13451
<6><7><8> 1179 1268
<1><3> 1297561 1180123
 1297561 1180123
true 4
";
/// A value that assigns a variable which a later one reads, and a literal that
/// takes the type of its parameter.
const REASSIGN_ORDER: &str = r#"struct P { a: Int, b: Int }
enum Way { Up, Down }
impl P {
  fn pick(self: Self, way: Way, by: I32, n: Int) -> Self {
    P { a: match way { Way.Up => 1, Way.Down => 2 }, b: if by == -2i32 { n } else { 0 } }
  }
  fn mix(self: Self, a: Int, b: Int) -> Self { P { a: self.a * 10 + a, b: self.b * 10 + b } }
  fn byte(self: Self, a: U8, b: Int) -> Self { P { a: self.a, b: if a == 4u8 { b } else { 0 } } }
}
fn main() effects { Console } {
  let mut p = P { a: 1, b: 1 }
  let mut q = 0
  p .= mix(b: { q = 5
  q }, a: q)
  println(f"{p.a} {p.b}")
  p .= byte(b: 9, a: 4)
  println(f"{p.a} {p.b}")
  p .= pick(n: { println("n")
    -1 }, way: .Down, by: -2)
  println(f"{p.a} {p.b}")
}
"#;

fn success(output: Output) -> String {
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout)
        .unwrap()
        .replace("\r\n", "\n")
}

#[test]
fn native_simd_traps_keep_written_positions_after_argument_binding() {
    let dir = tempfile::tempdir().unwrap();
    #[cfg(not(shiki_embedded_stage2))]
    let stage = std::env::var_os("SHIKI_TEST_STAGE2").unwrap_or_else(|| {
        let seed = dir.path().join("stage.exe");
        stage1::build(&seed);
        seed.into()
    });
    let source = r#"import std.math as math
fn sum4(n: Int = 2) -> Int { Simd.splat[Int, 4](n).reduce_add() }
fn quot(a: Int, b: Int) -> Int {
  let k = 100
  a / b
}
fn main() effects { Console } {
  println((sum4(), math.pi))
  println(quot(4, 0))
}
"#;
    for (body, code, column) in [
        ("a / b", "SHK-R002", 3),
        ("assert(b != 0)\n  a / b", "SHK-R003", 9),
    ] {
        fs::write(dir.path().join("main.shiki"), source.replace("a / b", body)).unwrap();
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_shiki"));
        #[cfg(not(shiki_embedded_stage2))]
        cmd.env("SHIKI_STAGE2_BIN", &stage);
        let out = cmd
            .current_dir(dir.path())
            .env_remove("SHIKI_FRONTEND")
            .env_remove("SHIKI_TEST_EMITTER")
            .args(["run", "main.shiki", "--target", "native", "--format=json"])
            .output()
            .unwrap();
        assert!(!out.status.success(), "{out:?}");
        let trap: serde_json::Value = serde_json::from_slice(&out.stderr).unwrap();
        assert_eq!(trap["code"], code, "{trap}");
        assert_eq!(trap["line"], 5, "{trap}");
        assert_eq!(trap["column"], column, "{trap}");
    }
}

#[test]
fn named_and_default_arguments() {
    let dir = tempfile::tempdir().unwrap();
    #[cfg(not(shiki_embedded_stage2))]
    let stage = dir.path().join("stage.exe");
    #[cfg(not(shiki_embedded_stage2))]
    stage1::build(&stage);
    let cli = |args: &[&str]| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_shiki"));
        cmd.env_remove("SHIKI_STAGE2_BIN")
            .env_remove("SHIKI_TEST_EMITTER");
        #[cfg(not(shiki_embedded_stage2))]
        cmd.env("SHIKI_STAGE2_BIN", &stage);
        cmd.current_dir(dir.path())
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
        assert!(!report.contains("__shikiArgdefault"), "{report}");
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&report).unwrap()["status"],
            "verified"
        );
    }
    fs::create_dir(dir.path().join("nested")).unwrap();
    fs::write(dir.path().join("nested/util.shiki"), UTIL).unwrap();
    fs::write(dir.path().join("factory.shiki"), FACTORY).unwrap();
    for (program, expected) in [
        (CRYPTO, "19\n1\n"),
        (GROUP, "4\nval=4\n"),
        (ASYNC, "3\n"),
        (TRANSITIVE, "11\n"),
        (ASSOC, "42\n"),
        (GENERIC, "0\n0\n0\n"),
        (SELF, "0\n42\n"),
        (TRAIT, "12\n12\n"),
        (REASSIGN, REASSIGN_OUT),
    ] {
        fs::write(&src, program).unwrap();
        success(cli(&["check", "main.shiki"]));
        assert_eq!(success(cli(&["run", "main.shiki"])), expected);
        for target in ["native", "jit", "js", "wasm-gc"] {
            let output = cli(&["run", "main.shiki", "--target", target]);
            if program == CRYPTO && target == "jit" && !output.status.success() {
                // JIT currently refuses the positional crypto program too.
                // Pin the backend diagnostic, so parser errors cannot pass.
                let error = String::from_utf8(output.stderr).unwrap();
                assert!(
                    error.contains("SHK-B001") && error.contains("core_unsupported: provider call"),
                    "{error}"
                );
                let positional = CRYPTO
                    .replace("key:, nonce:, aad:, plaintext: msg", "key, nonce, aad, msg")
                    .replace("extra: Int = 1", "extra: Int")
                    .replace("size()", "size(1)");
                fs::write(&src, positional).unwrap();
                let baseline = cli(&["run", "main.shiki", "--target", target]);
                let baseline = String::from_utf8(baseline.stderr).unwrap();
                // Both spellings must identify the user call, not std.wire.
                let named = error.strip_prefix("main.shiki:8:12: ");
                assert!(named.is_some(), "{error}");
                assert_eq!(baseline.strip_prefix("main.shiki:8:12: "), named);
                fs::write(&src, program).unwrap();
                continue;
            }
            assert_eq!(success(output), expected, "{target}: {program}");
        }
    }
    // The JIT has no U8, and wasm-gc no assignment inside an assignment.
    fs::write(&src, REASSIGN_ORDER).unwrap();
    for target in [None, Some("native"), Some("js")] {
        let mut args = vec!["run", "main.shiki"];
        args.extend(target.iter().flat_map(|t| ["--target", t]));
        assert_eq!(success(cli(&args)), "15 15\n15 9\nn\n2 -1\n", "{target:?}");
    }
    fs::write(
        &src,
        ASYNC.replace("await af(b: 2, a: 5)", "await (af(b: 2, a: 5))"),
    )
    .unwrap();
    assert_eq!(success(cli(&["run", "main.shiki"])), "3\n");
    fs::write(
        &src,
        TRAIT.replace(
            "S { base: 10 }.sub(b: 3, a: 5)",
            "Calc.sub(S { base: 10 }, b: 3, a: 5)",
        ),
    )
    .unwrap();
    assert_eq!(success(cli(&["run", "main.shiki"])), "12\n12\n");
    fs::write(&src, "fn add(a: Int,b: Int = 10) -> Int { a + b }\n@test(cases = [(2, 12), (3, 13)])\nfn example(a: Int, expected: Int) { assert add(a:) == expected }").unwrap();
    success(cli(&["test", "main.shiki"]));
    fs::write(&src, FIXTURE).unwrap();
    success(cli(&["test", "main.shiki"]));
    success(cli(&["test", "--timeout-ms", "3000", "main.shiki"]));
    fs::write(&src, FIXTURE.replace("@before_each", "")).unwrap();
    success(cli(&["test", "main.shiki", "--timeout-ms=3000"]));
    for call in [
        "print(x: 1)",
        "println(x: 1)",
        "eprintln(x: 1)",
        "format(x: 1)",
        r#""s".pad_start(x: 3, y: ' ')"#,
        r#""s".pad_end(x: 3, y: ' ')"#,
        r#""s".view(0, 1).contains(x: "s")"#,
    ] {
        fs::write(
            &src,
            format!("fn main() effects {{ Console }} {{ let value = {call} }}"),
        )
        .unwrap();
        let out = cli(&["check", "main.shiki"]);
        let err = String::from_utf8(out.stderr).unwrap();
        assert!(
            err.contains("SHK-T002")
                && err.contains("named arguments require a declaration with parameter names")
                && !err.contains("@argument:"),
            "{call}: {err}"
        );
    }
    for (input, code, span) in [
        (
            "trait T { fn f(self: Self, x: Int) } struct S {} impl T for S { fn f(self: Self, x: Int = 0) {} }",
            "SHK-P001",
            "=",
        ),
        (
            "struct S {} impl S { fn f(mut self: Self = S {}) {} }",
            "SHK-P001",
            "=",
        ),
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
