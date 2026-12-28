//! ADR 0370. Derivatives on the three Wasm targets against the interpreter.
//!
//! Every program checks itself with `assert`: against analytic values and
//! against central differences. So a wrong number fails on whichever side
//! computes it, and equal output of two failed runs is no success.
use super::support::{Guest, guests, success};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const TARGETS: [&str; 3] = ["wasm-gc", "wasm", "wasip2"];
const WASMTIME: &str = "gc=y,function-references=y,exceptions=y,max-wasm-stack=8388608";

macro_rules! program {
    ($name:literal) => {
        include_str!(concat!("autodiff/", $name, ".shiki"))
    };
}

/// Programs that end normally, and the targets that support them.
const PROGRAMS: [(&str, &str, &[&str]); 11] = [
    ("scalar", program!("scalar"), &TARGETS),
    ("second_order", program!("second_order"), &TARGETS),
    ("tensor", program!("tensor"), &TARGETS),
    ("training", program!("training"), &TARGETS),
    ("scaled", program!("scaled"), &TARGETS),
    ("angles", program!("angles"), &TARGETS),
    ("callbacks", program!("callbacks"), &TARGETS),
    ("limits", program!("limits"), &TARGETS),
    ("dbg", program!("dbg"), &TARGETS),
    // `wasip2` has no complex numbers yet, with or without a derivative.
    ("complex", program!("complex"), &["wasm-gc", "wasm"]),
    ("memory", program!("memory"), &["wasm-gc"]),
];

fn run(guest: &Guest, action: &str, target: &str, flags: &[&str]) -> Output {
    let mut cmd = guest.command(env!("CARGO_BIN_EXE_shiki"));
    cmd.args([action, "main.shiki", "--target", target]);
    if target != "interpreter" {
        cmd.args(["--pipeline", "core"]);
    }
    cmd.args(flags).output().unwrap()
}

/// Both backends print the shortest digits of nearly the same numbers: the
/// WASI printer and the transcendental functions may differ in the last place.
fn matches(expected: &str, actual: &str) -> bool {
    let split = |text: &str| {
        let mut words = vec![];
        let mut numbers = vec![];
        for word in text.split_inclusive([' ', ',', '(', ')', '[', ']', '\n']) {
            let end = word.trim_end_matches([' ', ',', '(', ')', '[', ']', '\n']);
            match end.parse::<f64>() {
                Ok(x) if !end.is_empty() => {
                    numbers.push(x);
                    words.push(word[end.len()..].to_owned());
                }
                _ => words.push(word.to_owned()),
            }
        }
        (words, numbers)
    };
    let ((a, x), (b, y)) = (split(expected), split(actual));
    a == b
        && x.len() == y.len()
        && x.iter()
            .zip(&y)
            .all(|(x, y)| x == y || (x - y).abs() <= 1e-10 * x.abs().max(1.))
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).replace("\r\n", "\n")
}

/// Everything a program shows: its output, then the lines of `dbg!`.
fn shown(out: &Output) -> String {
    let error = text(&out.stderr);
    let traces = error
        .lines()
        .filter(|line| line.starts_with("[main.shiki:"));
    text(&out.stdout) + &traces.map(|line| format!("{line}\n")).collect::<String>()
}

/// Check the targets at the same time. They are independent processes.
fn each_target(targets: &[&str], check: impl Fn(&str) + Sync) {
    std::thread::scope(|scope| {
        for target in targets {
            let check = &check;
            scope.spawn(move || check(target));
        }
    });
}

/// A program that succeeds: exit code 0 and the same output on both sides.
fn compare(name: &str) {
    let (_, source, targets) = PROGRAMS.into_iter().find(|p| p.0 == name).unwrap();
    compare_source(source, targets);
}

fn compare_source(source: &str, targets: &[&str]) {
    for guest in guests() {
        guest.source(source);
        let want = shown(&success(run(&guest, "run", "interpreter", &[])));
        each_target(targets, |target| {
            let got = shown(&success(run(&guest, "run", target, &[])));
            assert!(matches(&want, &got), "{target}: {want}\n{got}");
        });
    }
}

/// A program that traps: a failure at `place` and the same output on both sides.
fn compare_trap(source: &str, targets: &[&str], place: &str) {
    for guest in guests() {
        guest.source(source);
        let trapped = |target: &str| {
            let out = run(&guest, "run", target, &[]);
            let error = text(&out.stderr);
            assert!(!out.status.success(), "{target}: {out:?}");
            assert!(error.contains(place), "{target}: {error}");
            text(&out.stdout)
        };
        let want = trapped("interpreter");
        each_target(targets, |target| {
            let got = trapped(target);
            assert!(matches(&want, &got), "{target}: {want}\n{got}");
        });
    }
}

#[test]
fn scalar_gradients() {
    compare("scalar");
}

#[test]
fn second_order_and_nested_gradients() {
    compare("second_order");
}

#[test]
fn tensor_gradients() {
    compare("tensor");
}

#[test]
fn tensor_training_loop() {
    // Full Tensor-in-AD training loop (#645 x #646) across Interpreter and all Wasm targets.
    compare("training");
    // Parameter-update loop mixing `value_and_grad` with non-AD Tensor ops (`p - g * 0.1`)
    // across Interpreter, Native, and all Wasm targets.
    let portable = r#"fn main() effects { Console } {
  let mut p = Tensor[F64, 2]([0.0, 0.0])
  let lr = 0.1
  let mut prev = 1.0e9
  for step in 0..<8 {
    let cur = p.data()
    let (loss, g) = match cur.value_and_grad(fn(v: Array[F64]) -> F64 {
      let a = v[0] - 2.0
      let b = v[1] + 1.5
      a * a + b * b
    }) {
      Ok(pair) => pair,
      Err(e) => { println(e); assert false; (0.0, [0.0, 0.0]) },
    }
    assert loss < prev
    prev = loss
    p = p - Tensor[F64, 2](g) * lr
    if step == 0 || step == 7 {
      println((step, loss))
    }
  }
  println(p.data())
}
"#;
    compare_source(portable, &["native", "wasm-gc", "wasm", "wasip2"]);
}

#[test]
fn scaled_curves_stay_in_range() {
    compare("scaled");
}

// The evaluator of the interpreter loses this curve, so only the assertions
// of the program decide.
#[test]
fn a_nested_scaled_curve_is_exact() {
    for guest in guests() {
        guest.source(include_str!("autodiff/nested_scaled.shiki"));
        each_target(&TARGETS, |target| {
            success(run(&guest, "run", target, &[]));
        });
    }
}

#[test]
fn large_angles_keep_their_quadrant() {
    compare("angles");
}

#[test]
fn only_callbacks_that_reach_a_derivative_are_lifted() {
    compare("callbacks");
}

#[test]
fn too_many_inputs_are_an_error_value() {
    compare("limits");
}

#[test]
fn debug_output_appears_once() {
    compare("dbg");
}

#[test]
fn complex_transforms() {
    compare("complex");
}

#[test]
fn documented_examples() {
    for source in [
        include_str!("../../../../examples/tensor_grad.shiki"),
        include_str!("../../../../examples/curvature.shiki"),
    ] {
        compare_source(source, &TARGETS);
    }
}

/// Node before 24 cannot load a module that catches traps.
fn node_catches() -> bool {
    let node = Command::new("node").arg("--version").output();
    node.is_ok_and(|out| {
        text(&out.stdout)
            .trim_start_matches('v')
            .split('.')
            .next()
            .and_then(|major| major.parse::<u32>().ok())
            .is_some_and(|major| major >= 24)
    })
}

#[test]
fn a_trap_leaves_no_tape_for_the_cleanup() {
    compare_trap(
        include_str!("autodiff/trap.shiki"),
        &TARGETS[usize::from(!node_catches())..],
        "main.shiki:5:10: error[SHK-R003]: assertion failed",
    );
}

// All tapes together need hundreds of megabytes, a single one about one.
#[test]
fn repeated_gradients_stay_within_a_small_heap() {
    compare("memory");
    let limited = format!("{WASMTIME},max-memory-size=67108864");
    for guest in guests() {
        guest.source(program!("memory"));
        let want = text(&success(run(&guest, "run", "interpreter", &[])).stdout);
        for target in ["wasm", "wasip2"] {
            success(run(&guest, "build", target, &["-o", "guest.wasm"]));
            let out = success(guest.standalone(&["-W", &limited]).output().unwrap());
            let got = text(&out.stdout);
            assert!(matches(&want, &got), "{target}: {want}\n{got}");
        }
    }
}

/// A program that no Wasm target can build, and the source text, line and
/// column of the operation in the way.
struct Refusal {
    name: &'static str,
    source: &'static str,
    file: &'static str,
    code: &'static str,
    at: (u64, u64),
    feature: &'static str,
}

const HALF: &str = "differentiation of a tensor of this element type";

// `lib.shiki` lies next to every program, only the last one imports it.
const LIBRARY: &str = r#"module lib
// 位置は文字で数える
pub fn loss(a: Tensor[F64, 1, 1]) -> F64 {
  let b = Tensor[F64, 1]([1.0]); let 解 = a.solve(b); 解.unwrap().sum()
}
"#;

const REFUSALS: [Refusal; 8] = [
    Refusal {
        name: "solve",
        source: r#"fn main() effects { Console } {
  let b = Tensor[F64, 1]([1.0])
  println(1.0.grad(fn(x: F64) { Tensor[F64, 1, 1]([x]).solve(b).unwrap().sum() }))
}
"#,
        file: "main.shiki",
        code: "Tensor[F64, 1, 1]([x]).solve(b)",
        at: (3, 33),
        feature: "differentiation of tensor.solve",
    },
    Refusal {
        name: "least_squares",
        source: r#"fn loss(a: Tensor[F64, 2, 1]) -> F64 {
  let b = Tensor[F64, 2]([1.0, 2.0])
  match a.least_squares(b) {
    Ok(x) => x.sum(),
    Err(_) => 0.0,
  }
}

fn main() effects { Console } {
  println(Tensor[F64, 2, 1]([1.0, 3.0]).grad(loss).unwrap().data())
}
"#,
        file: "main.shiki",
        code: "a.least_squares(b)",
        at: (3, 9),
        feature: "differentiation of tensor.least_squares",
    },
    Refusal {
        name: "F16 input",
        source: r#"fn main() effects { Console } {
  let t = Tensor[F16, 2]([1.0, 2.0])
  println(t.grad(fn(p: Tensor[F16, 2]) { (p * p).sum() }).unwrap().data())
}
"#,
        file: "main.shiki",
        code: "t.grad(fn(p: Tensor[F16, 2]) { (p * p).sum() })",
        at: (3, 11),
        feature: HALF,
    },
    Refusal {
        name: "BF16 constant",
        source: r#"fn main() effects { Console } {
  println(2.0.grad(fn(x: F64) {
    let t = Tensor[BF16, 1]([1.5])
    t.sum() * x
  }))
}
"#,
        file: "main.shiki",
        code: "Tensor[BF16, 1]([1.5])",
        at: (3, 13),
        feature: HALF,
    },
    Refusal {
        name: "BF16 input",
        source: r#"fn main() effects { Console } {
  let t = Tensor[BF16, 2]([1.0, 2.0])
  println(t.hvp(fn(p: Tensor[BF16, 2]) { (p * p).sum() }, t).unwrap().data())
}
"#,
        file: "main.shiki",
        code: "t.hvp(fn(p: Tensor[BF16, 2]) { (p * p).sum() }, t)",
        at: (3, 11),
        feature: HALF,
    },
    Refusal {
        name: "handler",
        source: r#"effect Log(msg: String)

fn work(x: F64) -> F64 effects { Log } {
  Log("step")
  x * x
}

fn main() effects { Console } {
  println(2.0.grad(fn(x: F64) {
    Log.handle(fn() effects { Log } { work(x) }, fn(msg: String) { () })
  }))
}
"#,
        file: "main.shiki",
        code: "Log.handle(fn() effects { Log } { work(x) }, fn(msg: String) { () })",
        at: (10, 5),
        feature: "an effect handler in a differentiated function",
    },
    Refusal {
        name: "trait object",
        source: r#"trait Shape { fn area(self: Self) -> F64 }
struct Square { side: F64 }
impl Shape for Square { fn area(self: Self) -> F64 { self.side * self.side } }

fn main() effects { Console } {
  let shape: dyn Shape = Square { side: 3.0 }
  println(2.0.grad(fn(x: F64) { x * shape.area() }))
}
"#,
        file: "main.shiki",
        code: "fn(x: F64) { x * shape.area() }",
        at: (7, 20),
        feature: "a trait object that a differentiated function captures",
    },
    Refusal {
        name: "imported module",
        source: r#"import lib
fn main() effects { Console } {
  println(Tensor[F64, 1, 1]([2.0]).grad(lib.loss).unwrap().data())
}
"#,
        file: "lib.shiki",
        code: "a.solve(b)",
        at: (4, 42),
        feature: "differentiation of tensor.solve",
    },
];

/// The compiler reports one JSON object with the exact place, and no artifact.
fn refused(refusal: &Refusal, target: &str, dir: &Path, build: &mut Command) {
    let name = format!("{} on {target}", refusal.name);
    let artifact = dir.join(format!("{target}.wasm"));
    let out = build
        .args(["--format", "json", "-o"])
        .arg(&artifact)
        .output()
        .unwrap();
    assert!(!out.status.success(), "{name}: {out:?}");
    assert!(!artifact.exists(), "{name}");
    let error = text(&out.stderr);
    let found: Vec<Value> = error
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .filter(|d: &Value| d["severity"] == "error")
        .collect();
    let [d] = &found[..] else {
        panic!("{name}: {out:?}")
    };
    assert_eq!(d["code"], "SHK-B001", "{name}: {d}");
    assert!(
        d["message"].as_str().unwrap().contains(refusal.feature),
        "{name}: {d}"
    );
    let source = if refusal.file == "lib.shiki" {
        LIBRARY
    } else {
        refusal.source
    };
    let start = source.find(refusal.code).unwrap();
    let file = Path::new(d["span"]["file"].as_str().unwrap()).file_name();
    assert_eq!(file.unwrap(), refusal.file, "{name}: {d}");
    assert_eq!(d["span"]["startByte"], start, "{name}: {d}");
    assert_eq!(
        d["span"]["endByte"],
        start + refusal.code.len(),
        "{name}: {d}"
    );
    let (line, column) = refusal.at;
    assert_eq!(d["line"], line, "{name}: {d}");
    assert_eq!(d["column"], column, "{name}: {d}");
    assert_eq!(d["endLine"], line, "{name}: {d}");
    let width = refusal.code.chars().count() as u64;
    assert_eq!(d["endColumn"], column + width, "{name}: {d}");
}

// Outside of the subset the build fails, at the operation, instead of a wrong
// result at run time. Fused Tensor operations have no source form on Wasm: the
// tests of `compiler/ad.shiki` cover those.
#[test]
fn unsupported_operations_are_refused_at_the_build() {
    for guest in guests() {
        guest.file("lib.shiki", LIBRARY);
        for refusal in &REFUSALS {
            guest.source(refusal.source);
            each_target(&TARGETS, |target| {
                let mut build = guest.command(env!("CARGO_BIN_EXE_shiki"));
                build.args(["build", "main.shiki", "--target", target]);
                build.args(["--pipeline", "core"]);
                refused(refusal, target, guest.dir.path(), &mut build);
            });
        }
    }
}

/// The Stage 2 compiler as a program of its own. CI keeps it next to the
/// capture that it embeds in the CLI. A run that expects Stage 2 must find it.
fn stage2() -> Option<PathBuf> {
    let separate = ["SHIKI_TEST_STAGE2", "SHIKI_STAGE2_BIN"]
        .into_iter()
        .find_map(std::env::var_os)
        .map(PathBuf::from)
        .or_else(|| {
            let capture = option_env!("SHIKI_STAGE2_DIR").map(PathBuf::from)?;
            let name = format!("stage2{}", std::env::consts::EXE_SUFFIX);
            Some(capture.parent()?.join("standalone").join(name))
        });
    let found = separate.as_ref().is_some_and(|path| path.is_file());
    assert!(
        found
            || separate.is_none()
                && !cfg!(shiki_embedded_stage2)
                && std::env::var_os("SHIKI_REQUIRE_WASI").is_none(),
        "missing the standalone Stage 2 {separate:?}; set SHIKI_TEST_STAGE2"
    );
    if !found {
        eprintln!("standalone Stage 2 unavailable");
    }
    separate.map(|path| std::path::absolute(path).unwrap())
}

/// Stage 2 without the CLI around it, so that nothing else can build the
/// program. The marker shows that it did not ask for a host either.
fn direct(guest: &Guest, compiler: &Path, target: &str) -> Command {
    let mut build = guest.command(compiler.to_str().unwrap());
    build
        .env("LD_LIBRARY_PATH", compiler.parent().unwrap())
        .env_remove("SHIKI_STAGE2_BIN")
        .env_remove("SHIKI_TEST_EMITTER")
        .env_remove("SHIKI_STAGE2_HANDOFF")
        .args(["build", "main.shiki", "--no-cache", "--target", target]);
    build
}

#[test]
fn standalone_stage2_builds_and_its_modules_run() {
    let Some(compiler) = stage2() else { return };
    // The seed of the CLI only computes the expected output.
    for guest in guests().take(1) {
        let dir = guest.dir.path();
        let host = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("src/backend/wasmgc/host.mjs")
            .to_str()
            .unwrap()
            .replace('\\', "/");
        let runner = include_str!("../../src/backend/wasmgc.js");
        assert!(runner.contains("\"./host.mjs\""));
        let url = format!("\"file:///{}\"", host.trim_start_matches('/'));
        guest.file("runner.mjs", &runner.replace("\"./host.mjs\"", &url));
        let nested = (
            "nested_scaled",
            include_str!("autodiff/nested_scaled.shiki"),
            &TARGETS[..],
        );
        for (name, source, targets) in PROGRAMS.into_iter().chain([nested]) {
            guest.source(source);
            let want = (name != "nested_scaled")
                .then(|| shown(&success(run(&guest, "run", "interpreter", &[]))));
            each_target(targets, |target| {
                let artifact = dir.join(format!("{name}-{target}.wasm"));
                let marker = dir.join(format!("{name}-{target}-handoff"));
                success(
                    direct(&guest, &compiler, target)
                        .env("SHIKI_STAGE2_HANDOFF", &marker)
                        .arg("-o")
                        .arg(&artifact)
                        .output()
                        .unwrap(),
                );
                assert!(!marker.exists(), "{name} on {target}: handoff");
                let bytes = std::fs::read(&artifact).unwrap();
                assert!(bytes.starts_with(b"\0asm"), "{name} on {target}");
                let trap = dir.join(format!("{name}-{target}-trap"));
                let mut host = if target == "wasm-gc" {
                    let mut node = guest.command("node");
                    node.arg("runner.mjs").arg(&artifact).arg(&trap);
                    node
                } else {
                    let mut wasmtime = guest.command("wasmtime");
                    wasmtime.args(["run", "-W", WASMTIME]).arg(&artifact);
                    wasmtime
                };
                let out = success(host.output().unwrap());
                // The Node runner reports a trap in this file, not by its code.
                let trapped = std::fs::read_to_string(&trap);
                assert!(trapped.is_err(), "{name} on {target}: {trapped:?}");
                let got = shown(&out);
                if let Some(want) = &want {
                    assert!(matches(want, &got), "{name} on {target}: {want}\n{got}");
                }
            });
        }
    }
}

#[test]
fn standalone_stage2_refuses_at_the_same_places() {
    let Some(compiler) = stage2() else { return };
    for guest in guests().take(1) {
        guest.file("lib.shiki", LIBRARY);
        for refusal in &REFUSALS {
            guest.source(refusal.source);
            each_target(&TARGETS, |target| {
                let mut build = direct(&guest, &compiler, target);
                refused(refusal, target, guest.dir.path(), &mut build);
            });
        }
    }
}
