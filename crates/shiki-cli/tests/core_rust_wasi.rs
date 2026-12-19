//! Black-box parity at the compiled CLI boundary (ADR 0270).
use serde_json::Value;
use std::{
    fs,
    process::{Command, Output},
};

fn run(src: &str, target: &str, pipeline: &str, route: &str) -> Output {
    let dir = tempfile::tempdir().unwrap();
    let trace = dir.path().join("trace");
    fs::write(dir.path().join("main.shiki"), src).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_shiki"))
        .current_dir(dir.path())
        .env_remove("SHIKI_TEST_FORCE_LEGACY_FALLBACK")
        .env("SHIKI_PIPELINE_TRACE", &trace)
        .args([
            "run",
            "main.shiki",
            "--format=json",
            "--target",
            target,
            "--pipeline",
            pipeline,
        ])
        .output()
        .unwrap();
    let record: Value =
        serde_json::from_slice(&fs::read(trace).unwrap_or_else(|_| panic!("{out:?}"))).unwrap();
    assert_eq!(record["actualRoute"], route, "{target} {out:?}");
    if route == "unsupported" || route == "legacy_fallback" {
        assert_eq!(record["reason"], "core_unsupported");
    }
    out
}
fn compare(src: &str, stdout: &str, trap: Option<(&str, &str)>) {
    for target in ["native", "wasm"] {
        let core = run(src, target, "core", "core");
        assert_eq!(core.stdout, stdout.as_bytes(), "{target} {core:?}");
        if let Some((code, needle)) = trap {
            assert_eq!(core.status.code(), Some(1));
            let d: Value = serde_json::from_slice(&core.stderr).unwrap();
            let start = src.find(needle).unwrap();
            assert_eq!(d["code"], code, "{d}");
            assert_eq!(d["span"]["startByte"], start);
            assert_eq!(d["span"]["endByte"], start + needle.len());
        } else {
            assert!(core.status.success(), "{core:?}")
        }
        let old = run(src, target, "legacy", "legacy");
        assert_eq!(core, old, "{target}");
    }
}
#[test]
fn recursive_values_parallel_copies_and_borrowed_storage() {
    compare(
        r#"
enum List { Nil, Cons(Int, List) }
struct Pair[A, B] { a: A, b: B }
fn sum(l: List) -> Int {
  match l { List.Nil => 0, List.Cons(h, t) => h + sum(t) }
}
fn main() effects { Console } {
 let xs = List.Cons(3, List.Cons(4, List.Nil))
 println(xs)
 println(sum(xs))
 let mut lists = [List.Nil]
 let before = lists.as_slice()
 lists[0] = xs
 println(before)
 println(lists.as_slice().to_array().push(List.Nil))
 println(Pair { a: 1, b: true })
 println((1, true))
 println((1, "字"))
 let mut a = [1, 2]
 let v = a.as_slice()
 a[1] = 9
 println(v)
 println(a.push(3))
 println("a式字".view(1, 3).view(0, 1))
}
"#,
        "Cons(3, Cons(4, Nil))\n7\n[Nil]\n[Cons(3, Cons(4, Nil)), Nil]\nPair { a: 1, b: true }\n(1, true)\n(1, \"字\")\n[1, 2]\n[1, 9, 3]\n式\n",
        None,
    );
    compare(
        include_str!("../../../scripts/core_cases/dispatch.shiki"),
        "12\n1\nSome(1)\ny\n8\n3\n28\ny\n2\n5\n",
        None,
    )
}
#[test]
fn first_trap_survives_cleanup() {
    compare(
        include_str!("../../../scripts/core_cases/cleanup.shiki"),
        "1\n3\n2\n",
        Some(("SHK-R004", "x > 0")),
    );
    compare(
        r#"// 式
fn bad(i: Int) -> Int effects { Console } {
  defer { println("last") }
  errdefer { println("first"); println(1 / i) }
  let a = [1]
  a[i - 1]
}
fn main() effects { Console } { println(bad(0)) }
"#,
        "first\nlast\n",
        Some(("SHK-R007", "i - 1")),
    );
}
#[test]
fn checked_arithmetic() {
    for (expr, code) in [
        ("Int.MIN / -1", "SHK-R001"),
        ("Int.MIN % -1", "SHK-R001"),
        ("-Int.MIN", "SHK-R001"),
        ("3 % 0", "SHK-R002"),
    ] {
        compare(
            &format!("// 界\nfn main() effects {{ Console }} {{ println({expr}) }}\n"),
            "",
            Some((code, expr)),
        );
    }
}
#[test]
fn fallback_precedes_console() {
    let src = "fn main() effects { Console } { println(42); println(0.5 < 1.0) }";
    for target in ["native", "wasm"] {
        let refused = run(src, target, "core", "unsupported");
        assert!(refused.stdout.is_empty());
        assert_eq!(
            serde_json::from_slice::<Value>(&refused.stderr).unwrap()["code"],
            "SHK-B001"
        );
        let auto = run(src, target, "auto", "legacy_fallback");
        assert_eq!(auto.stdout, b"42\ntrue\n");
        assert_eq!(auto, run(src, target, "legacy", "legacy"));
    }
}

#[test]
fn explicit_backtrace_matches_core_vm() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("main.shiki"),
        include_str!("../../../scripts/core_cases/cleanup.shiki"),
    )
    .unwrap();
    let trace = |target: &str| {
        let out = Command::new(env!("CARGO_BIN_EXE_shiki"))
            .current_dir(dir.path())
            .env("SHIKI_BACKTRACE", "full")
            .env_remove("SHIKI_TEST_FORCE_LEGACY_FALLBACK")
            .args([
                "run",
                "main.shiki",
                "--pipeline",
                "core",
                "--target",
                target,
                "--format=json",
            ])
            .output()
            .unwrap();
        let d: Value = serde_json::from_slice(&out.stderr).unwrap();
        assert_eq!(d["backtrace"][0]["function"], "positive", "{d}");
        d
    };
    let vm = trace("interpreter");
    for target in ["native", "wasm"] {
        assert_eq!(vm, trace(target))
    }
}

#[test]
fn function_item_recursion_depth_6000() {
    compare(
        "fn rec(n: Int) -> Int { if n == 0 { 0 } else { let f = rec; f(n - 1) } }\nfn main() effects { Console } { println(rec(6000)) }\n",
        "0\n",
        None,
    );
}

#[test]
fn function_item_depth_overflow_reports_callee_span() {
    let src = "fn rec(n: Int) -> Int { let f = rec; f(n + 1) }\nfn main() effects { Console } { println(rec(0)) }\n";
    compare(src, "", Some(("SHK-R005", "rec")));
    let vm = run(src, "interpreter", "core", "core");
    for target in ["native", "wasm"] {
        assert_eq!(run(src, target, "core", "core"), vm, "{target}");
    }
}

#[test]
fn function_item_backtrace_elides_synthetic_thunk() {
    let dir = tempfile::tempdir().unwrap();
    let src = "fn boom(x: Int) -> Int { 1 / x }\nfn main() effects { Console } { let f = boom; println(f(0)) }\n";
    fs::write(dir.path().join("main.shiki"), src).unwrap();
    let trace = |target: &str| {
        let out = Command::new(env!("CARGO_BIN_EXE_shiki"))
            .current_dir(dir.path())
            .env("SHIKI_BACKTRACE", "full")
            .env_remove("SHIKI_TEST_FORCE_LEGACY_FALLBACK")
            .args([
                "run",
                "main.shiki",
                "--pipeline",
                "core",
                "--target",
                target,
                "--format=json",
            ])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(1), "{target} {out:?}");
        let d: Value = serde_json::from_slice(&out.stderr).unwrap();
        let frames: Vec<&str> = d["backtrace"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| f["function"].as_str().unwrap())
            .collect();
        assert_eq!(frames, ["boom", "main"], "{target} {d}");
        d
    };
    let vm = trace("interpreter");
    for target in ["native", "wasm"] {
        assert_eq!(vm, trace(target), "{target}");
    }
}

#[test]
#[ignore = "local performance experiment, ADR 0270"]
fn measure_codegen() {
    use std::time::Instant;
    let dir = tempfile::tempdir().unwrap();
    let programs = [
        (
            "recursion",
            "fn fib(n: Int) -> Int { if n < 2 { n } else { fib(n - 1) + fib(n - 2) } }\nfn main() effects { Console } { println(fib(30)) }",
        ),
        (
            "match",
            "enum Step { Add(Int), Skip }\nfn step(n: Int) -> Step { if n % 3 == 0 { Step.Skip } else { Step.Add(n) } }\nfn main() effects { Console } { let mut s = 0; for i in 0..<100000 { match step(i) { Step.Add(v) if v > 0 => { s = s + v }, _ => (), } }; println(s) }",
        ),
        (
            "view",
            "fn sum(local xs: Slice[Int]) -> Int { let mut s = 0; for i in 0..<100000 { s = s + xs[i % xs.len()] }; s }\nfn main() effects { Console } { println(sum([2, 3, 4].as_slice())) }",
        ),
        (
            "dispatch",
            "trait Score { fn score(self: Self) -> Int }\nimpl Score for Int { fn score(self: Self) -> Int { self * 2 } }\nfn main() effects { Console } { let x: dyn Score = 3; let k = 1; let f = fn(n: Int) -> Int { n + k }; let mut s = 0; for i in 0..<100000 { s = s + f(x.score()) }; println(s) }",
        ),
    ];
    for (label, src) in programs {
        let ast = shiki_syntax::parse(src).unwrap();
        let checked = shiki_interpreter::check(&ast).unwrap();
        fs::write(dir.path().join("main.shiki"), src).unwrap();
        let mut expected = None;
        for target in ["native", "wasm"] {
            let wasm = target == "wasm";
            for mode in ["legacy", "core"] {
                let lowered = if mode == "legacy" {
                    checked.lower_linked("", wasm).unwrap()
                } else {
                    checked.lower_core_rust("", wasm).unwrap()
                };
                let mut times = vec![];
                for n in 0..4 {
                    let start = Instant::now();
                    let out = Command::new(env!("CARGO_BIN_EXE_shiki"))
                        .current_dir(dir.path())
                        .args([
                            "build",
                            "main.shiki",
                            "-o",
                            &format!("app{n}"),
                            "--target",
                            target,
                            "--pipeline",
                            mode,
                        ])
                        .output()
                        .unwrap();
                    assert!(out.status.success(), "{label}: {out:?}");
                    if n > 0 {
                        times.push(start.elapsed().as_secs_f64() * 1000.)
                    }
                }
                let mut runs = vec![];
                for _ in 0..7 {
                    let mut cmd = if wasm {
                        let mut node = Command::new("node");
                        node.args(["--no-warnings","-e","const w=new (require('node:wasi').WASI)({version:'preview1'});w.start(new WebAssembly.Instance(new WebAssembly.Module(require('fs').readFileSync('app3')),w.getImportObject()))"]);
                        node
                    } else {
                        Command::new(dir.path().join("app3"))
                    };
                    let start = Instant::now();
                    let out = cmd.current_dir(dir.path()).output().unwrap();
                    runs.push(start.elapsed().as_secs_f64() * 1000.);
                    assert!(out.status.success(), "{out:?}");
                    assert_eq!(expected.get_or_insert(out.stdout.clone()), &out.stdout);
                }
                times.sort_by(f64::total_cmp);
                runs.sort_by(f64::total_cmp);
                println!(
                    "{label} {target} {mode} {} {:.1} {:.2}",
                    lowered.code.len(),
                    times[1],
                    runs[3]
                );
            }
        }
    }
}

#[test]
fn build_routes_before_writing() {
    let dir = tempfile::tempdir().unwrap();
    let artifact = dir.path().join("artifact");
    let trace = dir.path().join("trace");
    let source = dir.path().join("main.shiki");
    let build = |target: &str, pipeline: &str, expected: &str| {
        fs::write(&trace, "").unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_shiki"))
            .current_dir(dir.path())
            .env_remove("SHIKI_TEST_FORCE_LEGACY_FALLBACK")
            .env("SHIKI_PIPELINE_TRACE", &trace)
            .args([
                "build",
                "main.shiki",
                "--target",
                target,
                "--pipeline",
                pipeline,
                "-o",
                "artifact",
            ])
            .output()
            .unwrap();
        let row: Value = serde_json::from_slice(&fs::read(&trace).unwrap()).unwrap();
        assert_eq!(row["command"], "build");
        assert_eq!(row["actualRoute"], expected, "{out:?}");
        assert_eq!(out.status.success(), expected == "core", "{out:?}");
    };
    for target in ["native", "wasm"] {
        fs::write(
            &source,
            "struct Point { x: Int }\nfn main() effects { Console } { println(Point { x: 3 }) }",
        )
        .unwrap();
        for mode in ["core", "auto"] {
            build(target, mode, "core");
            assert!(artifact.is_file());
        }
        fs::write(
            &source,
            "fn main() effects { Console } { println(0.5 < 1.0) }",
        )
        .unwrap();
        fs::write(&artifact, "keep").unwrap();
        build(target, "core", "unsupported");
        assert_eq!(fs::read(&artifact).unwrap(), b"keep");
    }
    build("mir", "core", "unsupported");
}

#[test]
fn value_depth_traps_at_first_excess_constructor_and_unwinds() {
    for (target, limit) in [("wasm", 10_000), ("native", 100_000)] {
        let src = format!(
            r#"enum L {{ Nil, Cons(Int, L) }}
fn main() effects {{ Console }} {{
  defer {{ println("cleanup") }}
  let mut m = L.Nil
  for i in 0..<{iterations} {{
    if i == {last} {{ println("at limit") }}
    m = L.Cons(i, m)
    if i == {last} {{ println("past limit") }}
  }}
  println("built")
}}
"#,
            iterations = limit + 1,
            last = limit - 1,
        );
        let out = run(&src, target, "core", "core");
        assert_eq!(out.status.code(), Some(1), "{target} {out:?}");
        assert_eq!(out.stdout, b"at limit\ncleanup\n", "{target} {out:?}");
        let d: Value = serde_json::from_slice(&out.stderr).unwrap();
        assert_eq!(d["code"], "SHK-R005", "{d}");
        assert_eq!(d["message"], "value depth limit exceeded", "{d}");
        let constructor = "L.Cons(i, m)";
        let start = src.find(constructor).unwrap();
        assert_eq!(d["span"]["startByte"], start, "{d}");
        assert_eq!(d["span"]["endByte"], start + constructor.len(), "{d}");
    }
}
