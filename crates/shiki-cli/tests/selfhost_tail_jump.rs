//! #587: Stage 2 Native AOT (`--pipeline core`) runs verified self tail
//! recursion as a frame-reusing loop. Each program's stdout, stderr and exit
//! status equal the reference interpreter and the Stage 0 native build,
//! which keeps real calls. The CLIF has no self call, the physical stack
//! stays constant, and allocation counts balance (ADR 0281, ADR 0348).
#![cfg(not(target_family = "wasm"))]
use shiki_interpreter::{
    ir::{self, core::Exit},
    native_codegen,
};
#[path = "selfhost/stage1.rs"]
mod stage1;
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

const DEFS: &str = r#"struct P { x: Int, tag: String }
enum L { Nil, Cons(Int, L) }
fn sum(n: Int, acc: Int) -> Int { if n <= 0 { acc } else { sum(n - 1, acc + n) } }
fn swap(n: Int, a: String, b: String) -> String { if n == 0 { a + "|" + b } else { swap(n - 1, b, a) } }
fn dup(n: Int, x: String, y: String) -> String { if n == 0 { x + y } else { dup(n - 1, x, x) } }
fn build(n: Int, acc: L) -> L { if n == 0 { acc } else { build(n - 1, L.Cons(n, acc)) } }
fn len(l: L, acc: Int) -> Int { match l { L.Nil => acc, L.Cons(_, rest) => len(rest, acc + 1) } }
fn grow(n: Int, xs: Array[Int]) -> Array[Int] { if n == 0 { xs } else { grow(n - 1, xs.push(n)) } }
fn walk(n: Int, p: P, keep: P) -> P {
  if n == 0 { P { x: p.x + keep.x, tag: p.tag + keep.tag } } else { walk(n - 1, P { x: p.x + 1, tag: p.tag }, keep) }
}
fn boom(n: Int, acc: Int) -> Int { if n == 0 { acc } else { boom(n - 1, acc + 1000000000000000000) } }
fn idx(i: Int, xs: Array[String], acc: String) -> String { if i == 10 { acc } else { idx(i + 1, xs, acc + xs[i]) } }
fn forever(n: Int) -> Int { forever(n + 1) }
fn spin(n: Int, s: String, acc: Int) -> Int { if n == 0 { acc } else { spin(n - 1, s, if s + s == s { acc } else { acc + 1 }) } }
fn fact(n: Int) -> Int { if n == 0 { 1 } else { n * fact(n - 1) } }
fn effect(n: Int) -> Int effects { Console } { if n == 0 { 0 } else { println(n); effect(n - 1) } }
fn cleanup(n: Int) -> Int effects { Console } { defer { println(n) }; if n == 0 { 0 } else { cleanup(n - 1) } }
"#;

/// (name, main body, functions expected to run as tail loops)
const CASES: &[(&str, &str, &[&str])] = &[
    ("sum", "println(sum(9000, 0))", &["sum"]),
    (
        "swap",
        "let a = \"left\"\n  let b = \"right\"\n  println(swap(7, a, b))\n  println(swap(8, a, b))\n  println(a + b)",
        &["swap"],
    ),
    (
        "duplicate",
        "let x = \"x\"\n  println(dup(3, x, \"y\"))\n  println(dup(0, x, \"y\"))\n  println(x)",
        &["dup"],
    ),
    (
        "shared_adts",
        "let l = build(2000, L.Nil)\n  println(len(l, 0))\n  println(len(build(3, l), 0))\n  let base = [100, 200]\n  println(grow(5, base))\n  println(base)\n  let keep = P { x: 10, tag: \"k\" }\n  let p = walk(500, P { x: 0, tag: \"p\" }, keep)\n  println(p.tag + keep.tag)\n  println(p.x)",
        &["build", "len", "grow", "walk"],
    ),
    (
        "overflow_with_defer",
        "defer { println(\"cleanup\") }\n  println(\"start\")\n  println(boom(20, 0))",
        &["boom"],
    ),
    (
        "bounds",
        "let xs = [\"a\", \"b\", \"c\", \"d\", \"e\"]\n  println(idx(0, xs, \"\"))",
        &["idx"],
    ),
    ("depth_ok", "println(sum(9998, 0))", &["sum"]),
    ("depth_limit", "println(sum(9999, 0))", &["sum"]),
    ("forever", "println(forever(0))", &["forever"]),
    (
        "ordinary_calls",
        "println(effect(2))\n  println(cleanup(2))\n  println(fact(20))\n  println(fact(20000))",
        &[],
    ),
];

fn source(body: &str) -> String {
    format!("{DEFS}fn main() effects {{ Console }} {{\n  {body}\n}}\n")
}

fn ok(cmd: &mut Command) -> Output {
    let o = cmd.output().unwrap();
    assert!(o.status.success(), "{cmd:?}: {o:?}");
    o
}

fn run(dir: &Path, exe: &str, envs: &[(&str, &str)]) -> Output {
    Command::new(dir.join(exe))
        .current_dir(dir)
        .arg("--format=json")
        .env("SHIKI_BACKTRACE", "full")
        .envs(envs.iter().copied())
        .output()
        .unwrap()
}

fn same(a: &Output, b: &Output, what: &str) {
    assert_eq!(a.status.code(), b.status.code(), "{what}");
    assert_eq!(
        String::from_utf8_lossy(&a.stdout),
        String::from_utf8_lossy(&b.stdout),
        "{what}"
    );
    assert_eq!(
        String::from_utf8_lossy(&a.stderr),
        String::from_utf8_lossy(&b.stderr),
        "{what}"
    );
}

fn tail_functions(p: &ir::Program<ir::core::Function>) -> Vec<String> {
    p.functions
        .iter()
        .filter(|f| {
            f.blocks
                .iter()
                .any(|b| matches!(b.terminator.as_ref().unwrap().kind, Exit::TailJump(_)))
        })
        .map(|f| f.signature.item.name.clone())
        .collect()
}

/// Bodies in a CLIF listing that declare a call to their own function.
fn self_calls(clif: &str) -> usize {
    clif.split("\nfunction ")
        .skip(1)
        .filter(|body| {
            let own = body.split('(').next().unwrap();
            body.lines().any(|line| {
                let line = line.trim_start();
                line.starts_with("fn")
                    && (line.contains(&format!("= {own} "))
                        || line.contains(&format!("= colocated {own} ")))
            })
        })
        .count()
}

fn counts_balance(dir: &Path, exe: &str, envs: &[(&str, &str)]) {
    let mut all = envs.to_vec();
    all.push(("SHIKI_NATIVE_COUNTS", "1"));
    let out = run(dir, exe, &all);
    let text = String::from_utf8_lossy(&out.stderr);
    let get = |key: &str| -> u64 {
        let at = text.find(key).unwrap_or_else(|| panic!("{key} in {text}")) + key.len();
        text[at..]
            .split(|c: char| !c.is_ascii_digit())
            .next()
            .unwrap()
            .parse()
            .unwrap()
    };
    assert_eq!(get("alloc_count="), get("free_count="), "{exe}: {text}");
}

#[test]
fn stage2_native_self_tail_loops() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let stage = dir.join("stage1.exe");
    stage1::build(&stage);
    let shiki = env!("CARGO_BIN_EXE_shiki");
    for &(name, body, tails) in CASES {
        let src = source(body);
        fs::write(dir.join("main.shiki"), &src).unwrap();
        for exe in ["app.exe", "reference.exe", "calls.exe"] {
            let _ = fs::remove_file(dir.join(exe));
        }
        // Stage 2 direct output, with and without the rewrite.
        ok(Command::new(&stage).current_dir(dir).args([
            "build",
            "main.shiki",
            "--target",
            "native",
            "--pipeline",
            "core",
            "-o",
            "app.exe",
        ]));
        ok(Command::new(&stage)
            .current_dir(dir)
            .env("SHIKI_OPT_DISABLE", "tail-rec")
            .args([
                "build",
                "main.shiki",
                "--target",
                "native",
                "--pipeline",
                "core",
                "-o",
                "calls.exe",
            ]));
        // Stage 0 native build: the same code generator with real calls.
        ok(Command::new(shiki)
            .current_dir(dir)
            .env_remove("SHIKI_STAGE2_BIN")
            .env_remove("SHIKI_TEST_EMITTER")
            .args([
                "build",
                "main.shiki",
                "--target",
                "native",
                "--pipeline",
                "core",
                "-o",
                "reference.exe",
            ]));
        let interpreter = Command::new(shiki)
            .current_dir(dir)
            .env("SHIKI_BACKTRACE", "full")
            .args(["run", "main.shiki", "--format=json"])
            .output()
            .unwrap();
        let actual = run(dir, "app.exe", &[]);
        same(&actual, &interpreter, name);
        same(&actual, &run(dir, "reference.exe", &[]), name);
        same(&actual, &run(dir, "calls.exe", &[]), name);
        counts_balance(dir, "app.exe", &[]);

        // The rewrite reaches the code generator: rebuild the bridge's
        // final Core from Stage 2's request and match its CLIF listing.
        let request: serde_json::Value = serde_json::from_slice(
            &ok(Command::new(&stage).current_dir(dir).args([
                "build",
                "main.shiki",
                "--emit",
                "core-json",
            ]))
            .stdout,
        )
        .unwrap();
        let mut core: ir::Program<ir::core::Function> =
            serde_json::from_value(request["core"].clone()).unwrap();
        assert!(tail_functions(&core).is_empty(), "{name}: Stage 2 Core");
        let verified = ir::opt::verify_aot(&mut core, &ir::opt::OptConfig::default()).unwrap();
        assert_eq!(tail_functions(verified.program()), tails, "{name}");
        let mut clif = String::new();
        native_codegen::verified_object_with_clif(&verified, |_, _| Ok(vec![0]), Some(&mut clif))
            .unwrap();
        let text = String::from_utf8(
            ok(Command::new(&stage).current_dir(dir).args([
                "build",
                "main.shiki",
                "--target",
                "native",
                "--emit",
                "clif",
            ]))
            .stdout,
        )
        .unwrap();
        assert!(!clif.is_empty() && text.ends_with(&clif), "{name}");
        // fact is the only real self call left; the others are loops.
        let recursive = usize::from(name == "ordinary_calls") * 3;
        assert_eq!(self_calls(&clif), recursive, "{name}");
        if !tails.is_empty() {
            let calls = String::from_utf8(
                ok(Command::new(&stage)
                    .current_dir(dir)
                    .env("SHIKI_OPT_DISABLE", "tail-rec")
                    .args([
                        "build",
                        "main.shiki",
                        "--target",
                        "native",
                        "--emit",
                        "clif",
                    ]))
                .stdout,
            )
            .unwrap();
            assert_eq!(self_calls(&calls), tails.len(), "{name}");
        }
        // Constant physical stack: 9,000 logical frames need about 700 KiB
        // as real calls, but the loop runs in 64 KiB. Linux only: macOS
        // process startup alone can exceed 64 KiB with 16 KiB pages.
        #[cfg(target_os = "linux")]
        if name == "sum" || name == "depth_ok" {
            let limited = |exe: &str| {
                Command::new("sh")
                    .current_dir(dir)
                    .args(["-c", &format!("ulimit -s 64 && exec ./{exe}")])
                    .output()
                    .unwrap()
            };
            let looped = limited("app.exe");
            assert_eq!(looped.stdout, actual.stdout, "{name}: {looped:?}");
            assert!(!limited("reference.exe").status.success(), "{name}");
            assert!(!limited("calls.exe").status.success(), "{name}");
        }
    }

    // The route record of the CLI with this Stage 2.
    fs::write(dir.join("main.shiki"), source("println(sum(9000, 0))")).unwrap();
    ok(Command::new(shiki)
        .current_dir(dir)
        .env("SHIKI_STAGE2_BIN", &stage)
        .env("SHIKI_PIPELINE_TRACE", dir.join("trace.jsonl"))
        .args([
            "build",
            "main.shiki",
            "--target",
            "native",
            "--pipeline",
            "core",
            "-o",
            "routed.exe",
        ]));
    let trace = fs::read_to_string(dir.join("trace.jsonl")).unwrap();
    let last: serde_json::Value = serde_json::from_str(trace.lines().last().unwrap()).unwrap();
    assert_eq!(
        (&last["frontend"], &last["actualRoute"]),
        (&"stage2".into(), &"core".into())
    );
    assert_eq!(run(dir, "routed.exe", &[]).stdout, b"40504500\n");

    // Only the tail edge polls while 2 MiB strings are copied.
    fs::write(
        dir.join("main.shiki"),
        source("let mut s = \"x\"\n  for i in 0..<20 { s = s + s }\n  println(spin(9000, s, 0))"),
    )
    .unwrap();
    ok(Command::new(&stage).current_dir(dir).args([
        "build",
        "main.shiki",
        "--target",
        "native",
        "--pipeline",
        "core",
        "-o",
        "spin.exe",
    ]));
    let timeout = [("SHIKI_NATIVE_TIMEOUT_MS", "20")];
    let cancelled = run(dir, "spin.exe", &timeout);
    assert!(!cancelled.status.success());
    assert!(cancelled.stdout.is_empty());
    let d: serde_json::Value = serde_json::from_slice(&cancelled.stderr).unwrap();
    assert_eq!(d["code"], "SHK-R009");
    assert_eq!(d["message"], "test timed out after 20 ms");
    counts_balance(dir, "spin.exe", &timeout);
}
