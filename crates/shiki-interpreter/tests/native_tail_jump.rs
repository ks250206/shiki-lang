//! #587: verified self tail calls reach the native code generator as
//! `Exit::TailJump` and run in one physical frame. Output, trap code, span,
//! message, backtrace and allocation balance equal the evaluator and the
//! ordinary-call lowering (ADR 0281 downstream contract 1, ADR 0348).
#![cfg(not(target_family = "wasm"))]

use shiki_interpreter::{
    CALL_DEPTH_LIMIT, check,
    ir::{
        self,
        core::{Edge, Exit, Function, Op},
        opt::{OptConfig, verify_aot, verify_native},
    },
    native_codegen::jit::{self, Counts, Deadline},
};
use shiki_syntax::{Diagnostic, MAX_BACKTRACE_FRAMES, parse};

const DEFS: &str = r#"
struct P { x: Int, tag: String }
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
fn down(n: Int, flag: Bool) -> Bool { if n <= 0 { flag } else { down(n - 1, !flag) } }
"#;

fn program(body: &str) -> String {
    format!("{DEFS}fn main() effects {{ Console }} {{\n{body}\n}}\n")
}

fn tail_functions(p: &ir::Program<Function>) -> Vec<String> {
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

fn calls(f: &Function) -> usize {
    f.blocks
        .iter()
        .flat_map(|b| &b.instructions)
        .filter(|i| matches!(i.op, Op::Call { .. }))
        .count()
}

fn same(a: &Diagnostic, b: &Diagnostic) {
    assert_eq!(
        (a.code, a.span, &a.message, &a.backtrace),
        (b.code, b.span, &b.message, &b.backtrace)
    );
}

struct Run {
    output: Vec<u8>,
    result: Result<(), Diagnostic>,
    counts: Counts,
}

fn jit_run(p: &ir::Verified<'_>, deadline: Option<Deadline>) -> Run {
    let jit = jit::compile_verified(p).unwrap_or_else(|e| panic!("{e:?}"));
    let mut counts = Counts::default();
    let mut output = Vec::new();
    let result = jit
        .call_with_output(
            jit.function("main").unwrap(),
            deadline,
            &mut counts,
            Some(&mut output),
        )
        .map(|_| ());
    Run {
        output,
        result,
        counts,
    }
}

/// Real-call lowerings and the evaluator recurse once per logical frame,
/// up to the 10,000-frame limit. Default test threads are 1-2 MiB on
/// Windows and macOS, so give them the stack of `native_jit.rs`.
fn on_big_stack<T: Send>(f: impl FnOnce() -> T + Send) -> T {
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .stack_size(32 << 20)
            .spawn_scoped(scope, f)
            .unwrap()
            .join()
            .unwrap()
    })
}

/// Evaluator, then the real-call lowering, then the tail loop. Returns the
/// tail-loop run and the names of the functions that used `tail_jump`.
fn differential(body: &str) -> (Run, Vec<String>) {
    on_big_stack(|| {
        let src = program(body);
        let ast = parse(&src).unwrap();
        let checked = check(&ast).unwrap_or_else(|e| panic!("{e:?}"));
        let mut expected_out = Vec::new();
        let expected = checked.run(&mut expected_out);
        let config = OptConfig::default();
        let mut calls_only = ir::lower_reachable(&checked, &["main"]).unwrap();
        let mut tails = ir::lower_reachable(&checked, &["main"]).unwrap();
        let ordinary = verify_native(&mut calls_only, &config).unwrap();
        assert!(tail_functions(ordinary.program()).is_empty());
        let looped = verify_aot(&mut tails, &config).unwrap();
        let names = tail_functions(looped.program());
        let runs = [jit_run(&ordinary, None), jit_run(&looped, None)];
        for run in &runs {
            assert_eq!(
                String::from_utf8_lossy(&run.output),
                String::from_utf8_lossy(&expected_out),
                "{body}"
            );
            match (&expected, &run.result) {
                (Ok(()), Ok(())) => {}
                (Err(a), Err(b)) => same(a, b),
                other => panic!("{body}: {other:?}"),
            }
            assert_eq!(run.counts.alloc_count, run.counts.free_count, "{body}");
        }
        let [_, looped_run] = runs;
        (looped_run, names)
    })
}

#[test]
fn tail_loops_match_the_evaluator() {
    let cases: &[(&str, &[&str])] = &[
        ("println(sum(9000, 0))", &["sum"]),
        (
            r#"let a = "left"
  let b = "right"
  println(swap(7, a, b))
  println(swap(8, a, b))
  println(a + b)"#,
            &["swap"],
        ),
        (
            r#"let x = "x"
  println(dup(3, x, "y"))
  println(dup(0, x, "y"))
  println(x)"#,
            &["dup"],
        ),
        (
            "let l = build(2000, L.Nil)\n  println(len(l, 0))\n  println(len(build(3, l), 0))",
            &["build", "len"],
        ),
        (
            "let base = [100, 200]\n  let xs = grow(5, base)\n  println(xs)\n  println(base)",
            &["grow"],
        ),
        (
            r#"let keep = P { x: 10, tag: "k" }
  let p = walk(500, P { x: 0, tag: "p" }, keep)
  println(p.x)
  println(p.tag)
  println(keep.tag)"#,
            &["walk"],
        ),
        // Mid-recursion traps, with every repeated logical frame.
        ("println(boom(20, 0))", &["boom"]),
        (
            r#"let xs = ["a", "b", "c", "d", "e"]
  println(idx(0, xs, ""))"#,
            &["idx"],
        ),
        // The logical depth limit is unchanged.
        ("println(forever(0))", &["forever"]),
        // The caller's defer runs after the limit trap, with the logical
        // depth and frame of main restored.
        (
            "defer { println(\"cleanup\") }\n  println(sum(9999, 0))",
            &["sum"],
        ),
        // After a long loop returns, later calls and traps see main's
        // frame again.
        (
            "defer { println(\"done\") }\n  println(sum(9000, 0))\n  println(boom(20, 0))",
            &["sum", "boom"],
        ),
        // Non-tail recursion keeps its ordinary calls and depth limit.
        ("println(fact(20))\n  println(fact(20000))", &[]),
    ];
    for (body, expected) in cases {
        let (_, names) = differential(body);
        assert_eq!(&names, expected, "{body}");
    }
}

#[test]
fn logical_depth_boundary_is_unchanged() {
    // main is frame 1, so sum(n) holds n + 1 logical frames of sum.
    let limit = CALL_DEPTH_LIMIT as i64;
    for (n, ok) in [(limit - 2, true), (limit - 1, false), (limit, false)] {
        let (run, names) = differential(&format!("println(sum({n}, 0))"));
        assert_eq!(names, ["sum"]);
        assert_eq!(run.result.is_ok(), ok, "sum({n})");
        if let Err(d) = run.result {
            assert_eq!(d.code, "SHK-R005");
            // The stored prefix holds only repeated sum frames; the rest,
            // down to main, is counted as omitted.
            let trace = d.backtrace.unwrap();
            assert_eq!(trace.frames.len(), MAX_BACKTRACE_FRAMES);
            assert!(trace.frames.iter().all(|f| f.function == "sum"));
            assert_eq!(
                trace.frames.len() + trace.omitted,
                CALL_DEPTH_LIMIT + 1,
                "sum({n})"
            );
        }
    }
}

// The finalized code is position independent of the compiling thread.
struct Compiled(jit::Jit);
// SAFETY: the test moves the module to one other thread and calls it
// there alone; nothing else touches it meanwhile.
unsafe impl Send for Compiled {}

#[test]
fn physical_frame_is_reused() {
    on_big_stack(|| {
        // Real calls need one native frame per logical call. A 256 KiB thread
        // stack cannot hold 9,000 of them (measured in the CLI tests, where a
        // stack overflow cannot abort this process), but holds the tail loop.
        let src = program("println(sum(9000, 0))\n  println(len(build(9000, L.Nil), 0))");
        let ast = parse(&src).unwrap();
        let checked = check(&ast).unwrap();
        let mut p = ir::lower_reachable(&checked, &["main"]).unwrap();
        let verified = verify_aot(&mut p, &OptConfig::default()).unwrap();
        for name in ["sum", "build", "len"] {
            let f = verified
                .program()
                .functions
                .iter()
                .find(|f| f.signature.item.name == name)
                .unwrap();
            assert_eq!(calls(f), 0, "{name}");
        }
        let compiled = Compiled(jit::compile_verified(&verified).unwrap());
        let output = std::thread::Builder::new()
            .stack_size(256 << 10)
            .spawn(move || {
                let jit = compiled;
                let mut counts = Counts::default();
                let mut out = Vec::new();
                jit.0
                    .call_with_output(
                        jit.0.function("main").unwrap(),
                        None,
                        &mut counts,
                        Some(&mut out),
                    )
                    .unwrap();
                assert_eq!(counts.alloc_count, counts.free_count);
                out
            })
            .unwrap()
            .join()
            .unwrap();
        assert_eq!(output, b"40504500\n9000\n");
    })
}

#[test]
fn tail_edges_observe_the_deadline() {
    on_big_stack(|| {
        // Each iteration copies 2 MiB without any loop or call of its own, so
        // only the tail edge can observe the deadline.
        let body =
            "let mut s = \"x\"\n  for i in 0..<20 { s = s + s }\n  println(spin(9000, s, 0))";
        let src = program(body);
        let ast = parse(&src).unwrap();
        let checked = check(&ast).unwrap();
        let mut p = ir::lower_reachable(&checked, &["main"]).unwrap();
        let verified = verify_aot(&mut p, &OptConfig::default()).unwrap();
        assert!(tail_functions(verified.program()).contains(&"spin".to_owned()));
        let run = jit_run(&verified, Some(Deadline::after(20)));
        let d = run.result.unwrap_err();
        assert_eq!(d.code, "SHK-R009");
        assert!(run.output.is_empty());
        assert_eq!(run.counts.alloc_count, run.counts.free_count);
    })
}

#[test]
fn unsupported_shapes_keep_ordinary_calls() {
    on_big_stack(|| {
        // Each shape violates the verifier's tail-loop rule or the ownership
        // contract, so its self call stays a call.
        let src = r#"
fn effect(n: Int) -> Int effects { Console } { if n == 0 { 0 } else { println(n); effect(n - 1) } }
fn cleanup(n: Int) -> Int effects { Console } { defer { println(n) }; if n == 0 { 0 } else { cleanup(n - 1) } }
fn other(n: Int) -> Int { if n == 0 { 0 } else { other(sum(n, 0) - sum(n, 0) + n - 1) } }
fn twice(n: Int) -> Int { if n == 0 { 0 } else if n == 1 { twice(n - 1) } else { twice(n - 2) } }
fn after(n: Int) -> Int { if n == 0 { 0 } else { after(n - 1) + 1 } }
fn sum(n: Int, acc: Int) -> Int { if n <= 0 { acc } else { sum(n - 1, acc + n) } }
fn main() effects { Console } {
  println(effect(3))
  println(cleanup(2))
  println(other(3))
  println(twice(5))
  println(after(4))
}
"#;
        let ast = parse(src).unwrap();
        let checked = check(&ast).unwrap();
        let mut expected_out = Vec::new();
        checked.run(&mut expected_out).unwrap();
        let mut p = ir::lower_reachable(&checked, &["main"]).unwrap();
        let verified = verify_aot(&mut p, &OptConfig::default()).unwrap();
        assert_eq!(tail_functions(verified.program()), ["sum"]);
        for name in ["effect", "cleanup", "other", "twice", "after"] {
            let f = verified
                .program()
                .functions
                .iter()
                .find(|f| f.signature.item.name == name)
                .unwrap();
            assert!(calls(f) > 0, "{name}");
        }
        let run = jit_run(&verified, None);
        run.result.unwrap();
        assert_eq!(run.output, expected_out);
        assert_eq!(run.counts.alloc_count, run.counts.free_count);
        // SHIKI_OPT_DISABLE=tail-rec keeps every call.
        let mut p = ir::lower_reachable(&checked, &["main"]).unwrap();
        let config = OptConfig::default().disable(ir::opt::OptPass::TailRec);
        let verified = verify_aot(&mut p, &config).unwrap();
        assert!(tail_functions(verified.program()).is_empty());
    })
}

#[test]
fn shallow_countdown_still_becomes_a_plain_jump() {
    on_big_stack(|| {
        // ADR 0281: a statically shallow countdown whose body cannot trap
        // needs no logical frame. sum(400, 0) keeps its checked addition, so
        // it becomes a tail loop instead.
        let src = program("println(down(400, true))\n  println(sum(400, 0))");
        let ast = parse(&src).unwrap();
        let checked = check(&ast).unwrap();
        let mut p = ir::lower_reachable(&checked, &["main"]).unwrap();
        let verified = verify_aot(&mut p, &OptConfig::default()).unwrap();
        assert_eq!(tail_functions(verified.program()), ["sum"]);
        let down = verified
            .program()
            .functions
            .iter()
            .find(|f| f.signature.item.name == "down")
            .unwrap();
        assert_eq!(calls(down), 0);
        let run = jit_run(&verified, None);
        assert_eq!(run.output, b"true\n80200\n");
    })
}

#[test]
fn verifier_rejects_invalid_tail_loops_before_codegen() {
    on_big_stack(|| {
        use shiki_interpreter::ir::{
            ValueId, ViolationKind,
            core::{Callee, Definition, Instruction},
        };
        let src = program("println(sum(9000, 0))");
        let ast = parse(&src).unwrap();
        let checked = check(&ast).unwrap();
        let lowered = || {
            let mut p = ir::lower_reachable(&checked, &["main"]).unwrap();
            verify_aot(&mut p, &OptConfig::default()).unwrap();
            p
        };
        let index = |p: &ir::Program<Function>| {
            p.functions
                .iter()
                .position(|f| f.signature.item.name == "sum")
                .unwrap()
        };
        let rejected = |p: &ir::Program<Function>| {
            let kinds: Vec<_> = ir::verify(p)
                .unwrap_err()
                .into_iter()
                .map(|e| e.kind)
                .collect();
            assert!(kinds.contains(&ViolationKind::InvalidTailLoop), "{kinds:?}");
        };
        // A second logical site.
        let mut p = lowered();
        let id = index(&p);
        let f = &mut p.functions[id];
        let tail = f
            .blocks
            .iter()
            .position(|b| matches!(b.terminator.as_ref().unwrap().kind, Exit::TailJump(_)))
            .unwrap();
        let Exit::TailJump(edge) = &f.blocks[tail].terminator.as_ref().unwrap().kind else {
            unreachable!()
        };
        let args = edge.args.clone();
        let entry = f.blocks[0].terminator.as_mut().unwrap();
        let Exit::Jump(first) = &entry.kind else {
            panic!("{:?}", entry.kind)
        };
        entry.kind = Exit::TailJump(Edge {
            target: first.target,
            args: first.args.clone(),
        });
        rejected(&p);
        // A nested call inside the loop.
        let mut p = lowered();
        let id = index(&p);
        let f = &mut p.functions[id];
        let next = f
            .blocks
            .iter()
            .map(|b| b.params.len() + b.instructions.len())
            .sum();
        let span = f.blocks[tail].terminator.as_ref().unwrap().span;
        f.blocks[tail].instructions.push(Instruction {
            result: Definition {
                id: ValueId(next),
                ty: ir::IrTy::Int,
                span,
            },
            op: Op::Call {
                target: Callee::Direct(ir::FnId(id)),
                args: args.clone(),
                effects: Default::default(),
            },
        });
        rejected(&p);
    })
}

#[path = "native_inline.rs"]
mod inline;
