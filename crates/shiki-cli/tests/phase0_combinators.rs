// The CLI of these tests has no Stage 2, so their native builds ask for the
// deprecated bundle of the interpreter (ADR 0368). Machine code is compared
// with the interpreter by scripts/native_aot.py and the selfhost_* suites.
use std::{fs, process::Command};
use tempfile::tempdir;

fn shiki(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_shiki"))
        .args(args)
        .output()
        .unwrap()
}

fn run_all_targets(source: &str) -> String {
    let dir = tempdir().unwrap();
    let file = dir.path().join("main.shiki");
    fs::write(&file, source).unwrap();

    // Interpreter
    let interp = shiki(&["run", file.to_str().unwrap()]);
    assert!(
        interp.status.success(),
        "interpreter failed:\n{}",
        String::from_utf8_lossy(&interp.stderr)
    );
    let interp_out = String::from_utf8(interp.stdout).unwrap();

    // Native
    let native_bin = dir.path().join("main_native");
    let build_native = shiki(&[
        "build",
        file.to_str().unwrap(),
        "--target",
        "native",
        "--pipeline",
        "legacy",
        "-o",
        native_bin.to_str().unwrap(),
    ]);
    assert!(
        build_native.status.success(),
        "native build failed:\n{}",
        String::from_utf8_lossy(&build_native.stderr)
    );
    let native_run = Command::new(&native_bin).output().unwrap();
    assert!(
        native_run.status.success(),
        "native run failed:\n{}",
        String::from_utf8_lossy(&native_run.stderr)
    );
    let native_out = String::from_utf8(native_run.stdout).unwrap();
    assert_eq!(interp_out, native_out, "native output mismatch");

    // JavaScript (if Node.js is available)
    if Command::new("node").arg("--version").output().is_ok() {
        let js_out = dir.path().join("main.mjs");
        let build_js = shiki(&[
            "build",
            file.to_str().unwrap(),
            "--target",
            "js",
            "-o",
            js_out.to_str().unwrap(),
        ]);
        assert!(
            build_js.status.success(),
            "js build failed:\n{}",
            String::from_utf8_lossy(&build_js.stderr)
        );
        let node_run = Command::new("node").arg(&js_out).output().unwrap();
        assert!(
            node_run.status.success(),
            "js run failed:\n{}",
            String::from_utf8_lossy(&node_run.stderr)
        );
        let js_stdout = String::from_utf8(node_run.stdout).unwrap();
        assert_eq!(interp_out, js_stdout, "js output mismatch");
    }

    interp_out
}

fn check_fails(source: &str, expected_code: &str) {
    let dir = tempdir().unwrap();
    let file = dir.path().join("bad.shiki");
    fs::write(&file, source).unwrap();
    let out = shiki(&["check", file.to_str().unwrap()]);
    assert!(
        !out.status.success(),
        "expected check failure ({expected_code}) for:\n{source}"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains(expected_code),
        "expected {expected_code}, got:\n{stderr}"
    );
}

#[test]
fn combinators_laziness_effects_and_short_circuit_parity() {
    let source = r#"
struct Bomb {
  id: Int,
}

impl Default for Bomb {
  fn default() -> Bomb {
    panic("default should not be called")
  }
}

struct Boxed[T] {
  value: T,
}

impl[T: Default] Default for Boxed[T] {
  fn default() -> Boxed[T] {
    Boxed { value: T.default() }
  }
}

struct Config {
  port: Int,
}

impl Default for Config {
  fn default() -> Config {
    Config { port: 9000 }
  }
}

fn main() effects { Console } {
  // unwrap_or_default is lazy on Some/Ok and supports generic wrappers & deferred inference
  let ok_bomb: Option[Bomb] = Some(Bomb { id: 7 })
  let res_bomb: Result[Bomb, String] = Ok(Bomb { id: 8 })
  println((ok_bomb.unwrap_or_default().id, res_bomb.unwrap_or_default().id))

  let empty_box: Option[Boxed[Int]] = None
  println(empty_box.unwrap_or_default().value)

  let inferred: Config = None.unwrap_or_default()
  println(inferred.port)
  let deferred = None.unwrap_or_default()
  println(deferred + 1)

  let tup_none: Option[(Int, String)] = None
  println(tup_none.unwrap_or_default())

  // map_or_else is lazy and effect-polymorphic (mixed pure + Console)
  let s: Option[Int] = Some(3)
  let n: Option[Int] = None
  let a = s.map_or_else(
    fn() effects { Console } { println("fallback-s"); 0 },
    fn(x: Int) effects { Console } { println("some"); x + 1 },
  )
  let b = n.map_or_else(
    fn() effects { Console } { println("fallback-n"); 99 },
    fn(x: Int) { x + 1 },
  )
  let r_ok: Result[Int, String] = Ok(4)
  let r_err: Result[Int, String] = Err("oops")
  let c = r_ok.map_or_else(
    fn(e: String) effects { Console } { println(e); 0 },
    fn(x: Int) { x * 2 },
  )
  let d = r_err.map_or_else(
    fn(e: String) effects { Console } { println("err:" + e); -1 },
    fn(x: Int) { x * 2 },
  )
  println((a, b, c, d))

  // rfind and rposition search from back, short-circuit, and are effect-polymorphic
  let rf = [1, 2, 3, 4].iter().rfind(fn(x: Int) effects { Console } {
    println("rf:" + x.to_string())
    x == 3
  })
  let rp = [10, 20, 30, 20, 40].iter().rposition(fn(x: Int) effects { Console } {
    println("rp:" + x.to_string())
    x == 20
  })
  println((rf, rp))

  // rposition on large range runs lazily in O(1) without buffering
  println((0..<1000000000).rposition(fn(x: Int) { x == 999999999 }))
  // rposition after filter and skip returns front-relative index
  println((0..<10).skip(2).rposition(fn(x: Int) { x == 5 }))
  println((0..<10).filter(fn(x: Int) { x % 2 == 0 }).rposition(fn(x: Int) { x == 4 }))

  // try_for_each short-circuits and supports Console
  let t = [1, 2, 3, 4].iter().try_for_each(fn(x: Int) -> Result[Unit, Int] effects { Console } {
    println("tfe:" + x.to_string())
    if x == 2 { Err(x) } else { Ok(()) }
  })
  println(t)

  // intersperse is lazy (does not pull past take(1))
  let lazy = (0..<10)
    .map(fn(x: Int) { if x > 0 { panic("pulled too far") } else { x } })
    .intersperse(99)
    .take(1)
    .collect()
  println(lazy)

  // Nested Option[Option[Int]] flatten strips only one level
  let nested: Array[Option[Option[Int]]] = [Some(Some(1)), Some(None), None]
  println(nested.iter().flatten().collect())

  // try_collect with type annotation on empty iterator
  let empty_r: Result[Array[Int], String] = [].iter().try_collect()
  let empty_o: Option[Array[Int]] = [].iter().try_collect()
  let transposed_none: Result[Option[Int], String] = None.transpose()
  let transposed_err: Option[Result[Int, String]] = Err("e").transpose()
  println((empty_r, empty_o, transposed_none, transposed_err))
}
"#;
    let out = run_all_targets(source);
    let expected = "\
(7, 8)
0
9000
1
(0, \"\")
some
fallback-n
err:oops
(4, 99, 8, -1)
rf:4
rf:3
rp:40
rp:20
(Some(3), Some(3))
Some(999999999)
Some(3)
Some(2)
tfe:1
tfe:2
Err(2)
[0]
[Some(1), None]
(Ok([]), Some([]), Ok(None), Some(Err(\"e\")))
";
    assert_eq!(out, expected);
}

#[test]
fn combinators_generators_laziness_and_string_rfind_parity() {
    let source = r#"
generator fn gen_nums() -> Iterator[Int] {
  yield 10
  yield 20
  yield 30
}

generator fn gen_strict_one() -> Iterator[Int] {
  yield 10
  assert false
}

generator fn gen_results() -> Iterator[Result[Int, String]] {
  yield Ok(1)
  yield Err("stop")
  assert false
}

fn main() effects { Console } {
  // intersperse does not pull a second item for take(1)
  println(gen_strict_one().intersperse(0).take(1).collect())
  println(gen_nums().intersperse(0).take(2).collect())

  // try_collect short-circuits before resuming past Err
  println(gen_results().try_collect())

  // rfind and rposition on generator, empty iterator, and String.rfind parity
  println((
    gen_nums().rfind(fn(x: Int) { x < 25 }),
    gen_nums().rposition(fn(x: Int) { x == 20 }),
    gen_nums().rposition(fn(x: Int) { x == 99 }),
  ))
  let empty: Array[Int] = []
  println((
    empty.iter().rfind(fn(_x: Int) { true }),
    empty.iter().rposition(fn(_x: Int) { true }),
    "banana".rfind("na"),
  ))
}
"#;
    let out = run_all_targets(source);
    let expected = "\
[10]
[10, 0]
Err(\"stop\")
(Some(20), Some(1), None)
(None, None, Some(4))
";
    assert_eq!(out, expected);
}

#[test]
fn expect_err_traps_with_custom_message_on_all_targets() {
    let source = r#"
fn main() effects { Console } {
  let ok: Result[Int, String] = Ok(42)
  println(ok.expect_err("must be err"))
}
"#;
    let dir = tempdir().unwrap();
    let file = dir.path().join("trap.shiki");
    fs::write(&file, source).unwrap();

    // Interpreter
    let interp = shiki(&["run", file.to_str().unwrap()]);
    assert!(!interp.status.success());
    let err = String::from_utf8_lossy(&interp.stderr);
    assert!(
        err.contains("SHK-R003") && err.contains("must be err"),
        "{err}"
    );

    // Native
    let native_bin = dir.path().join("trap_native");
    let build_native = shiki(&[
        "build",
        file.to_str().unwrap(),
        "--target",
        "native",
        "--pipeline",
        "legacy",
        "-o",
        native_bin.to_str().unwrap(),
    ]);
    assert!(build_native.status.success());
    let native_run = Command::new(&native_bin).output().unwrap();
    assert!(!native_run.status.success());
    let err = String::from_utf8_lossy(&native_run.stderr);
    assert!(
        err.contains("SHK-R003") && err.contains("must be err"),
        "{err}"
    );

    // JS
    if Command::new("node").arg("--version").output().is_ok() {
        let js_out = dir.path().join("trap.mjs");
        let build_js = shiki(&[
            "build",
            file.to_str().unwrap(),
            "--target",
            "js",
            "-o",
            js_out.to_str().unwrap(),
        ]);
        assert!(build_js.status.success());
        let node_run = Command::new("node").arg(&js_out).output().unwrap();
        assert!(!node_run.status.success());
        let err = String::from_utf8_lossy(&node_run.stderr);
        assert!(
            err.contains("SHK-R003") && err.contains("must be err"),
            "{err}"
        );
    }
}

#[test]
fn combinators_static_type_errors() {
    // Missing Default impl on Option.unwrap_or_default
    check_fails(
        r#"
struct NoDef { x: Int }
fn main() {
  let o: Option[NoDef] = None
  let _ = o.unwrap_or_default()
}
"#,
        "SHK-T007",
    );
    // Missing Default impl on Result.unwrap_or_default
    check_fails(
        r#"
struct NoDef { x: Int }
fn main() {
  let r: Result[NoDef, String] = Err("e")
  let _ = r.unwrap_or_default()
}
"#,
        "SHK-T007",
    );
    // Missing T: Default bound in generic function
    check_fails(
        r#"
fn get[T](x: Option[T]) -> T {
  x.unwrap_or_default()
}
fn main() {}
"#,
        "SHK-T007",
    );
    // try_collect on non-Option/Result iterator
    check_fails(
        r#"
fn main() {
  let _ = [1, 2, 3].iter().try_collect()
}
"#,
        "SHK-T001",
    );
    // transpose on non-nested Option/Result
    check_fails(
        r#"
fn main() {
  let o: Option[Int] = Some(1)
  let _ = o.transpose()
}
"#,
        "SHK-T001",
    );
    // Unconstrained None.unwrap_or_default() reports SHK-T003 inference error
    check_fails(
        r#"
fn main() {
  let _x = None.unwrap_or_default()
}
"#,
        "SHK-T003",
    );
    // rposition overflow on 2^64 range traps cleanly with SHK-R001
    let dir = tempdir().unwrap();
    let file = dir.path().join("overflow.shiki");
    fs::write(
        &file,
        r#"
fn main() effects { Console } {
  println((Int.MIN..=Int.MAX).rposition(fn(x: Int) { x == Int.MAX }))
}
"#,
    )
    .unwrap();
    let out = shiki(&["run", file.to_str().unwrap()]);
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("SHK-R001"), "{err}");
}
