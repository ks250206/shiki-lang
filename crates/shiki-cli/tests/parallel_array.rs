//! ADR 0327. Exercise actual command routes, including the embedded frontend.
use std::process::{Command, Output};

fn invoke(source: &str, args: &[&str]) -> Output {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("main.shiki");
    std::fs::write(&path, source).unwrap();
    Command::new(env!("CARGO_BIN_EXE_shiki"))
        .args(args)
        .arg(path)
        .output()
        .unwrap()
}

const PROGRAM: &str = r#"
fn compute(xs: Array[Int]) -> Int {
  let bias = 1
  let ys = xs.par_map(fn(x) { x + bias }).par_filter(fn(x) { x % 2 == 0 })
  ys.par_reduce(7, fn(a, b) { a - b })
}
fn main() effects { Console } {
  let mut xs: Array[Int] = []
  println(compute(xs))
  for i in 0..<10001 {
    xs = xs.push(i)
    if i == 0 || i == 16 { println(compute(xs)) }
  }
  println(compute(xs))
  let mut words: Array[String] = []
  for i in 0..<513 { words = words.push("x") }
  println(words.par_reduce("!", fn(a, b) { a + "(" + b + ")" }))
  println(Parallel.reduce(Parallel.filter(Parallel.map([2, 5, 4], fn(x) { x * 2 }), fn(x) { x > 5 }), 0, fn(a, b) { a * 10 + b }))
}
"#;

fn verify(target: &[&str]) {
    let output = invoke(PROGRAM, target);
    assert!(
        output.status.success(),
        "{target:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let leaf = format!("x{}", "(x)".repeat(255));
    let expected = format!("7\n7\n75\n1214527\n!({leaf}({leaf})(x))\n108\n");
    assert_eq!(output.stdout, expected.as_bytes());
}

#[test]
fn ordered_and_fixed_tree() {
    verify(&["run"]);
}

#[test]
fn host_test_and_named_callback() {
    let out = invoke(
        r#"
fn twice(x: Int) -> Int { x * 2 }

@test
fn array_test() {
  assert [3, 2, 1].par_map(twice) == [6, 4, 2]
}
"#,
        &["test"],
    );
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn parallel_diagnostics() {
    for (body, code) in [
        ("xs.par_map(fn(x) { println(x)\nx })", "SHK-E001"),
        ("xs.par_map(fn(x) { let v = cell\nx })", "SHK-T007"),
        ("xs.par_map(fn(x) { cell })", "SHK-T007"),
    ] {
        let source = format!(
            "fn f(xs: Array[Int]) effects {{ State, Console }} {{\nlet cell = Cell.new(1)\nlet result = {body}\n}}"
        );
        let out = invoke(&source, &["check"]);
        let error = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success() && error.contains(code),
            "{body}: {error}"
        );
    }
}

// Both sites trap with SHK-R002. The source location distinguishes
// element 2 from element 4 and all the later, independently failing leaves.
const TRAP: &str = r#"fn main() effects { Console } {
  let mut xs = [10, 20, 0, 30, 0]
  let mut indices: Array[Int] = []
  for i in 0..<4096 {
    indices = indices.push(i)
    if i >= 5 { xs = xs.push(0) }
  }
  let ys = indices.par_map(fn(i) {
    if i >= 4 { return 200 / xs[i] }
    100 / xs[i]
  })
  println(ys.len())
}
"#;

fn trap(target: &[&str]) {
    let output = invoke(TRAP, target);
    let error = String::from_utf8_lossy(&output.stderr);
    let line = TRAP.lines().position(|s| s.contains("100 / xs")).unwrap() + 1;
    assert!(
        !output.status.success()
            && error.contains("SHK-R002")
            && error.contains(&format!(":{line}:5:")),
        "{target:?}: {error}"
    );
}

#[test]
fn earliest_trap() {
    for _ in 0..3 {
        trap(&["run"]);
    }
}

#[test]
#[ignore = "requires Node and the WASI and native toolchains"]
fn cross_target() {
    for name in ["native", "jit", "js", "wasm", "wasm-gc"] {
        let args = ["run", "--target", name];
        verify(&args);
        trap(&args);
    }
}
