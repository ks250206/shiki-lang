//! Issue #641. Traps, recursion and engine stacks of the three Wasm targets,
//! against the interpreter. Stage 0 always runs. Stage 2 runs when
//! `SHIKI_TEST_STAGE2`, `SHIKI_STAGE2_BIN` or an embedded Stage 2 is available.
#![cfg(not(target_family = "wasm"))]
#[path = "selfhost/emitter.rs"]
mod emitter;
use emitter::stage2;
use std::{
    fs,
    path::Path,
    process::{Command, Output},
    sync::atomic::{AtomicUsize, Ordering},
};

const TARGETS: [&str; 3] = ["wasm-gc", "wasm", "wasip2"];
const ENGINE: [&str; 5] = [
    "call stack exhausted",
    "Maximum call stack",
    "cast failure",
    "illegal cast",
    "wasm trap",
];
const FEATURES: &str = "gc=y,function-references=y,exceptions=y";

/// `main` prints before the trap and defers a line, so that every case shows
/// the output before the trap and one cleanup.
fn program(items: &str, body: &str) -> String {
    format!(
        "fn say(n: Int) -> Int effects {{ Console }} {{ println(n); n }}\n{items}\nfn main() effects {{ Console }} {{\n  println(\"start\")\n  defer {{ println(\"main cleanup\") }}\n{body}\n}}\n"
    )
}

fn tools() -> bool {
    let wasmtime = Command::new("wasmtime").arg("--version").output().is_ok();
    // `try_table` needs Node.js 24.
    let node = Command::new("node")
        .args(["-p", "process.versions.node.split('.')[0] >= 24"])
        .output()
        .is_ok_and(|out| out.stdout.starts_with(b"true"));
    if !(wasmtime && node) {
        assert!(
            std::env::var_os("SHIKI_REQUIRE_WASI").is_none(),
            "missing Wasmtime or Node.js 24"
        );
        eprintln!("Wasmtime or Node.js 24 unavailable");
    }
    wasmtime && node
}

fn stages() -> Vec<bool> {
    let stage2 = cfg!(shiki_embedded_stage2) || stage2().is_some();
    if stage2 {
        vec![true, false]
    } else {
        vec![true]
    }
}

fn command(dir: &Path, seed: bool, args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_shiki"));
    command.current_dir(dir).args(args);
    if seed {
        command
            .env("SHIKI_FRONTEND", "stage0")
            .env_remove("SHIKI_STAGE2_BIN");
    }
    if seed && !args.contains(&"interpreter") {
        emitter::compiled(&mut command);
    } else {
        command.env_remove("SHIKI_TEST_EMITTER");
    }
    if !seed && let Some(stage) = stage2() {
        command.env("SHIKI_STAGE2_BIN", stage);
    }
    command
}

fn shiki(dir: &Path, seed: bool, args: &[&str]) -> Output {
    command(dir, seed, args).output().unwrap()
}

/// Run `check` for every case on a few threads.
fn each<T: Sync>(cases: &[T], check: impl Fn(&T) + Sync) {
    let next = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                while let Some(case) = cases.get(next.fetch_add(1, Ordering::Relaxed)) {
                    check(case);
                }
            });
        }
    });
}

/// Every other test of this file emits with a compiled compiler/main.shiki
/// when one is available. Stage 0 interprets the same source. It must write
/// the same modules, so that those tests hold for it too.
#[test]
fn the_interpreted_emitter_writes_the_same_modules() {
    if !tools() {
        return;
    }
    let shiki = |dir: &Path, emitter: Option<&std::ffi::OsStr>, args: &[&str]| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_shiki"));
        command
            .current_dir(dir)
            .args(args)
            .env("SHIKI_FRONTEND", "stage0")
            .env("SHIKI_NO_CACHE", "1")
            .env_remove("SHIKI_STAGE2_BIN")
            .env_remove("SHIKI_TEST_EMITTER");
        if let Some(emitter) = emitter {
            command.env("SHIKI_TEST_EMITTER", emitter);
        }
        command.output().unwrap()
    };
    let build = |target| {
        [
            "build",
            "main.shiki",
            "--target",
            target,
            "-o",
            "guest.wasm",
        ]
    };
    let cases = [
        case("arithmetic", "", "  println(say(7) / say(0))"),
        case(
            "recursion and a cleanup",
            "fn f(n: Int) -> Int effects { Console } {\n  defer { if n < 3 { println(n) } }\n  1 + f(n + 1)\n}",
            "  println(f(0))",
        ),
        case(
            "tail call",
            "fn go(n: Int, a: Int) -> Int { if n == 0 { a } else { go(n - 1, a + n) } }",
            "  println(go(9998, 0))\n  println(go(9999, 0))",
        ),
        case(
            "panic in a cleanup",
            "",
            "  defer { panic(\"cleanup\") }\n  println([1, 2, 3][say(3)])",
        ),
    ];
    each(&cases, |(name, source)| {
        let engine = Engine::new(source);
        let dir = engine.dir.path();
        let expected = shiki(dir, None, &["run", "main.shiki", "--target", "interpreter"]);
        assert_eq!(expected.status.code(), Some(1), "{name}: {expected:?}");
        for target in ["wasm", "wasip2"] {
            let out = shiki(dir, None, &build(target));
            assert!(out.status.success(), "{name} {target}: {out:?}");
            let module = fs::read(dir.join("guest.wasm")).unwrap();
            let actual = engine.run(target, Some(8 << 20));
            assert_eq!(
                (actual.status.code(), &actual.stdout, &actual.stderr),
                (Some(1), &expected.stdout, &expected.stderr),
                "{name} {target}"
            );
            if let Some(stage) = stage2() {
                let out = shiki(dir, Some(&stage), &build(target));
                assert!(out.status.success(), "{name} {target}: {out:?}");
                let compiled = fs::read(dir.join("guest.wasm")).unwrap();
                assert!(module == compiled, "{name} {target}: the emitters differ");
            }
        }
    });
}

/// The tests of this file say something about generated code only if that code
/// ran. When the compiled emitter does not work, the CLI must not evaluate the
/// program, interpret the emitter or try the Rust one, which all print what
/// the test expects.
#[cfg(not(shiki_embedded_stage2))]
#[test]
fn a_broken_compiled_emitter_is_final() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    fs::write(dir.join("main.shiki"), program("", "")).unwrap();
    // Strict Core tries the Rust emitter for an F32 array as well.
    let lanes = "  let x: Array[F32] = [1.5.to_f32()]\n  println(x.len())";
    fs::write(dir.join("lanes.shiki"), program("", lanes)).unwrap();
    let missing = dir.join("missing");
    // No such file, a failure without a diagnostic, and output that is no
    // module. Where the last two do not exist, they are missing files too.
    for emitter in [missing.to_str().unwrap(), "false", "echo"] {
        for (file, target) in [
            ("main.shiki", "wasm"),
            ("main.shiki", "wasip2"),
            ("lanes.shiki", "wasm-gc"),
        ] {
            for pipeline in ["auto", "core"] {
                for command in ["run", "build"] {
                    let mut args = vec![command, file, "--target", target];
                    args.extend(["--no-cache", "--pipeline", pipeline]);
                    if command == "build" {
                        args.extend(["-o", "out.wasm"]);
                    }
                    let trace = dir.join("trace.jsonl");
                    let out = self::command(dir, true, &args)
                        .env("SHIKI_TEST_EMITTER", emitter)
                        .env("SHIKI_PIPELINE_TRACE", &trace)
                        .output()
                        .unwrap();
                    let label = format!("{emitter} {args:?}: {out:?}");
                    assert_eq!(out.status.code(), Some(1), "{label}");
                    assert!(out.stdout.is_empty(), "{label}");
                    let error = String::from_utf8_lossy(&out.stderr);
                    assert!(error.contains("error[SHK-B002]"), "{label}");
                    assert!(!dir.join("out.wasm").exists(), "{label}");
                    let routes = fs::read_to_string(&trace).unwrap_or_default();
                    assert!(!routes.contains("fallback"), "{routes}: {label}");
                    assert!(!routes.contains(r#""actualRoute":"core""#), "{label}");
                    let _ = fs::remove_file(trace);
                }
            }
        }
    }
}

/// The status, both streams and the JSON diagnostic equal the interpreter's.
/// Each target ran generated code, not the evaluator in its place.
fn parity(cases: &[(&str, String)]) {
    if !tools() {
        return;
    }
    each(cases, |(name, source)| {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("main.shiki"), source).unwrap();
        for format in [&[][..], &["--format=json"][..]] {
            let run = |seed, target| {
                let args = [&["run", "main.shiki", "--target", target], format].concat();
                let trace = dir.path().join("trace.jsonl");
                let mut command = command(dir.path(), seed, &args);
                command.env_remove("SHIKI_PIPELINE_TRACE");
                if target == "wasm" {
                    // `auto` may evaluate a program which the emitter refuses
                    // as a single file. Strict Core emits its package.
                    command.args(["--pipeline", "core"]);
                }
                if target != "interpreter" {
                    command.env("SHIKI_PIPELINE_TRACE", &trace);
                }
                let out = command.output().unwrap();
                if target != "interpreter" {
                    let label = format!("{name} {target} stage0={seed}: {out:?}");
                    let routes = fs::read_to_string(&trace).expect(&label);
                    let route: serde_json::Value = serde_json::from_str(&routes).expect(&label);
                    assert_eq!(route["actualRoute"], "core", "{routes}: {label}");
                    fs::remove_file(&trace).unwrap();
                }
                (
                    out.status.code(),
                    String::from_utf8(out.stdout).unwrap(),
                    String::from_utf8(out.stderr).unwrap(),
                )
            };
            let expected = run(true, "interpreter");
            assert!(
                expected.1.starts_with("start\n") && !expected.2.contains("SHK-P"),
                "{name}: {expected:?}"
            );
            for seed in stages() {
                for target in TARGETS {
                    let actual = run(seed, target);
                    assert_eq!(actual, expected, "{name} {target} stage0={seed} {format:?}");
                }
            }
        }
    });
}

fn case(name: &'static str, items: &str, body: &str) -> (&'static str, String) {
    (name, program(items, body))
}

#[test]
fn recursion_traps_match_the_interpreter() {
    let count = "fn f(n: Int) -> Int { if n == 0 { 0 } else { 1 + f(n - 1) } }";
    let live = |k: usize| {
        let lets: String = (0..k)
            .map(|i| format!("  let v{i} = n * {} + {i}\n", i + 3))
            .collect();
        let uses: String = (0..k).map(|i| format!(" ^ v{i}")).collect();
        format!(
            "fn f(n: Int) -> Int {{\n{lets}  let r = if n == 0 {{ 1 }} else {{ f(n - 1) }}\n  r{uses}\n}}"
        )
    };
    let sum = "fn go(n: Int, a: Int) -> Int { if n == 0 { a } else { go(n - 1, a + n) } }";
    let deferred = "fn f(n: Int) -> Int effects { Console } {\n  defer { if n > 9990 || n < 3 { let _ = say(n) } }\n  1 + f(n + 1)\n}";
    parity(&[
        case(
            "direct",
            "fn f(n: Int) -> Int { 1 + f(n + 1) }",
            "  println(f(0))",
        ),
        // `main` is the first of 10,000 frames.
        case("last depth", count, "  println(f(9998))"),
        case("first trap", count, "  println(f(9999))"),
        case(
            "mutual",
            "fn a(n: Int) -> Int { 1 + b(n + 1) }\nfn b(n: Int) -> Int { 2 + a(n + 1) }",
            "  println(a(0))",
        ),
        case(
            "closure",
            "fn f(n: Int) -> Int { let g = fn(x: Int) { 1 + f(x + 1) }; g(n) }\nfn s(n: Int) -> Int { f(n) }",
            "  println(f(9))",
        ),
        case(
            "closure from another depth",
            "fn f(n: Int) -> Int { let g = fn(x: Int) { 1 + f(x + 1) }; g(n) }\nfn s(n: Int) -> Int { f(n) + 1 }",
            "  println(s(9))",
        ),
        // The wrapper of a function item is not a call of its own.
        case(
            "function item",
            "fn ap(g: fn(Int) -> Int, x: Int) -> Int { g(x) + 1 }\nfn f(n: Int) -> Int { ap(f, n + 1) + 1 }",
            "  println(f(0))",
        ),
        case(
            "trait",
            "trait Rec { fn go(self: Self, n: Int) -> Int }\nstruct Acc { k: Int }\nimpl Rec for Acc { fn go(self: Self, n: Int) -> Int { self.k + self.go(n + 1) } }",
            "  println(Acc { k: 1 }.go(0))",
        ),
        // Large frames reach the same depth on the stack of the CLI.
        case(
            "large frame",
            &live(128),
            "  println(f(9998))\n  println(f(9999))",
        ),
        // Cleanups run in order, and their own calls fail only at the limit.
        case("defer", deferred, "  println(f(0))"),
        case(
            "errdefer",
            "fn f(n: Int) -> Result[Int, String] effects { Console } {\n  defer { if n < 3 { println(n) } }\n  errdefer { if n < 3 { println(100 + n) } }\n  let r = f(n + 1)?\n  Ok(r + 1)\n}",
            "  let r = f(0)",
        ),
        // A self tail call counts a logical call (ADR 0281).
        case("tail last depth", sum, "  println(go(9998, 0))"),
        case("tail first trap", sum, "  println(go(9999, 0))"),
        case("tail far", sum, "  println(go(100000, 0))"),
        case(
            "tail with calls",
            "fn id(n: Int) -> Int { if n < 0 { id(n + 1) } else { n } }\nfn go(n: Int, a: Int) -> Int { match n { 0 => a, _ => if n % 2 == 0 { go(id(n) - 1, a + 1) } else { go(n - 1, id(a)) } } }",
            "  println(go(9000, 0) + go(9000, 0))\n  println(go(9997, 0))\n  println(go(9999, 0))",
        ),
        case(
            "calls below a tail call",
            "fn id(n: Int, k: Int) -> Int { if n == 0 { 1 / k } else { id(n - 1, k) + 1 } }\nfn go(n: Int) -> Int { if n == 0 { id(5000, 1) } else { go(n - 1) } }",
            "  println(go(4900))\n  println(go(5100))",
        ),
        case(
            "countdown near the limit",
            "fn c(n: Int, a: Int) -> Int { if n <= 0 { a } else { c(n - 1, a + 1) } }\nfn f(n: Int) -> Int { if n == 0 { c(400, 0) } else { 1 + f(n - 1) } }",
            "  println(f(9500))\n  println(f(9700))",
        ),
    ]);
}

#[test]
fn checked_traps_match_the_interpreter_arithmetic() {
    let min = "  let m = say(-9223372036854775807) - 1\n  let k = say(-1)\n";
    let int = |name, expr: &str| case(name, "", &format!("{min}  println({expr})"));
    parity(&[
        case(
            "max + 1",
            "",
            "  let m = say(9223372036854775807)\n  println(m + 1)",
        ),
        case(
            "max += 1",
            "",
            "  let mut m = say(9223372036854775807)\n  m += 1\n  println(m)",
        ),
        int("min - 1", "m - 1"),
        int("min * -1", "m * k"),
        int("min / -1", "m / k"),
        int("min % -1", "m % k"),
        int("-min", "-m"),
        case("/ 0", "", "  println(say(7) / say(0))"),
        case("% 0", "", "  println(say(7) % say(0))"),
    ]);
}

#[test]
fn checked_traps_match_the_interpreter_indexing() {
    let index = |name, i: &str| {
        case(
            name,
            "",
            &format!("  let a = [1, 2, 3]\n  println(a[say({i})])"),
        )
    };
    parity(&[
        index("index at the length", "3"),
        index("negative index", "-1"),
        index("index above 32 bits", "4294967296"),
        case(
            "view index",
            "",
            "  let local a = [1, 2, 3].view(0, 3)\n  println(a[say(5)])",
        ),
        case(
            "view range",
            "",
            "  let a = [1, 2, 3]\n  let local v = a.view(say(2), say(9))\n  println(v.len())",
        ),
    ]);
}

#[test]
fn checked_traps_match_the_interpreter_contracts_and_panics() {
    parity(&[
        case("assert comparison", "", "  assert say(1) == 2"),
        case("assert", "", "  let b = say(1) > 2\n  assert b"),
        case(
            "requires",
            "fn f(n: Int) -> Int requires n > 0 { n }",
            "  println(f(say(0)))",
        ),
        case(
            "ensures",
            "fn f(n: Int) -> Int effects { Console } ensures result > 5 { defer { println(\"f cleanup\") }; say(n) }",
            "  println(f(1))",
        ),
        case(
            "invariant",
            "struct Acc { n: Int, invariant n > 0 }",
            "  let a = Acc { n: say(0) }\n  println(a.n)",
        ),
        case(
            "unreachable",
            "fn f(n: Int) -> Int { if n > 0 { n } else { unreachable() } }",
            "  println(f(say(0)))",
        ),
        case(
            "panic",
            "fn f(n: Int) -> Int { match n { 0 => panic(\"bad {n} \\\"q\\\"\"), _ => n } }",
            "  println(f(say(2)))\n  println(f(say(0)))",
        ),
        case(
            "todo in an argument",
            "fn g(a: Int, b: Int) -> Int { a + b }\nfn f(n: Int) -> Int effects { Console } { defer { println(\"f\") }; g(say(n), if n > 5 { todo() } else { 2 }) }",
            "  println(f(1))\n  println(f(9))",
        ),
    ]);
}

/// ADR 0088 fixes the evaluation order, so it also fixes the first trap.
#[test]
fn the_first_trap_wins() {
    let point = "struct S { a: Int, b: Int }";
    parity(&[
        case(
            "left operand",
            "",
            "  println(say(1) / say(0) + [1][say(9)])",
        ),
        case(
            "left operand, swapped",
            "",
            "  println([1][say(9)] + say(1) / say(0))",
        ),
        case(
            "arguments",
            "fn g(a: Int, b: Int, c: Int) -> Int { a + b + c }",
            "  println(g(say(1), say(9223372036854775807) + 1, 1 / say(0)))",
        ),
        case(
            "array elements",
            "",
            "  let a = [say(1), 5 / say(0), [1][say(7)]]\n  println(a.len())",
        ),
        case(
            "struct fields",
            point,
            "  let s = S { b: say(3) / say(0), a: [1][say(4)] }\n  println(s.a)",
        ),
        case(
            "nested cleanups",
            "fn f() -> Int effects { Console } {\n  defer { println(\"o\") }\n  let x = { defer { println(\"i1\") }; defer { println(\"i2\") }; say(1) / say(0) }\n  x\n}",
            "  println(f())",
        ),
        case(
            "trap in a cleanup after a trap",
            "fn f() -> Int effects { Console } {\n  defer { println(\"last\") }\n  defer { println([1][say(8)]) }\n  say(1) / say(0)\n}",
            "  println(f())",
        ),
        case(
            "trap in a cleanup",
            "fn f() -> Int effects { Console } {\n  defer { println(\"last\") }\n  defer { println([1][say(8)]) }\n  say(1)\n}",
            "  println(f())",
        ),
    ]);
}

/// The first trap wins over every trap of the cleanups, and its text stays.
/// A cleanup that never returns ends its path in the lowering (#641 review).
#[test]
fn traps_in_cleanups_match_the_interpreter() {
    let fail = "fn fail() { panic(\"cleanup\") }";
    let original = "  panic(\"original\")";
    parity(&[
        case(
            "panic after a panic",
            "",
            &format!("  defer {{ panic(\"cleanup\") }}\n{original}"),
        ),
        case(
            "panic in a function after a panic",
            fail,
            &format!("  defer {{ fail() }}\n{original}"),
        ),
        case(
            "panic alone",
            "",
            "  defer { panic(\"cleanup\") }\n  println(1)",
        ),
        case(
            "todo and unreachable",
            "",
            "  defer { todo() }\n  defer { unreachable() }\n  println(1)",
        ),
        case(
            "assertion after a panic",
            "",
            &format!("  defer {{ assert say(1) == 2 }}\n{original}"),
        ),
        case(
            "assertion in a function after a panic",
            "fn check(n: Int) { assert n == 2 }",
            &format!("  defer {{ check(1) }}\n{original}"),
        ),
        case(
            "panic after an assertion",
            fail,
            "  defer { fail() }\n  assert say(1) == 2",
        ),
        case(
            "panic after an arithmetic trap",
            fail,
            "  defer { fail() }\n  println(say(1) / say(0))",
        ),
        case(
            "index trap after a panic",
            "",
            &format!("  defer {{ println([1][say(7)]) }}\n{original}"),
        ),
        case(
            "three texts",
            fail,
            &format!("  defer {{ assert say(3) == 4 }}\n  defer {{ fail() }}\n{original}"),
        ),
        // Every way out of a scope runs the cleanup that never returns.
        case(
            "return",
            "fn f(n: Int) -> Int effects { Console } {\n  defer { println(\"outer\") }\n  defer { panic(\"cleanup {n}\") }\n  if n > 0 { return say(n) }\n  7\n}",
            "  println(f(1))",
        ),
        case(
            "fall out",
            "fn f(n: Int) -> Int effects { Console } {\n  defer { panic(\"cleanup {n}\") }\n  if n > 0 { return say(n) }\n  7\n}",
            "  println(f(0))",
        ),
        case(
            "propagation",
            "fn g(n: Int) -> Result[Int, String] { if n > 0 { Err(\"e\") } else { Ok(n) } }\nfn f(n: Int) -> Result[Int, String] effects { Console } {\n  defer { println(\"outer\") }\n  errdefer { panic(\"cleanup {n}\") }\n  let r = g(n)?\n  Ok(say(r))\n}",
            "  println(f(0).unwrap_or(9))\n  println(f(1).unwrap_or(9))",
        ),
        case(
            "break",
            "",
            "  for i in 0..<3 {\n    defer { if i == 1 { panic(\"cleanup {i}\") } }\n    if say(i) == 1 { break }\n  }",
        ),
        case(
            "break into a panic",
            "",
            "  for i in 0..<3 {\n    defer { panic(\"cleanup {i}\") }\n    if say(i) == 0 { break }\n  }",
        ),
        case(
            "continue into a panic",
            "",
            "  for i in 0..<3 {\n    defer { panic(\"cleanup {i}\") }\n    if say(i) == 0 { continue }\n  }",
        ),
        case(
            "loop value",
            "",
            "  let x = loop {\n    defer { panic(\"cleanup\") }\n    break say(4)\n  }\n  println(x)",
        ),
        case(
            "postcondition",
            "fn f(n: Int) -> Int effects { Console } ensures result > 5 {\n  defer { panic(\"cleanup\") }\n  say(n)\n}",
            "  println(f(1))",
        ),
        case(
            "branches",
            "fn f(n: Int) -> Int effects { Console } {\n  defer { if n > 1 { panic(\"cleanup {n}\") } else { println(\"done\") } }\n  say(n)\n}",
            "  println(f(1))\n  println(f(2))",
        ),
        case(
            "nested scope",
            "fn f() -> Int effects { Console } {\n  defer { println(\"o\") }\n  let x = { defer { println(\"i1\") }; defer { panic(\"i2\") }; say(1) }\n  x\n}",
            "  println(f())",
        ),
        // The logical limit gives a cleanup no more calls than its own frame
        // has, as in the interpreter.
        case(
            "runaway cleanup",
            "fn f(n: Int) -> Int effects { Console } {\n  defer { let _ = f(n + 1) }\n  if n < 3 { say(n) } else { n }\n}",
            "  println(f(0))",
        ),
        case(
            "runaway cleanup after a trap",
            "fn r(n: Int) -> Int { 1 + r(n + 1) }\nfn f() -> Int effects { Console } {\n  defer { println(\"last\") }\n  defer { println(r(0)) }\n  say(1) / say(0)\n}",
            "  println(f())",
        ),
        case(
            "cleanup calls at the limit",
            "fn f(n: Int) -> Int effects { Console } {\n  if n < 0 { if n > -4 || n < -9990 { println(n) }; return 0 }\n  defer { let _ = f(-1 - n) }\n  1 + f(n + 1)\n}",
            "  println(f(0))",
        ),
    ]);
}

const LIST: &str = "@derive(Eq, Ord)\nenum L { Nil, Cons(Int, L) }\nfn build(n: Int) -> L { let mut l = L.Nil\n  for i in 0..<n { l = L.Cons(i, l) }\n  l }";

/// Uses of a value that nests 9,000 deep, directly and inside a container.
fn nested_uses() -> Vec<(&'static str, &'static str)> {
    vec![
        ("print", "println(a)"),
        ("print array", "println([a])"),
        ("print option", "println(Some(a))"),
        ("print tuple", "println((1, a))"),
        ("print struct", "println(Box { l: a })"),
        ("print map", "println(Map.new().insert(1, a))"),
        (
            "map text",
            "println(Map.new().insert(1, a).to_string().len())",
        ),
        ("equal", "println(a == b)"),
        ("equal array", "println([a] == [b])"),
        ("equal option", "println(Some(a) == Some(b))"),
        ("equal tuple", "println((1, a) == (1, b))"),
        ("equal struct", "println(Box { l: a } == Box { l: b })"),
        ("equal nested", "println([Some(a)] == [Some(b)])"),
    ]
}

fn nested(body: &str) -> String {
    program(
        &format!(
            "{LIST}\n@derive(Eq)\nstruct Box {{ l: L }}\n@derive(Eq, Ord)\nstruct Pair {{ n: Int, l: L }}\nfn work(a: L, b: L) -> Int effects {{ Console }} {{\n  defer {{ println(\"work cleanup\") }}\n  {body}\n  1\n}}"
        ),
        "  println(work(build(9000), build(9000)))",
    )
}

/// On the stack of the CLI a deep value prints and compares as in the
/// interpreter.
#[test]
fn deep_values_match_the_interpreter() {
    let cases: Vec<_> = nested_uses()
        .into_iter()
        .map(|(name, body)| (name, nested(body)))
        .collect();
    parity(&cases);
}

/// The `file:line:column` of `text` in `source`.
fn position(source: &str, text: &str) -> String {
    let at = source.rfind(text).unwrap();
    let line = source[..at].matches('\n').count() + 1;
    let column = at - source[..at].rfind('\n').map_or(0, |i| i + 1) + 1;
    format!("main.shiki:{line}:{column}: error[SHK-R005]: call depth limit exceeded\n")
}

/// On a default stack the same values trap at the expression that uses them,
/// and the function runs its cleanups. A comparison is no exception.
#[test]
fn deep_values_trap_at_their_use_on_a_default_stack() {
    if !tools() {
        return;
    }
    let mut cases = nested_uses();
    cases.extend([
        ("order", "println(a < b)"),
        (
            "order struct",
            "println(Pair { n: 1, l: a } < Pair { n: 1, l: b })",
        ),
    ]);
    each(&cases, |(name, body)| {
        let source = nested(body);
        let engine = Engine::new(&source);
        let inner = body.strip_prefix("println(").unwrap();
        let inner = &inner[..inner.len() - 1];
        let text = if inner.contains(" == ") || inner.contains(" < ") {
            inner
        } else if let Some(text) = inner.strip_suffix(".len()") {
            text
        } else {
            body
        };
        for seed in stages() {
            for target in TARGETS {
                // The Rust WasmGC emitter has no derived order.
                if seed && target == "wasm-gc" && name.starts_with("order") {
                    continue;
                }
                // A builtin `Map` uses the runner on WASI, which contains the
                // interpreter and needs a larger engine stack.
                if target != "wasm-gc" && name.contains("map") {
                    continue;
                }
                engine.build(seed, target);
                let out = engine.run(target, None);
                let at = format!("{name} {target} stage0={seed}: {out:?}");
                assert_eq!(out.status.code(), Some(1), "{at}");
                assert_eq!(out.stdout, b"start\nwork cleanup\nmain cleanup\n", "{at}");
                let stderr = String::from_utf8_lossy(&out.stderr);
                assert_eq!(stderr, position(&source, text), "{at}");
            }
        }
    });
}

/// Once the byte budget is empty, every frame still runs its cleanup. The
/// bytes for that are limited too.
#[test]
fn cleanups_run_after_the_stack_is_exhausted() {
    if !tools() {
        return;
    }
    // Each cleanup calls a function with a frame of its own and prints.
    let calls = "fn f(n: Int) -> Int effects { Console } {\n  if n < 0 { println(-1 - n); return 0 }\n  defer { let _ = f(-1 - n) }\n  1 + f(n + 1)\n}";
    let engine = Engine::new(&program(calls, "  println(f(0))"));
    for seed in stages() {
        for target in TARGETS {
            engine.build(seed, target);
            let out = engine.run(target, None);
            let at = format!("{target} stage0={seed}: {:?}", out.stderr);
            assert_eq!(out.status.code(), Some(1), "{at}");
            let stdout = String::from_utf8(out.stdout).unwrap();
            let lines: Vec<_> = stdout.lines().collect();
            let count = lines.len() - 2;
            assert!(count > 500, "{at} {count}");
            assert_eq!((lines[0], lines[count + 1]), ("start", "main cleanup"));
            for (i, line) in lines[1..=count].iter().enumerate() {
                assert_eq!(*line, (count - 1 - i).to_string(), "{at}");
            }
        }
    }
    let runaway = "fn r(n: Int) -> Int { 1 + r(n + 1) }";
    let cases = [
        (
            "cleanup without a trap",
            "fn f(n: Int) -> Int effects { Console } { defer { let _ = f(n + 1) }; n }".into(),
            "start\nmain cleanup\n",
        ),
        (
            "cleanup after a trap",
            format!(
                "{runaway}\nfn f(n: Int) -> Int effects {{ Console }} {{\n  defer {{ println(\"last\") }}\n  defer {{ println(r(0)) }}\n  1 / n\n}}"
            ),
            "start\nlast\nmain cleanup\n",
        ),
        (
            "a cleanup in every frame",
            format!(
                "{runaway}\nfn f(n: Int) -> Int effects {{ Console }} {{\n  defer {{ if n < 2 {{ println(n) }} }}\n  defer {{ if n % 256 == 0 {{ println(r(0)) }} }}\n  1 + f(n + 1)\n}}"
            ),
            "start\n1\n0\nmain cleanup\n",
        ),
        (
            "a deep value in a cleanup",
            format!(
                "{LIST}\nfn f(n: Int) -> Int effects {{ Console }} {{\n  let l = build(9000)\n  defer {{ println(\"last\") }}\n  defer {{ println([l]) }}\n  1 / n\n}}"
            ),
            "start\nlast\nmain cleanup\n",
        ),
    ];
    each(&cases, |(name, items, expected)| {
        let engine = Engine::new(&program(items, "  println(f(0))"));
        for seed in stages() {
            for target in TARGETS {
                engine.build(seed, target);
                let out = engine.run(target, None);
                let stderr = String::from_utf8_lossy(&out.stderr);
                let at = format!("{name} {target} stage0={seed}: {stderr}");
                assert_eq!(out.status.code(), Some(1), "{at}");
                assert_eq!(String::from_utf8_lossy(&out.stdout), *expected, "{at}");
                assert_eq!(stderr.matches("SHK-R").count(), 1, "{at}");
                assert!(!ENGINE.iter().any(|e| stderr.contains(e)), "{at}");
            }
        }
    });
}

/// The engine allocates a frame before the guest can check it, so a guard
/// checks a large one in advance. A frame includes the arguments of its
/// widest call.
#[test]
fn large_frames_are_checked_in_advance() {
    if !tools() {
        return;
    }
    let list = |k: usize, f: &dyn Fn(usize) -> String| (0..k).map(f).collect::<String>();
    let live = |name: &str, k: usize, call: &str| {
        format!(
            "fn {name}(n: Int) -> Int effects {{ Console }} {{\n{}  let r = if n < 0 {{ 1 }} else {{ {call} }}\n  r{}\n}}",
            list(k, &|i| format!("  let v{i} = n ^ {i}\n")),
            list(k, &|i| format!(" ^ v{i}"))
        )
    };
    let wide = format!(
        "fn g(p: Int{}) -> Int {{ p + q199 }}",
        list(200, &|i| format!(", q{i}: Int"))
    );
    let cases = [
        ("large", live("f", 1500, "f(n + 1)")),
        (
            "large with a cleanup",
            live("f", 1500, "{ defer { if n < 2 { println(n) } }; f(n + 1) }"),
        ),
        (
            "large below small",
            format!(
                "{}\nfn f(n: Int) -> Int effects {{ Console }} {{ 1 + big(n - 1) + f(n + 1) }}",
                live("big", 1500, "0")
            ),
        ),
        (
            "wide call",
            format!(
                "{wide}\nfn f(n: Int) -> Int {{ let r = if n < 0 {{ g(n{}) }} else {{ f(n + 1) }}\n  r + 1 }}",
                list(200, &|_| ", n".into())
            ),
        ),
    ];
    each(&cases, |(name, items)| {
        let engine = Engine::new(&program(items, "  println(f(0))"));
        let expected = if name.contains("cleanup") {
            "start\n1\n0\nmain cleanup\n"
        } else {
            "start\nmain cleanup\n"
        };
        for seed in stages() {
            for target in TARGETS {
                engine.build(seed, target);
                for stack in [None, Some(8 << 20)] {
                    let out = engine.run(target, stack);
                    let stderr = String::from_utf8_lossy(&out.stderr);
                    let at = format!("{name} {target} stage0={seed} {stack:?}: {stderr}");
                    assert_eq!(out.status.code(), Some(1), "{at}");
                    assert_eq!(String::from_utf8_lossy(&out.stdout), expected, "{at}");
                    assert!(stderr.contains("SHK-R005"), "{at}");
                }
            }
        }
    });
}

/// `tail_jump` iterations are frames of the backtrace, as in the VM.
#[test]
fn tail_loops_keep_their_backtrace() {
    if !tools() {
        return;
    }
    let countdown = "fn c(n: Int, a: Int) -> Int { if n <= 0 { 1 / a } else { c(n - 1, a - 1) } }";
    let cases = [
        case("trap in the loop", countdown, "  println(c(5, 5))"),
        case(
            "after a return",
            countdown,
            "  println(c(7, 8))\n  println(c(3, 3))",
        ),
        case(
            "limit",
            "fn c(n: Int, a: Int) -> Int { if n <= 0 { a } else { c(n - 1, a + 1) } }\nfn f(n: Int) -> Int { if n == 0 { c(400, 0) } else { 1 + f(n - 1) } }",
            "  println(f(9700))",
        ),
    ];
    each(&cases, |(name, source)| {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("main.shiki"), source).unwrap();
        let run = |seed: bool, target: &str| {
            let mut command = Command::new(env!("CARGO_BIN_EXE_shiki"));
            command.env_remove("SHIKI_TEST_EMITTER");
            command
                .current_dir(dir.path())
                .args(["run", "main.shiki", "--target", target])
                .env("SHIKI_BACKTRACE", "full");
            if seed {
                command
                    .env("SHIKI_FRONTEND", "stage0")
                    .env_remove("SHIKI_STAGE2_BIN");
            } else if let Some(stage) = stage2() {
                command.env("SHIKI_STAGE2_BIN", stage);
            }
            String::from_utf8(command.output().unwrap().stderr).unwrap()
        };
        let expected = run(true, "interpreter");
        assert!(expected.contains("\n  3: c at "), "{name}: {expected}");
        assert_eq!(run(true, "wasm-gc"), expected, "{name}");
        if stages().contains(&false) {
            // The native runner of Stage 2 prints no frames on `wasm-gc` and
            // `js`, so read them from the report of the host.
            let first = expected.split_inclusive('\n').next().unwrap();
            assert_eq!(run(false, "wasm-gc"), first, "{name}");
            let host = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("src/backend/wasmgc/host.mjs")
                .to_string_lossy()
                .replace('\\', "/");
            let runner = include_str!("../src/backend/wasmgc.js").replace(
                "./host.mjs",
                &format!("file:///{}", host.trim_start_matches('/')),
            );
            fs::write(dir.path().join("run.mjs"), runner).unwrap();
            let report = |seed: bool| {
                let args = ["build", "main.shiki", "--target", "wasm-gc", "-o"];
                let out = shiki(dir.path(), seed, &[&args[..], &["out.wasm"]].concat());
                assert!(out.status.success(), "{name}: {out:?}");
                let out = Command::new("node")
                    .current_dir(dir.path())
                    .args(["run.mjs", "out.wasm", "trap.json"])
                    .output()
                    .unwrap();
                assert!(out.status.success(), "{name}: {out:?}");
                let path = dir.path().join("trap.json");
                let text = fs::read_to_string(&path).unwrap();
                fs::remove_file(path).unwrap();
                text
            };
            let frames = report(true);
            assert!(frames.matches("\"c\"").count() > 3, "{name}: {frames}");
            assert_eq!(report(false), frames, "{name}");
        }
    });
}

#[test]
fn wasmgc_retries_after_uncatchable_engine_traps() {
    if !tools() {
        return;
    }
    let engine = Engine::new(
        r#"fn count(n: Int) -> Int effects { Console } {
  if n == 0 { println(42); 0 } else { 1 + count(n - 1) }
}
fn main() effects { Console } { let _ = count(1000) }
"#,
    );
    let foreign = wat::parse_str(r#"(module (func (export "crash") unreachable))"#).unwrap();
    fs::write(engine.dir.path().join("foreign.wasm"), foreign).unwrap();
    for seed in stages() {
        engine.build(seed, "wasm-gc");
        let out = Command::new("node")
            .current_dir(&engine.dir)
            .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/wasmgc/recovery.mjs"))
            .output()
            .unwrap();
        assert!(out.status.success(), "stage0={seed}: {out:?}");
    }
}

/// A host that calls the entry again after a trap gets a complete run.
#[test]
fn an_instance_can_run_again_after_a_trap() {
    if !tools() {
        return;
    }
    let script = r#"
import fs from "node:fs";
const bytes = fs.readFileSync("guest.wasm");
let out = "", runs = [];
if (process.argv[2]) {
  const { instantiate } = await import(process.argv[2]);
  const { default: assert } = await import("node:assert/strict");
  const { instance, host, module } = await instantiate(bytes, {
    stdout(t) {
      if (!out) assert.throws(() => instance.exports.main(), { code: "SHK-B002" });
      out += t;
    },
    stderr: t => out += t,
  });
  assert.ok(!WebAssembly.Module.imports(module).some(i => i.name === "frame"));
  const site = instance.exports.__shiki_site;
  assert.equal(site(-1), -1);
  assert.equal(site(10000), -1);
  for (let i = 0; i < 3; ++i) {
    out = "";
    try { instance.exports.main(); } catch (e) { if (!(e instanceof WebAssembly.Exception)) throw e; }
    assert.equal(site(0), -1);
    runs.push(out + JSON.stringify(host.trapReport));
  }
} else {
  // The four imports of a guest without other effects.
  let memory;
  const view = () => new DataView(memory.buffer);
  const wasi_snapshot_preview1 = {
    fd_write(fd, iovs, count, written) {
      let n = 0;
      for (let i = 0; i < count; ++i) {
        const at = view().getUint32(iovs + 8 * i, true), len = view().getUint32(iovs + 8 * i + 4, true);
        out += Buffer.from(memory.buffer, at, len).toString();
        n += len;
      }
      view().setUint32(written, n, true);
      return 0;
    },
    proc_exit(code) { throw "exit " + code; },
    environ_sizes_get(count, size) { view().setUint32(count, 0, true); view().setUint32(size, 0, true); return 0; },
    environ_get() { return 0; },
  };
  const { instance } = await WebAssembly.instantiate(bytes, { wasi_snapshot_preview1 });
  memory = instance.exports.memory;
  for (let i = 0; i < 3; ++i) {
    out = "";
    try { instance.exports._start(); } catch (e) { out += e; }
    runs.push(out);
  }
}
console.log(JSON.stringify(runs));
"#;
    let count = "fn f(n: Int) -> Int { 1 + f(n + 1) }\nfn d(n: Int) -> Int { if n == 0 { 0 } else { 1 + d(n - 1) } }";
    let cases = [
        ("depth", "  println(d(1000))\n  println(f(0))"),
        ("panic", "  println(d(1000))\n  panic(\"stop\")"),
        ("arithmetic", "  println(d(1000))\n  println(1 / say(0))"),
        ("no trap", "  println(d(1000))"),
    ];
    each(&cases, |(name, body)| {
        let engine = Engine::new(&program(count, body));
        fs::write(engine.dir.path().join("again.mjs"), script).unwrap();
        for seed in stages() {
            for target in ["wasm-gc", "wasm"] {
                engine.build(seed, target);
                let mut node = Command::new("node");
                node.current_dir(&engine.dir).arg("again.mjs");
                if target == "wasm-gc" {
                    node.arg(&engine.host);
                }
                let out = node.output().unwrap();
                let at = format!("{name} {target} stage0={seed}: {out:?}");
                assert!(out.status.success(), "{at}");
                let runs: Vec<String> = serde_json::from_slice(&out.stdout).unwrap();
                assert!(runs[0].starts_with("start\n1000\n"), "{at}");
                assert!(runs[0].contains("main cleanup\n"), "{at}");
                assert_eq!(runs[0].contains("SHK-R"), *name != "no trap", "{at}");
                assert_eq!(runs, vec![runs[0].clone(); 3], "{at}");
            }
        }
    });
}

/// Each `_start` reads its environment again. A later entry keeps neither
/// the stack nor the grants of an earlier one.
#[test]
fn an_entry_does_not_keep_an_earlier_environment() {
    if !tools() {
        return;
    }
    let script = r#"
import fs from "node:fs";
const module = new WebAssembly.Module(fs.readFileSync("guest.wasm"));
function start() {
  let memory, env, log;
  const view = () => new DataView(memory.buffer);
  const known = {
    fd_write(fd, iovs, count, written) {
      let n = 0;
      for (let i = 0; i < count; ++i) {
        const at = view().getUint32(iovs + 8 * i, true), len = view().getUint32(iovs + 8 * i + 4, true);
        log += Buffer.from(memory.buffer, at, len).toString();
        n += len;
      }
      view().setUint32(written, n, true);
      return 0;
    },
    proc_exit(code) { throw "exit " + code; },
    environ_sizes_get(count, size) {
      view().setUint32(count, env.length, true);
      view().setUint32(size, env.reduce((n, s) => n + s.length + 1, 0), true);
      return 0;
    },
    environ_get(table, at) {
      for (const s of env) {
        view().setUint32(table, at, true);
        Buffer.from(memory.buffer).write(s + "\0", at);
        table += 4;
        at += s.length + 1;
      }
      return 0;
    },
  };
  // Log every other call. A path call has the preopen as its first argument.
  const host = {};
  for (const { module: from, name } of WebAssembly.Module.imports(module)) {
    (host[from] ??= {})[name] = known[name] ?? ((...args) => {
      log += `<${name}${name.startsWith("path_") ? " " + args[0] : ""}>\n`;
      if (name === "clock_time_get") view().setBigInt64(args[2], 5000000n, true);
      if (name === "random_get") new Uint8Array(memory.buffer, ...args).fill(7);
      // `Fs.rename` accepts a regular file (4) or a directory only.
      if (name === "path_filestat_get") view().setUint8(args[4] + 16, 4);
      return 0;
    });
  }
  const instance = new WebAssembly.Instance(module, host);
  memory = instance.exports.memory;
  return next => {
    env = next;
    log = "";
    try { instance.exports._start(); } catch (e) { log += e; }
    return log;
  };
}
const again = start();
console.log(JSON.stringify(JSON.parse(process.argv[2]).map(env => [again(env), start()(env)])));
"#;
    let source = r#"fn d(n: Int) -> Int { if n == 0 { 0 } else { 1 + d(n - 1) } }
async fn main() effects { Async, Clock, Console, FileSystem, Random } {
  println(await Clock.now_millis())
  println(await Random.bytes(2))
  println(await Fs.exists("a"))
  println(await Fs.create_dir("b"))
  println(await Fs.rename("c", "e"))
  let _ = dbg!(77)
  println(d(1000))
  println(d(4000))
  println(1 / d(0))
}
"#;
    let all = [
        "SHIKI_WASM_STACK=8388608",
        "SHIKI_DIAGNOSTIC_FORMAT=json",
        "SHIKI_WASI_CLOCK=1",
        "SHIKI_WASI_RANDOM=1",
        "SHIKI_WASI_READ=3",
        "SHIKI_WASI_CREATE=4",
        "SHIKI_WASI_MODIFY=5",
        "SHIKI_NO_DBG=1",
    ];
    let environments: Vec<Vec<&str>> = vec![
        all.to_vec(),
        vec![],
        all.to_vec(),
        vec!["SHIKI_WASM_STACK=99999999999999999999"],
        vec!["SHIKI_WASM_STACK=131072"],
        vec![],
    ];
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("main.shiki"), source).unwrap();
    fs::write(dir.path().join("env.mjs"), script).unwrap();
    for seed in stages() {
        let args = ["build", "main.shiki", "--target", "wasm", "-o"];
        let out = shiki(dir.path(), seed, &[&args[..], &["guest.wasm"]].concat());
        assert!(out.status.success(), "stage0={seed}: {out:?}");
        let out = Command::new("node")
            .current_dir(&dir)
            .arg("env.mjs")
            .arg(serde_json::to_string(&environments).unwrap())
            .output()
            .unwrap();
        let at = format!("stage0={seed}: {out:?}");
        assert!(out.status.success(), "{at}");
        let runs: Vec<(String, String)> = serde_json::from_slice(&out.stdout).unwrap();
        for (i, (again, fresh)) in runs.iter().enumerate() {
            assert_eq!(again, fresh, "entry {i} {at}");
        }
        let granted = &runs[0].0;
        for text in [
            "<clock_time_get>\nOk(5)\n",
            "<random_get>\nOk([7, 7])\n",
            "<path_filestat_get 3>\nOk(true)\n",
            "<path_create_directory 4>\nOk(())\n",
            "<path_rename 5>\nOk(())\n",
            "\n1000\n4000\n",
            "\"code\":\"SHK-R002\"",
        ] {
            assert!(granted.contains(text), "{text} {at}");
        }
        assert!(!granted.contains("77"), "{at}");
        for i in [1, 3, 5] {
            let text = &runs[i].0;
            assert!(text.matches("permission denied").count() == 5, "{at}");
            assert!(text.contains("77") && !text.contains('<'), "{at}");
            assert!(
                text.contains("\n1000\nmain.shiki:1:4: error[SHK-R005]"),
                "{at}"
            );
        }
        assert!(!runs[4].0.contains("1000\n"), "{at}");
    }
}

/// `shiki bench` measures on the same stack as `shiki run`.
#[test]
fn benchmarks_have_the_stack_of_the_cli() {
    if !tools() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let bench = |depth: u32| {
        let source = format!(
            "fn f(n: Int) -> Int {{ if n == 0 {{ 0 }} else {{ 1 + f(n - 1) }} }}\n@bench fn deep() {{ assert f({depth}) == {depth} }}\nfn main() {{ }}\n"
        );
        fs::write(dir.path().join("main.shiki"), source).unwrap();
        let args = ["bench", "main.shiki", "--iterations", "1", "--target"];
        shiki(dir.path(), true, &[&args[..], &["wasm-gc,wasm"]].concat())
    };
    let out = bench(9900);
    assert!(out.status.success(), "{out:?}");
    // A trap still fails the benchmark.
    assert!(!bench(20000).status.success());
}

/// Runs a module on the main thread, or on a worker of `argv[4]` MiB which
/// states its stack to the host.
const RUNNER: &str = r#"
import fs from "node:fs";
import { Worker, isMainThread, workerData } from "node:worker_threads";
const args = isMainThread ? process.argv.slice(2) : workerData;
const mb = Number(args[2]);
if (isMainThread && mb) {
  new Worker(new URL(import.meta.url), { workerData: args, resourceLimits: { stackSizeMb: mb } })
    .on("exit", code => { process.exitCode = code; });
} else {
  // The loop of `backend/wasmgc.js`: a pipe can take only a part of the text.
  const wait = new Int32Array(new SharedArrayBuffer(4));
  const write = (fd, text) => {
    const bytes = Buffer.from(text);
    for (let at = 0; at < bytes.length; ) {
      try {
        at += fs.writeSync(fd, bytes, at);
      } catch (e) {
        if (e.code !== "EAGAIN") throw e;
        Atomics.wait(wait, 0, 0, 1);
      }
    }
  };
  const { run } = await import(args[0]);
  const r = await run(fs.readFileSync(args[1]), {
    ...(mb ? { stackSize: (mb - 1) << 20 } : {}),
    stdout: t => write(1, t),
    stderr: t => write(2, t),
  });
  if (!r.ok) {
    const [, , start, , code, message] = r.trap[0];
    const lines = fs.readFileSync("main.shiki", "utf8").slice(0, start).split("\n");
    write(2, `main.shiki:${lines.length}:${lines.at(-1).length + 1}: error[${code}]: ${message}\n`);
    process.exitCode = 1;
  }
}
"#;

struct Engine {
    dir: tempfile::TempDir,
    host: String,
}

impl Engine {
    fn new(source: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("main.shiki"), source).unwrap();
        fs::write(dir.path().join("runner.mjs"), RUNNER).unwrap();
        let host = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("src/backend/wasmgc/host.mjs")
            .to_str()
            .unwrap()
            .replace('\\', "/");
        let root = if host.starts_with('/') { "" } else { "/" };
        Self {
            dir,
            host: format!("file://{root}{host}"),
        }
    }

    fn build(&self, seed: bool, target: &str) {
        let out = shiki(
            self.dir.path(),
            seed,
            &[
                "build",
                "main.shiki",
                "--target",
                target,
                "-o",
                "guest.wasm",
            ],
        );
        assert!(out.status.success(), "{target} stage0={seed}: {out:?}");
    }

    /// Without `stack` the engine keeps its default and nobody states it.
    fn run(&self, target: &str, stack: Option<u32>) -> Output {
        let mut command;
        if target == "wasm-gc" {
            command = Command::new("node");
            let mb = stack.unwrap_or(0) >> 20;
            command.args(["runner.mjs", &self.host, "guest.wasm", &mb.to_string()]);
        } else {
            command = Command::new("wasmtime");
            command.args(["run", "-C", "cache=n", "-W"]);
            if let Some(stack) = stack {
                command
                    .arg(format!("{FEATURES},max-wasm-stack={stack}"))
                    .arg(format!("--env=SHIKI_WASM_STACK={stack}"));
            } else {
                command.arg(FEATURES);
            }
            command.arg("guest.wasm");
        }
        command.current_dir(&self.dir).output().unwrap()
    }
}

/// Unbounded recursion stops with SHK-R005 before any engine limit, whatever
/// the function needs per call, on the default and on configured stacks.
#[test]
fn the_engine_stack_never_preempts_the_diagnostic() {
    if !tools() {
        return;
    }
    let list = |k: usize, f: &dyn Fn(usize) -> String| (0..k).map(f).collect::<String>();
    let recursive = "@derive(Eq)\nenum L { Nil, Cons(Int, L) }\nfn build(n: Int) -> L { let mut l = L.Nil\n  for i in 0..<n { l = L.Cons(i, l) }\n  l }";
    let cases: Vec<(&str, String, String)> = vec![
        (
            "tiny",
            "fn f(n: Int) -> Int { 1 + f(n + 1) }".into(),
            "f(0)".into(),
        ),
        // Values that live across blocks take the most stack per local.
        (
            "24 live locals",
            format!(
                "fn f(n: Int) -> Int {{\n{}  let r = if n < 0 {{ 1 }} else {{ f(n + 1) }}\n  r{}\n}}",
                list(24, &|i| format!("  let v{i} = n % {} + {i}\n", i + 3)),
                list(24, &|i| format!(" ^ v{i}"))
            ),
            "f(0)".into(),
        ),
        (
            "256 live locals",
            format!(
                "fn f(n: Int) -> Int {{\n{}  let r = if n < 0 {{ 1 }} else {{ f(n + 1) }}\n  r{}\n}}",
                list(256, &|i| format!("  let v{i} = n % {} + {i}\n", i + 3)),
                list(256, &|i| format!(" ^ v{i}"))
            ),
            "f(0)".into(),
        ),
        (
            "128 parameters",
            format!(
                "fn f(n: Int{}) -> Int {{ 1 + f(n + 1{}) + p0 }}",
                list(128, &|i| format!(", p{i}: Int")),
                list(128, &|i| format!(", p{}", (i + 1) % 128))
            ),
            format!("f(0{})", list(128, &|i| format!(", {i}"))),
        ),
        (
            "live strings",
            format!(
                "fn f(n: Int, s: String) -> Int {{\n{}  let r = if n < 0 {{ 1 }} else {{ f(n + 1, s) }}\n  r{}\n}}",
                list(64, &|i| format!("  let v{i} = s + \"{i}\"\n")),
                list(64, &|i| format!(" ^ v{i}.len()"))
            ),
            "f(0, \"x\")".into(),
        ),
        (
            "large struct",
            format!(
                "struct Big {{ {} }}\nfn f(n: Int, b: Big) -> Int {{ let c = Big {{ x0: n{} }}\n  let r = f(n + 1, c)\n  r ^ c.x0 ^ b.x63 }}",
                (0..64)
                    .map(|i| format!("x{i}: Int"))
                    .collect::<Vec<_>>()
                    .join(", "),
                list(63, &|i| format!(", x{0}: b.x{0}", i + 1))
            ),
            format!(
                "f(0, Big {{ {} }})",
                (0..64)
                    .map(|i| format!("x{i}: {i}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        ),
        (
            "many blocks",
            format!(
                "fn f(n: Int) -> Int {{\n  let mut k = n\n{}  1 + f(k + 1)\n}}",
                list(100, &|i| format!(
                    "  if n % {} == 1 {{ k = k ^ {i} }}\n",
                    i + 2
                ))
            ),
            "f(0)".into(),
        ),
        // The budget counts bytes, so mixed frame sizes add up.
        (
            "small and large frames",
            format!(
                "fn t(n: Int) -> Int {{ 1 + t(n + 1) }}\nfn f(n: Int) -> Int {{\n{}  let r = if n == 0 {{ t(0) }} else {{ f(n - 1) }}\n  r{}\n}}\nfn g(n: Int) -> Int {{ if n == 0 {{ f(60) }} else {{ 1 + g(n - 1) }} }}",
                list(64, &|i| format!("  let v{i} = n % {} + {i}\n", i + 3)),
                list(64, &|i| format!(" ^ v{i}"))
            ),
            "g(900)".into(),
        ),
        (
            "closure",
            "fn f(n: Int) -> Int { let g = fn(x: Int) { 1 + f(x + 1) }; g(n) }".into(),
            "f(0)".into(),
        ),
        (
            "function value",
            "fn ap(g: fn(Int) -> Int, x: Int) -> Int { g(x) + 1 }\nfn f(n: Int) -> Int { ap(f, n + 1) + 1 }".into(),
            "f(0)".into(),
        ),
        (
            "dyn",
            "trait Rec { fn go(self: Self, n: Int) -> Int }\nstruct Acc { k: Int }\nimpl Rec for Acc { fn go(self: Self, n: Int) -> Int { self.k + f(self, n + 1) } }\nfn f(r: dyn Rec, n: Int) -> Int { r.go(n) + 1 }".into(),
            "f(Acc { k: 1 }, 0)".into(),
        ),
        (
            "defer",
            "fn f(n: Int) -> Int effects { Console } {\n  defer { if n < 3 { println(n) } }\n  1 + f(n + 1)\n}".into(),
            "f(0)".into(),
        ),
    ];
    each(&cases, |(name, items, call)| {
        let engine = Engine::new(&program(items, &format!("  println({call})")));
        let expected = if *name == "defer" {
            "start\n2\n1\n0\nmain cleanup\n"
        } else {
            "start\nmain cleanup\n"
        };
        for seed in stages() {
            for target in TARGETS {
                engine.build(seed, target);
                for stack in [None, Some(8 << 20), Some(256 << 20)] {
                    let out = engine.run(target, stack);
                    let stderr = String::from_utf8_lossy(&out.stderr);
                    let at = format!("{name} {target} stage0={seed} {stack:?}: {stderr}");
                    assert_eq!(out.status.code(), Some(1), "{at}");
                    assert_eq!(String::from_utf8_lossy(&out.stdout), expected, "{at}");
                    assert!(
                        stderr.contains("SHK-R005") && stderr.contains("call depth limit exceeded"),
                        "{at}"
                    );
                    assert!(!ENGINE.iter().any(|e| stderr.contains(e)), "{at}");
                }
            }
        }
    });
    // Printing and comparing a recursive value recurse in the engine too. A
    // value that no longer fits is not printed in part.
    let deep = |body: &str| {
        program(
            &format!(
                "{recursive}\nfn f(n: Int, a: L, b: L) -> Int effects {{ Console }} {{\n  if n == 0 {{ {body}; 0 }} else {{ 1 + f(n - 1, a, b) }}\n}}"
            ),
            "  println(f(1000, build(9000), build(9000)))",
        )
    };
    each(&[deep("println(a)"), deep("println(a == b)")], |source| {
        let engine = Engine::new(source);
        for seed in stages() {
            for target in TARGETS {
                engine.build(seed, target);
                let out = engine.run(target, None);
                let at = format!("{target} stage0={seed}: {out:?}");
                assert_eq!(out.stdout, b"start\nmain cleanup\n", "{at}");
                assert!(
                    String::from_utf8_lossy(&out.stderr).contains("SHK-R005"),
                    "{at}"
                );
                let out = engine.run(target, Some(256 << 20));
                assert!(out.status.success(), "{target} stage0={seed}: {out:?}");
                assert!(out.stdout.ends_with(b"1000\nmain cleanup\n"));
            }
        }
    });
}

/// What the default stacks do run, and how a host states a larger one.
#[test]
fn default_and_stated_stacks() {
    if !tools() {
        return;
    }
    let engine = Engine::new(&program(
        "fn f(n: Int) -> Int { if n == 0 { 0 } else { 1 + f(n - 1) } }\nfn go(n: Int, a: Int) -> Int { if n == 0 { a } else { go(n - 1, a + n) } }",
        "  println(go(9998, 0))\n  println(f(2000))\n  println(f(9998))",
    ));
    let shallow: &[u8] = b"start\n49985001\n2000\nmain cleanup\n";
    let deep: &[u8] = b"start\n49985001\n2000\n9998\nmain cleanup\n";
    for seed in stages() {
        for target in TARGETS {
            engine.build(seed, target);
            // A self tail call takes no stack, so it reaches the logical
            // limit. The default stack holds at least 2,000 small frames.
            let out = engine.run(target, None);
            assert_eq!(out.stdout, shallow, "{target} stage0={seed}: {out:?}");
            assert!(String::from_utf8_lossy(&out.stderr).contains("SHK-R005"));
            let out = engine.run(target, Some(8 << 20));
            assert_eq!(out.stdout, deep, "{target} stage0={seed}: {out:?}");
            assert!(out.status.success());
        }
    }
    // The guest trusts only a complete decimal number from 128 KiB to 256 MiB.
    // Any other text leaves the default.
    for (value, expected) in [
        ("", shallow),
        ("x", shallow),
        ("0", shallow),
        ("-100", shallow),
        ("+8388608", shallow),
        (" 8388608", shallow),
        ("8388608 ", shallow),
        ("4096", shallow),
        ("131071", shallow),
        ("8MiB", shallow),
        ("268435456garbage", shallow),
        ("268435457", shallow),
        ("4294967296", shallow),
        // 2^32 + 8 MiB and 2^64 + 8 MiB wrap to a valid size.
        ("4303355904", shallow),
        ("18446744073717940224", shallow),
        ("99999999999999999999", shallow),
        ("131072", b"start\n49985001\nmain cleanup\n"),
        ("8388608", deep),
        ("0008388608", deep),
        ("268435456", deep),
    ] as [(&str, &[u8]); 20]
    {
        let out = Command::new("wasmtime")
            .current_dir(&engine.dir)
            .args(["run", "-C", "cache=n", "-W"])
            .arg(format!("{FEATURES},max-wasm-stack=268435456"))
            .arg(format!("--env=SHIKI_WASM_STACK={value}"))
            .arg("guest.wasm")
            .output()
            .unwrap();
        assert_eq!(out.stdout, expected, "{value}: {out:?}");
    }
    engine.build(true, "wasm-gc");
    let script = "const { instantiate } = await import(process.argv[1]); const { readFileSync } = await import('node:fs'); for (const stackSize of [0, -1, 1.5, NaN, 'x']) { try { await instantiate(readFileSync('guest.wasm'), { stackSize }); console.log('accepted', stackSize) } catch (e) { console.log(e.code) } }";
    let out = Command::new("node")
        .current_dir(&engine.dir)
        .args(["--input-type=module", "-e", script, &engine.host])
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        "SHK-B002\n".repeat(5),
        "{out:?}"
    );
}

/// #901. The copies of guarded leaves and `i32.rotl` change the locals of a
/// frame, and a function that was inlined takes no frame. Neither may let the
/// engine end the guest, nor move the logical limit of 10,000 frames.
#[test]
fn rotations_keep_the_call_depth_and_the_stack() {
    if !tools() {
        return;
    }
    let list = |k: usize, f: &dyn Fn(usize) -> String| (0..k).map(f).collect::<String>();
    let rot = "fn rot(x: Int, k: Int) -> Int { let v = x & 4294967295; ((v << k) | (v >> (32 - k))) & 4294967295 }\n";
    // Rotations in the source of the recursive function itself.
    let turn = |k: usize| {
        format!(
            "((n + {k} & 4294967295) << {0} | (n + {k} & 4294967295) >> {1}) & 4294967295",
            k % 31 + 1,
            31 - k % 31
        )
    };
    let lets = |k: usize| list(k, &|i| format!("  let v{i} = {}\n", turn(i)));
    let uses = |k: usize| list(k, &|i| format!(" ^ v{i}"));
    // Calls that are copied into the caller of the recursion only.
    let mix = |k: usize| {
        list(k, &|i| {
            format!("  let v{i} = rot(n + {i}, {})\n", i % 31 + 1)
        })
    };
    let tiny = "fn f(n: Int) -> Int { if n == 0 { 0 } else { 1 + f(n - 1) } }";
    let entered = |k: usize, f: &str| {
        format!(
            "{rot}{f}\nfn enter(n: Int) -> Int {{\n{}  let r = f(n)\n  r{}\n}}",
            mix(k),
            uses(k)
        )
    };
    // The other frames beside the n + 1 of `f(n)`: `main`, `enter`, `rot`.
    let cases = [
        (
            "one rotation",
            format!(
                "fn f(n: Int) -> Int {{ if n == 0 {{ 1 }} else {{ {} ^ f(n - 1) }} }}",
                turn(6)
            ),
            "f",
            1,
        ),
        (
            "24 live rotations in one block",
            format!(
                "fn f(n: Int) -> Int {{\n  if n == 0 {{ return 1 }}\n{}  let r = f(n - 1)\n  r{}\n}}",
                lets(24),
                uses(24)
            ),
            "f",
            1,
        ),
        (
            "64 live rotations across blocks",
            format!(
                "fn f(n: Int) -> Int {{\n{}  let r = if n == 0 {{ 1 }} else {{ f(n - 1) }}\n  r{}\n}}",
                lets(64),
                uses(64)
            ),
            "f",
            1,
        ),
        (
            "50 copies around the recursion",
            entered(50, tiny),
            "enter",
            2,
        ),
        (
            "copies around rotations and calls",
            entered(
                50,
                &format!(
                    "fn f(n: Int) -> Int {{\n  let a = rot(n, 7)\n{}  let r = if n == 0 {{ 1 }} else {{ f(n - 1) }}\n  r ^ a{}\n}}",
                    lets(8),
                    uses(8)
                ),
            ),
            "enter",
            3,
        ),
        // The last frame is a leaf that could be copied, but for its caller.
        (
            "a rotation at the limit",
            format!(
                "{rot}fn f(n: Int) -> Int {{ if n == 0 {{ rot(9, 7) }} else {{ 1 + f(n - 1) }} }}"
            ),
            "f",
            2,
        ),
    ];
    each(&cases, |(name, items, call, others)| {
        // 9,999 and 10,000 frames, then one too many.
        let last = 9999 - others;
        let depths = [1, 100, 2500, 5000, 7500, last - 1, last, last + 1];
        let body = list(depths.len(), &|i| {
            format!("  println({call}({}))\n", depths[i])
        });
        let engine = Engine::new(&program(items, &body));
        let reference = shiki(engine.dir.path(), true, &["run", "main.shiki"]);
        let reference = String::from_utf8(reference.stdout).unwrap();
        let expected: Vec<_> = reference.lines().collect();
        // `start`, the depths within the limit and the cleanup.
        assert_eq!(expected.len(), depths.len() + 1, "{name}: {reference}");
        for seed in stages() {
            for target in TARGETS {
                engine.build(seed, target);
                let small = if target == "wasm-gc" {
                    2 << 20
                } else {
                    128 << 10
                };
                for stack in [
                    None,
                    Some(small),
                    Some(3 << 20),
                    Some(8 << 20),
                    Some(64 << 20),
                ] {
                    let out = engine.run(target, stack);
                    let stderr = String::from_utf8_lossy(&out.stderr);
                    let stdout = String::from_utf8_lossy(&out.stdout);
                    let at = format!("{name} {target} stage0={seed} {stack:?}: {stdout} {stderr}");
                    assert_eq!(out.status.code(), Some(1), "{at}");
                    assert_eq!(stderr.matches("SHK-R005").count(), 1, "{at}");
                    assert!(stderr.contains("call depth limit exceeded"), "{at}");
                    assert!(!ENGINE.iter().any(|e| stderr.contains(e)), "{at}");
                    // A small stack stops earlier, but with the same results.
                    let lines: Vec<_> = stdout.lines().collect();
                    assert_eq!(lines.last(), expected.last(), "{at}");
                    assert!(lines.len() > 2, "{at}");
                    assert_eq!(
                        lines[..lines.len() - 1],
                        expected[..lines.len() - 1],
                        "{at}"
                    );
                    // Stage 0 shifts in a function, which takes a frame more.
                    if stack == Some(64 << 20) && !seed {
                        assert_eq!(lines, expected, "{at}");
                    }
                }
            }
        }
    });
}
