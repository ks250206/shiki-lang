//! #587: verified self tail calls reach the native code generator as
//! `Exit::TailJump` and run in one physical frame. Output, trap code, span,
//! message, backtrace and allocation balance equal the evaluator and the
//! ordinary-call lowering (ADR 0281 downstream contract 1, ADR 0348).
#![cfg(not(target_family = "wasm"))]

use shiki_interpreter::{
    CALL_DEPTH_LIMIT, Checked, check,
    ir::{
        self,
        core::{Callee, Edge, Exit, Function, Op},
        opt::{OptConfig, verify_aot, verify_native},
    },
    native_codegen::jit::{self, Counts, Deadline},
};
use shiki_syntax::{Diagnostic, MAX_BACKTRACE_FRAMES, parse};
use std::collections::BTreeSet;
#[path = "support/native_frames.rs"]
mod native_frames;
use native_frames::{Run, calls, jit_run, on_big_stack, same};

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

/// Evaluator, then the real-call lowering, then the tail loop. Returns the
/// tail-loop run and the names of the functions that used `tail_jump`.
fn differential(body: &str) -> (Run, Vec<String>) {
    differential_program(&program(body))
}

fn differential_program(src: &str) -> (Run, Vec<String>) {
    on_big_stack(|| {
        let ast = parse(src).unwrap();
        let checked = check(&ast).unwrap_or_else(|e| panic!("{e:?}"));
        let mut expected_out = Vec::new();
        let expected = checked.run(&mut expected_out);
        let (runs, names) = lowerings(&checked);
        for run in &runs {
            assert_eq!(
                String::from_utf8_lossy(&run.output),
                String::from_utf8_lossy(&expected_out),
                "{src}"
            );
            agree(&expected, &run.result, src);
        }
        let [_, looped_run] = runs;
        (looped_run, names)
    })
}

fn agree(a: &Result<(), Diagnostic>, b: &Result<(), Diagnostic>, src: &str) {
    match (a, b) {
        (Ok(()), Ok(())) => {}
        (Err(a), Err(b)) => same(a, b),
        other => panic!("{src}: {other:?}"),
    }
}

/// The real-call lowering and the tail loop.
fn lowerings(checked: &Checked<'_>) -> ([Run; 2], Vec<String>) {
    let config = OptConfig::default();
    let mut calls_only = ir::lower_reachable(checked, &["main"]).unwrap();
    let mut tails = ir::lower_reachable(checked, &["main"]).unwrap();
    let ordinary = verify_native(&mut calls_only, &config).unwrap();
    assert!(tail_functions(ordinary.program()).is_empty());
    let looped = verify_aot(&mut tails, &config).unwrap();
    let names = tail_functions(looped.program());
    let runs = [jit_run(&ordinary, None), jit_run(&looped, None)];
    for run in &runs {
        assert_eq!(run.counts.alloc_count, run.counts.free_count);
    }
    (runs, names)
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
        // Other calls without effects may stay beside the loop (#1266).
        let loops = tail_functions(verified.program());
        assert_eq!(loops.iter().collect::<BTreeSet<_>>().len(), 3);
        for name in ["other", "twice", "sum"] {
            assert!(loops.iter().any(|f| f == name), "{name}: {loops:?}");
        }
        for name in ["effect", "cleanup", "after"] {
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
            core::{Definition, Instruction},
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

const ACCUMULATORS: &str = include_str!("fixtures/tail_accumulators.shiki");

/// The direct calls of each function to itself, and whether it has a loop.
fn recursion(p: &ir::Program<Function>, name: &str) -> (usize, bool) {
    let id = p
        .functions
        .iter()
        .position(|f| f.signature.item.name == name)
        .unwrap_or_else(|| panic!("{name}"));
    let own = |op: &Op| matches!(op, Op::Call { target: Callee::Direct(g), .. } if g.0 == id);
    let code = p.functions[id].blocks.iter().flat_map(|b| &b.instructions);
    let calls = code.filter(|i| own(&i.op)).count();
    (calls, tail_functions(p).iter().any(|f| f == name))
}

/// Both lowerings of a program, as [`recursion`] sees one of its functions.
fn recursions(src: &str, names: &[&str]) -> Vec<[(usize, bool); 2]> {
    let ast = parse(src).unwrap();
    let checked = check(&ast).unwrap_or_else(|e| panic!("{e:?}\n{src}"));
    let lower = || ir::lower_reachable(&checked, &["main"]).unwrap();
    let (mut calls, mut loops) = (lower(), lower());
    let config = OptConfig::default();
    let calls = verify_native(&mut calls, &config).unwrap();
    let loops = verify_aot(&mut loops, &config).unwrap();
    let both = [calls.program(), loops.program()];
    names
        .iter()
        .map(|name| both.map(|p| recursion(p, name)))
        .collect()
}

#[test]
fn accumulators_turn_the_last_call_into_a_loop() {
    let names = [
        "sum_obj",
        "sum_arena",
        "bits_or",
        "bits_xor",
        "bits_and",
        "rightmost",
        "names",
        "eval",
        "count",
        "tree",
    ];
    let expected = [
        // The left child stays a call, so half of all calls are left.
        [(2, false), (1, true)],
        [(2, false), (1, true)],
        [(2, false), (1, true)],
        [(2, false), (1, true)],
        [(2, false), (1, true)],
        [(1, false), (0, true)],
        [(2, false), (1, true)],
        // One edge per function, the last one.
        [(5, false), (4, true)],
        // The checked sum behind the call has no mask of its own.
        [(2, false), (2, false)],
        // A constructor needs its operands.
        [(2, false), (2, false)],
    ];
    for (name, (got, want)) in names
        .iter()
        .zip(recursions(ACCUMULATORS, &names).iter().zip(&expected))
    {
        assert_eq!(got, want, "{name}");
    }
    // The program ends in an overflow, with a `defer` of its caller and a
    // backtrace through both kinds of frames.
    let (run, _) = differential_program(ACCUMULATORS);
    let error = run.result.unwrap_err();
    assert_eq!(error.code, "SHK-R001");
    let trace = error.backtrace.unwrap();
    let names: Vec<_> = trace.frames.iter().map(|f| f.function.as_str()).collect();
    assert_eq!(names, ["sum_obj", "sum_obj", "sum_obj", "work", "main"]);
}

/// Arithmetic that depends on its order, and results that something else reads,
/// keep every call. Each `f` recurses twice.
#[test]
fn order_dependent_operations_keep_their_calls() {
    let tree = |ty: &str, body: &str, x: &str| {
        format!(
            "struct T {{ l: Option[T], r: Option[T], x: {ty} }}
fn f(t: T, k: Int) -> {ty} {{
{body}
}}
fn leaf(x: {ty}) -> T {{ T {{ l: None, r: None, x: x }} }}
fn main() effects {{ Console }} {{
  let t = T {{ l: Some(leaf({x})), r: Some(T {{ l: None, r: Some(leaf({x})), x: {x} }}), x: {x} }}
  println(f(t, 1))
}}
"
        )
    };
    let both = |op: &str| {
        format!(
            "  let mut s = t.x
  if let Some(l) = t.l {{ s = s {op} f(l, k) }}
  if let Some(r) = t.r {{ s = s {op} f(r, k) }}
  s"
        )
    };
    let last = |e: &str, zero: &str| {
        format!(
            "  let l = match t.l {{ Some(l) => f(l, k), None => {zero} }}
  match t.r {{ Some(r) => {e}, None => l }}"
        )
    };
    let cases = [
        // Checked arithmetic, where the order decides which step overflows.
        ("add", "Int", both("+"), "3"),
        ("mul", "Int", both("*"), "3"),
        ("add traps", "Int", both("+"), "4611686018427387904"),
        ("mul traps", "Int", both("*"), "4294967296"),
        ("sub", "Int", both("-"), "3"),
        // Rounding depends on the order as well.
        ("f64 add", "F64", both("+"), "0.1"),
        ("f64 mul", "F64", both("*"), "0.1"),
        ("f32 add", "F32", both("+"), "0.1f32"),
        ("f32 mul", "F32", both("*"), "0.1f32"),
        // A mask does not help if an operand or a result can be too large.
        (
            "wide operand",
            "Int",
            last("(t.x + f(r, k)) & 255", "0"),
            "9",
        ),
        (
            "wide result",
            "Int",
            last("((t.x & 255) + f(r, k)) & 255", "t.x"),
            "300",
        ),
        // Not of the form 2^k - 1, or too large for a sum without overflow.
        (
            "holes",
            "Int",
            last("((t.x & 250) + f(r, k)) & 250", "0"),
            "9",
        ),
        (
            "63 bits traps",
            "Int",
            last(
                "((t.x & 9223372036854775807) + f(r, k)) & 9223372036854775807",
                "0",
            ),
            "4611686018427387904",
        ),
        (
            "negative mask",
            "Int",
            last("((t.x & 1) + f(r, k)) & -1", "0"),
            "9",
        ),
        // Two masks, two operations, two uses.
        (
            "two masks",
            "Int",
            last("((((t.x & 7) + f(r, k)) & 7) + (k & 7)) & 15", "0"),
            "9",
        ),
        ("mixed", "Int", last("(t.x ^ f(r, k)) | 1", "0"), "9"),
        (
            "twice",
            "Int",
            last("{ let v = f(r, k)\n v ^ (v & 3) }", "0"),
            "9",
        ),
        (
            "branch",
            "Int",
            last("{ let v = f(r, k)\n if v > 3 { v } else { 3 } }", "0"),
            "9",
        ),
        (
            "trap behind",
            "Int",
            last("{ let v = f(r, k)\n let w = 7 / k\n v | w }", "0"),
            "9",
        ),
    ];
    for (name, ty, body, x) in cases {
        let src = tree(ty, &body, x);
        assert_eq!(
            recursions(&src, &["f"]),
            [[(2, false), (2, false)]],
            "{name}"
        );
        let (run, _) = differential_program(&src);
        assert_eq!(run.result.is_err(), name.ends_with("traps"), "{name}");
    }
}

#[test]
fn contracts_and_cleanup_keep_their_calls() {
    let src = r#"
fn checked(n: Int) -> Int ensures result >= 0 { if n <= 0 { 1 } else { checked(n - 2) | checked(n - 1) } }
fn guarded(n: Int) -> Int requires n >= 0 { if n <= 1 { 1 } else { guarded(n - 2) | guarded(n - 1) } }
fn cleanup(n: Int) -> Int effects { Console } {
  defer { println(n) }
  if n <= 1 { 1 } else { cleanup(n - 2) | cleanup(n - 1) }
}
fn noisy(n: Int) -> Int effects { Console } { if n <= 1 { 1 } else { noisy(n - 2) | noisy(n - 1) } }
fn through(f: fn(Int) -> Int, n: Int) -> Int { if n <= 1 { f(n) } else { f(n) | through(f, n - 1) } }
fn main() effects { Console } {
  println((checked(5), guarded(5), cleanup(3), noisy(4), through(fn(x: Int) { x * 2 }, 4)))
  println(guarded(0 - 1))
}
"#;
    let names = ["checked", "guarded", "cleanup", "noisy"];
    let [checked, guarded, cleanup, noisy] = recursions(src, &names).try_into().unwrap();
    // The postcondition reads the result of the call.
    assert_eq!(checked[1], (2, false));
    // A precondition runs on every logical entry, so the loop repeats it.
    assert_eq!(guarded[1], (1, true));
    assert_eq!([cleanup[1], noisy[1]], [(2, false); 2]);
    assert!(!recursions(src, &["through"])[0][1].1);
    let (run, _) = differential_program(src);
    assert!(run.result.is_err());
}

/// Every edge counts as one call, also beside real calls.
#[test]
fn accumulators_keep_the_depth_limit() {
    let src = |mask: &str, spine: i64, side: i64| {
        let types = ACCUMULATORS.split("// One checked").next().unwrap();
        let low = |e: &str| {
            if mask.is_empty() {
                format!("({e}) & 65535")
            } else {
                format!("{mask}({e})")
            }
        };
        format!(
            "{types}fn u(x: Int) -> Int {{ x & 65535 }}
fn sum(t: Tree) -> Int {{
  let mut total = {}
  if let Some(l) = t.left {{ total = {} }}
  if let Some(r) = t.right {{ total = {} }}
  total
}}
fn main() effects {{ Console }} {{
  defer {{ println(\"end\") }}
  let t = Tree {{ left: Some(spine({side})), right: Some(spine({spine})), item: 1 }}
  println(sum(t))
  println(sum(Tree {{ left: Some(t), right: None, item: 1 }}))
}}
",
            low("t.item"),
            low("total + sum(l)"),
            low("total + sum(r)")
        )
    };
    // `main`, `sum(t)` and then the spine with one node more than its length.
    // The second call is one level deeper, and `u` needs another one.
    let limit = CALL_DEPTH_LIMIT as i64;
    for near in [5, 4, 3, 2, -9] {
        for (spine, side) in [(limit - near, 3), (3, limit - near)] {
            let (run, names) = differential_program(&src("", spine, side));
            assert_eq!(names, ["sum"]);
            assert_eq!(run.result.is_ok(), near >= 4, "{spine} {side}");
            // The evaluator stops at the same call, but it blames the caller
            // of a compiled leaf. Both native programs name the leaf.
            on_big_stack(|| {
                let src = src("u", spine, side);
                let ast = parse(&src).unwrap();
                let checked = check(&ast).unwrap();
                let mut out = Vec::new();
                let expected = checked.run(&mut out);
                let ([calls, loops], names) = lowerings(&checked);
                assert_eq!(names, ["sum"]);
                agree(&calls.result, &loops.result, &src);
                assert_eq!(calls.output, loops.output);
                assert_eq!(out, loops.output);
                assert_eq!(loops.result.is_ok(), near >= 5, "{spine} {side}");
                if let (Err(a), Err(b)) = (expected, loops.result) {
                    assert_eq!((a.code, b.code), ("SHK-R005", "SHK-R005"));
                    assert_eq!(b.backtrace.unwrap().frames[0].function, "u");
                }
            });
        }
    }
}

/// An inlined call inside another one is a level deeper than the self call
/// before it, so it can be the first to exceed the limit. Its site keeps the
/// call.
#[test]
fn nested_inlined_calls_keep_the_depth_limit() {
    // Neither type of `k` lets a helper become a single depth check.
    let src = |ty: &str, k: &str, spine: i64| {
        let types = ACCUMULATORS.split("// One checked").next().unwrap();
        format!(
            "{types}fn inner(x: Int, k: {ty}) -> Int {{ x & 65535 }}
fn outer(x: Int, k: {ty}) -> Int {{ inner(x, k) }}
fn sum(t: Tree, k: {ty}) -> Int {{
  match t.right {{ Some(r) => outer((t.item & 255) + sum(r, k), k), None => 1 }}
}}
fn main() effects {{ Console }} {{
  defer {{ println(\"end\") }}
  println(sum(spine({spine}), {k}))
}}
"
        )
    };
    // The last of the `spine + 1` nodes calls no helper. The one before it
    // needs two more levels, which is one more than the last node.
    let limit = CALL_DEPTH_LIMIT as i64;
    let cases = [
        (limit - 4, None),
        (limit - 3, None),
        (limit - 2, Some("inner")),
        (limit - 1, Some("sum")),
    ];
    for (ty, k) in [("fn(Int) -> Int", "fn(x: Int) { x }"), ("Bool", "false")] {
        let sites = recursions(&src(ty, k, 3), &["sum"]);
        assert_eq!(sites, [[(1, false), (1, false)]], "{ty}");
        for (spine, deepest) in cases {
            let src = src(ty, k, spine);
            let result = if ty == "Bool" {
                // The evaluator compiles these helpers and stops a level early,
                // so only its code compares.
                on_big_stack(|| {
                    let ast = parse(&src).unwrap();
                    let checked = check(&ast).unwrap();
                    let ([calls, loops], _) = lowerings(&checked);
                    agree(&calls.result, &loops.result, &src);
                    assert_eq!(calls.output, loops.output);
                    if loops.result.is_err() {
                        let mut out = Vec::new();
                        assert_eq!(checked.run(&mut out).unwrap_err().code, "SHK-R005");
                        assert_eq!(out, loops.output);
                    }
                    loops.result
                })
            } else {
                differential_program(&src).0.result
            };
            let first = result.err().map(|d| {
                assert_eq!(d.code, "SHK-R005");
                d.backtrace.unwrap().frames[0].function.clone()
            });
            assert_eq!(first.as_deref(), deepest, "{ty} {spine}");
        }
    }
}

/// The surface has no wrapping operation here, so put it into Core.
#[test]
fn wrapping_operations_accumulate() {
    use shiki_interpreter::ir::intrinsic::Intrinsic;
    let src = "fn f(n: Int, x: Int) -> Int {
  if n <= 0 { return x }
  let a = f(n - 2, x ^ n)
  f(n - 1, x) ^ a ^ x
}
fn main() effects { Console } { for n in 0..<12 { println(f(n, 6148914691236517203 - n)) } }
";
    on_big_stack(|| {
        let ast = parse(src).unwrap();
        let checked = check(&ast).unwrap();
        for op in [Intrinsic::IntWrappingAdd, Intrinsic::IntWrappingMul] {
            let lower = || {
                let mut p = ir::lower_reachable(&checked, &["main"]).unwrap();
                let code = p.functions.iter_mut().flat_map(|f| &mut f.blocks);
                for i in code.flat_map(|b| &mut b.instructions) {
                    if let Op::Intrinsic(old @ Intrinsic::IntBitXor, _) = &mut i.op {
                        *old = op;
                    }
                }
                p
            };
            let (mut calls, mut loops) = (lower(), lower());
            let config = OptConfig::default();
            let calls = verify_native(&mut calls, &config).unwrap();
            let loops = verify_aot(&mut loops, &config).unwrap();
            assert_eq!(recursion(calls.program(), "f"), (2, false));
            assert_eq!(recursion(loops.program(), "f"), (1, true));
            let [a, b] = [jit_run(&calls, None), jit_run(&loops, None)];
            assert!(a.result.is_ok() && b.result.is_ok());
            assert_eq!(a.output, b.output);
        }
    })
}

#[test]
fn calls_with_effects_never_stay_beside_a_tail_edge() {
    use shiki_interpreter::ir::ViolationKind;
    on_big_stack(|| {
        let ast = parse(ACCUMULATORS).unwrap();
        let checked = check(&ast).unwrap();
        let mut p = ir::lower_reachable(&checked, &["main"]).unwrap();
        verify_aot(&mut p, &OptConfig::default()).unwrap();
        assert!(ir::verify(&p).is_ok());
        // A bridge cannot hand over such a loop: the permission is not part
        // of its format.
        let text = serde_json::to_string(&p).unwrap();
        let copy: ir::Program<Function> = serde_json::from_str(&text).unwrap();
        let kinds: BTreeSet<_> = ir::verify(&copy)
            .unwrap_err()
            .into_iter()
            .map(|v| format!("{:?}", v.kind))
            .collect();
        let only = format!("{:?}", ViolationKind::InvalidTailLoop);
        assert_eq!(kinds, BTreeSet::from([only]));
    })
}
