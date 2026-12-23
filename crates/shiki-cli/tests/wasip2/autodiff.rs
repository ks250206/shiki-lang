//! ADR 0370. Derivatives on the three Wasm targets against the interpreter.
//! The programs compare their results with central differences themselves.
use super::support::{Guest, guests, success};
use std::process::Output;

const TARGETS: [&str; 3] = ["wasm-gc", "wasm", "wasip2"];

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
            .all(|(x, y)| (x - y).abs() <= 1e-10 * x.abs().max(1.))
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).replace("\r\n", "\n")
}

/// Run one program everywhere. The targets are independent processes.
fn compare(source: &str, targets: &[&str]) {
    for guest in guests() {
        guest.source(source);
        let expected = run(&guest, "run", "interpreter", &[]);
        std::thread::scope(|scope| {
            for target in targets {
                let (guest, expected) = (&guest, &expected);
                scope.spawn(move || {
                    let out = run(guest, "run", target, &[]);
                    assert_eq!(
                        out.status.success(),
                        expected.status.success(),
                        "{target}: {out:?}"
                    );
                    let (want, got) = (text(&expected.stdout), text(&out.stdout));
                    assert!(matches(&want, &got), "{target}: {want}\n{got}");
                });
            }
        });
    }
}

#[test]
fn scalar_gradients() {
    compare(include_str!("autodiff/scalar.shiki"), &TARGETS);
}

#[test]
fn second_order_and_nested_gradients() {
    compare(include_str!("autodiff/second_order.shiki"), &TARGETS);
}

#[test]
fn tensor_gradients() {
    compare(include_str!("autodiff/tensor.shiki"), &TARGETS);
}

#[test]
fn documented_examples() {
    compare(
        include_str!("../../../../examples/tensor_grad.shiki"),
        &TARGETS,
    );
    compare(
        include_str!("../../../../examples/curvature.shiki"),
        &TARGETS,
    );
}

// `wasip2` has no complex numbers yet, with or without a derivative.
#[test]
fn complex_transforms() {
    compare(include_str!("autodiff/complex.shiki"), &["wasm-gc", "wasm"]);
}

#[test]
fn a_trap_leaves_no_tape_for_the_cleanup() {
    let source = include_str!("autodiff/trap.shiki");
    // Node before 24 cannot load a module that catches traps.
    let node = std::process::Command::new("node").arg("--version").output();
    let catches = node.is_ok_and(|out| {
        text(&out.stdout)
            .trim_start_matches('v')
            .split('.')
            .next()
            .and_then(|major| major.parse::<u32>().ok())
            .is_some_and(|major| major >= 24)
    });
    let targets = &TARGETS[usize::from(!catches)..];
    compare(source, targets);
    for guest in guests() {
        guest.source(source);
        for target in targets {
            let out = run(&guest, "run", target, &[]);
            let error = text(&out.stderr);
            assert!(
                error.contains("main.shiki:5:10: error[SHK-R003]: assertion failed"),
                "{target}: {error}"
            );
        }
    }
}

// All tapes together need hundreds of megabytes, a single one about one.
#[test]
fn repeated_gradients_stay_within_a_small_heap() {
    let source = include_str!("autodiff/memory.shiki");
    compare(source, &["wasm-gc"]);
    for guest in guests() {
        guest.source(source);
        let expected = text(&success(run(&guest, "run", "interpreter", &[])).stdout);
        for target in ["wasm", "wasip2"] {
            success(run(&guest, "build", target, &["-o", "guest.wasm"]));
            let out = success(
                guest
                    .standalone(&[
                        "-W",
                        "gc=y,function-references=y,exceptions=y,max-wasm-stack=8388608,max-memory-size=67108864",
                    ])
                    .output()
                    .unwrap(),
            );
            let got = text(&out.stdout);
            assert!(matches(&expected, &got), "{target}: {expected}\n{got}");
        }
    }
}

// Outside of the subset the build fails, at the operation, instead of a wrong
// result at run time.
#[test]
fn unsupported_operations_are_refused_at_the_build() {
    for guest in guests() {
        guest.source(
            r#"fn main() effects { Console } {
  let b = Tensor[F64, 1]([1.0])
  println(1.0.grad(fn(x: F64) { Tensor[F64, 1, 1]([x]).solve(b).unwrap().sum() }))
}"#,
        );
        for target in TARGETS {
            let out = run(&guest, "build", target, &["-o", "guest.wasm"]);
            let error = text(&out.stderr);
            assert!(!out.status.success(), "{target}");
            assert!(
                error.contains("SHK-B001") && error.contains("differentiation of tensor.solve"),
                "{target}: {error}"
            );
        }
    }
}
