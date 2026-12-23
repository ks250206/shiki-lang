//! Issue #641. Traps, recursion and engine stacks of the three Wasm targets,
//! against the interpreter. Stage 0 always runs. Stage 2 runs when
//! `SHIKI_TEST_STAGE2`, `SHIKI_STAGE2_BIN` or an embedded Stage 2 is available.
#![cfg(not(target_family = "wasm"))]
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

fn stage2() -> Option<std::ffi::OsString> {
    std::env::var_os("SHIKI_TEST_STAGE2").or_else(|| std::env::var_os("SHIKI_STAGE2_BIN"))
}

fn stages() -> Vec<bool> {
    let stage2 = cfg!(shiki_embedded_stage2) || stage2().is_some();
    if stage2 {
        vec![true, false]
    } else {
        vec![true]
    }
}

fn shiki(dir: &Path, seed: bool, args: &[&str]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_shiki"));
    command.current_dir(dir).args(args);
    if seed {
        command
            .env("SHIKI_FRONTEND", "stage0")
            .env_remove("SHIKI_STAGE2_BIN");
    } else if let Some(stage) = stage2() {
        command.env("SHIKI_STAGE2_BIN", stage);
    }
    command.output().unwrap()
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

/// The status, both streams and the JSON diagnostic equal the interpreter's.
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
                let out = shiki(dir.path(), seed, &args);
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
fn checked_traps_match_the_interpreter() {
    let min = "  let m = say(-9223372036854775807) - 1\n  let k = say(-1)\n";
    let int = |name, expr: &str| case(name, "", &format!("{min}  println({expr})"));
    let index = |name, i: &str| {
        case(
            name,
            "",
            &format!("  let a = [1, 2, 3]\n  println(a[say({i})])"),
        )
    };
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
  const { run } = await import(args[0]);
  const r = await run(fs.readFileSync(args[1]), {
    ...(mb ? { stackSize: (mb - 1) << 20 } : {}),
    stdout: t => fs.writeSync(1, t),
    stderr: t => fs.writeSync(2, t),
  });
  if (!r.ok) {
    fs.writeSync(2, r.trap[0][4] + ": " + r.trap[0][5] + "\n");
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
    let shallow = b"start\n49985001\n2000\nmain cleanup\n";
    let deep = b"start\n49985001\n2000\n9998\nmain cleanup\n";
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
    // The guest ignores a stack below 64 KiB and a value without digits.
    for value in ["", "x", "4096", "8MiB"] {
        let out = Command::new("wasmtime")
            .current_dir(&engine.dir)
            .args(["run", "-C", "cache=n", "-W", FEATURES])
            .arg(format!("--env=SHIKI_WASM_STACK={value}"))
            .arg("guest.wasm")
            .output()
            .unwrap();
        assert_eq!(out.stdout, shallow, "{value}: {out:?}");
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
