//! Issue #607: Native/JIT omit the proven `Index` range check and the
//! independently proven loop increment `CheckedAdd(i, 1)` overflow check.
//! Every case compares the emitted CLIF with `SHIKI_OPT_DISABLE=bce`, and
//! every counterexample keeps the evaluator's code, span and message.
#![cfg(not(target_family = "wasm"))]

use shiki_interpreter::{
    check,
    ir::{
        self, BlockId, Effects, FnId, IrTy, Literal, ModuleId, Named, Param, Program, Signature,
        core::{self, Compare, Edge, Exit, Op},
        opt::{
            OptConfig,
            bounds::{proven_in_bounds, proven_increments},
        },
    },
    native_abi::NativeOptConfig,
    native_codegen::jit::{self, Jit},
};
use shiki_syntax::{Diagnostic, Span, parse};
use std::collections::BTreeMap;

/// Disable lists for "BCE on" and "BCE off".
const MODES: [&str; 2] = ["none", "bce"];

fn jit_of(src: &str, disable: &str) -> Jit {
    let ast = parse(src).unwrap();
    let checked = check(&ast).unwrap();
    let mut core = ir::lower_checked_to_core_with(&checked, ir::Extensions::NATIVE).unwrap();
    let cfg = OptConfig::from_disable_list(disable).unwrap();
    let verified = ir::opt::verify_native(&mut core, &cfg).unwrap();
    jit::compile_verified_with_opt(&verified, NativeOptConfig::default(), &cfg)
        .unwrap_or_else(|e| panic!("{e:?}"))
}

/// Opcode histogram of the hot CLIF body: comments, the preamble, value
/// aliases and cold blocks are excluded. `icmp` keys include the condition.
#[derive(Debug, Default, PartialEq, Eq, Clone)]
struct Shape {
    ops: BTreeMap<String, i64>,
    cold: i64,
}

fn shape(clif: &str) -> Shape {
    let mut s = Shape::default();
    let (mut inside, mut cold) = (false, false);
    for line in clif.lines() {
        let code = line.split(';').next().unwrap().trim();
        if code.is_empty() || code == "}" || code.starts_with("function ") {
            inside &= code != "}";
            continue;
        }
        if code.starts_with("block") && code.ends_with(':') {
            inside = true;
            cold = code.ends_with(" cold:");
            s.cold += i64::from(cold);
            continue;
        }
        if !inside || cold || (code.contains(" -> ") && !code.contains(" = ")) {
            continue;
        }
        let rhs = code.split_once(" = ").map_or(code, |(_, r)| r);
        let mut words = rhs.split_whitespace();
        let mut op = words.next().unwrap().split('.').next().unwrap().to_owned();
        if op == "icmp" {
            op = format!("icmp {}", words.next().unwrap());
        }
        *s.ops.entry(op).or_default() += 1;
    }
    s
}

/// `off - on`, omitting equal entries.
fn delta(on: &Shape, off: &Shape) -> (BTreeMap<String, i64>, i64) {
    let mut d = off.ops.clone();
    for (k, v) in &on.ops {
        *d.entry(k.clone()).or_default() -= v;
    }
    d.retain(|_, v| *v != 0);
    (d, off.cold - on.cold)
}

fn site(src: &str, s: &str) -> Span {
    let start = src.find(s).unwrap_or_else(|| panic!("{s:?}"));
    Span {
        file: 0,
        start,
        end: start + s.len(),
    }
}

/// The CLIF shape and elided (bounds, increment) counts per entry of [`MODES`].
type Modes = [(Shape, (usize, usize)); 2];

/// Run `main` on the evaluator and on the JIT in both modes. Returns the
/// evaluator error and the (on, off) CLIF shapes and elided counts.
fn parity(src: &str) -> (Option<Diagnostic>, Modes) {
    let ast = parse(src).unwrap();
    let checked = check(&ast).unwrap();
    let mut out = vec![];
    let legacy = checked.run(&mut out).err();
    let mut shapes: Modes = Default::default();
    for (k, disable) in MODES.iter().enumerate() {
        let jit = jit_of(src, disable);
        let native = jit.call(jit.function("main").unwrap(), None).err();
        assert_eq!(
            native.as_ref().map(|d| (d.code, d.span, &d.message)),
            legacy.as_ref().map(|d| (d.code, d.span, &d.message)),
            "{disable}: {src}"
        );
        shapes[k] = (shape(jit.clif()), jit.elided_checks());
    }
    (legacy, shapes)
}

/// The hot CLIF difference is exactly the omitted checks, and each removes
/// one cold block. These fixtures emit exactly two copies per index site,
/// one dense and one generic. Both lose `icmp uge` and `brif`. These leaves
/// have the length in a register from the start (#1142), so no copy loads it.
/// An increment trades `sadd_overflow` and `brif` for `iadd`. Counts are
/// emitted sites. Constants are left out: they are no work of a check.
fn assert_removed(shapes: &Modes, index: usize, increments: usize) {
    let [(on, elided), (off, none)] = shapes;
    assert_eq!(*none, (0, 0), "bce disables every elision");
    assert_eq!(*elided, (index, increments));
    let (k, m) = (index as i64, increments as i64);
    let mut expected: BTreeMap<String, i64> = [
        ("iadd", -m),
        ("icmp uge", k),
        ("brif", k + m),
        ("sadd_overflow", m),
    ]
    .into_iter()
    .map(|(op, n)| (op.to_owned(), n))
    .collect();
    expected.retain(|_, n| *n != 0);
    let (mut ops, cold) = delta(on, off);
    ops.remove("iconst");
    assert_eq!((ops, cold), (expected, k + m));
}

const SUM: &str = "fn sum(a: Array[Int]) -> Int {\n  let mut s = 0\n  for i in 0..<a.len() { s = s + a[i] }\n  s\n}\n";
const SLICE: &str = "fn ssum(a: Slice[Int]) -> Int {\n  let mut s = 0\n  for i in 0..<a.len() { s = s + a[i] }\n  s\n}\n";

#[test]
fn same_array_and_offset_slice_drop_only_proven_branches() {
    for (body, expected) in [
        ("let e: Array[Int] = []\n  sum(e)", 0),
        ("sum([7])", 7),
        ("sum([1, 2, 3, 4])", 10),
        ("ssum([9, 1, 2, 3].view(1, 1))", 0),
        ("ssum([9, 1, 2, 3].view(1, 2))", 1),
        ("ssum([9, 1, 2, 3].view(1, 4))", 6),
    ] {
        let src = format!("{SUM}{SLICE}fn entry() -> Int {{\n  {body}\n}}\nfn main() {{ }}\n");
        let (_, shapes) = parity(&src);
        for disable in MODES {
            let jit = jit_of(&src, disable);
            assert_eq!(
                jit.call(jit.function("entry").unwrap(), None).unwrap(),
                Literal::Int(expected),
                "{body} {disable}"
            );
        }
        // One Index and increment per dense and generic copy of each sum. The
        // accumulation `s + a[i]` keeps its overflow branch.
        assert_removed(&shapes, 4, 4);
        let [(on, _), _] = &shapes;
        assert!(on.ops["sadd_overflow"] >= 2, "{on:?}");
    }
}

#[test]
fn accumulation_overflow_keeps_r001_and_span() {
    let src = format!("{SUM}fn main() {{ let r = sum([Int.MAX, 1]) }}\n");
    let (legacy, shapes) = parity(&src);
    let d = legacy.unwrap();
    assert_eq!((d.code, d.span), ("SHK-R001", site(&src, "s + a[i]")));
    assert_removed(&shapes, 2, 2);
}

#[test]
fn counterexamples_keep_r007_and_spans() {
    for (src, code, at) in [
        // Negative initial offset.
        (
            "fn main() { let a = [1, 2]\n let mut s = 0\n for i in -1..<a.len() { s = s + a[i] } }\n",
            "SHK-R007",
            "i]",
        ),
        // Length of a different array.
        (
            "fn main() { let a = [1, 2, 3]\n let b = [4]\n let mut s = 0\n for i in 0..<a.len() { s = s + b[i] } }\n",
            "SHK-R007",
            "i]",
        ),
        // Inclusive upper bound.
        (
            "fn main() { let a = [1, 2]\n let mut s = 0\n for i in 0..=a.len() { s = s + a[i] } }\n",
            "SHK-R007",
            "i]",
        ),
        // An array updated in the loop is a different SSA value each time.
        (
            "fn main() { let a = [1, 2]\n let mut b = [0]\n for i in 0..<a.len() { b[i] = a[i] } }\n",
            "SHK-R007",
            "i] = a",
        ),
        // A view is checked by the runtime, never by an Index proof.
        (
            "fn main() { let a = [1, 2]\n let mut s = 0\n for i in 0..<a.len() { s = s + a.view(i, i + 2).len() } }\n",
            "SHK-R007",
            "view",
        ),
    ] {
        let (legacy, shapes) = parity(src);
        let d = legacy.unwrap();
        // `at` locates the failing part: the offset of `x[i]`, or the call.
        let start = src.find(at).unwrap();
        let text = if at == "view" {
            "a.view(i, i + 2)"
        } else {
            "i"
        };
        let start = if at == "view" { start - 2 } else { start };
        assert_eq!(
            (d.code, &src[d.span.start..d.span.end], d.span.start),
            (code, text, start),
            "{src}"
        );
        let [(on, (index, _)), (off, _)] = &shapes;
        // Dynamic guards can remove the check in the dense clone even
        // for a shorter input. The generic failing site must survive.
        let checks = |s: &Shape| s.ops.get("icmp uge").copied().unwrap_or_default();
        if src.contains("b[i]") || src.contains("-1..<") {
            assert!(*index > 0 && checks(on) > 0, "{src}");
        } else {
            // A read-only loop has a second copy with registers for the
            // buffer (#898). It keeps the check just like the original.
            let copies = if src.contains("..=") { 2 } else { 1 };
            assert_eq!(*index, 0, "{src}");
            assert_eq!(checks(off) * copies, checks(on), "{src}");
        }
    }
}

#[test]
fn cleanup_paths_run_with_proven_loops() {
    // `defer` gives the body an unwind handler. The proof still holds for
    // the same array, and a trapping different array keeps R007 with cleanup.
    let ok = "fn run(a: Array[Int], b: Array[Int]) -> Int effects { Console } { let mut s = 0\n for i in 0..<a.len() { defer { println(i) }\n s = s + a[i] }\n s }\nfn main() effects { Console } { println(run([1, 2], [3])) }\n";
    let (legacy, shapes) = parity(ok);
    assert!(legacy.is_none());
    let [(_, elided), _] = &shapes;
    // The loop has a copy with a buffer in registers (#1264), proven like it.
    assert_eq!(*elided, (2, 2), "{shapes:?}");
    let bad = "fn run(a: Array[Int], b: Array[Int]) -> Int effects { Console } { let mut s = 0\n for i in 0..<a.len() { defer { println(i) }\n s = s + b[i] }\n s }\nfn main() effects { Console } { println(run([1, 2, 3], [4])) }\n";
    let (legacy, shapes) = parity(bad);
    assert_eq!(legacy.unwrap().code, "SHK-R007");
    let [(_, (index, _)), _] = &shapes;
    assert_eq!(*index, 0);
}

// ---------------------------------------------------------------------------
// Small Core fixtures for the increment proof, without large arrays.

fn span() -> Span {
    Span {
        file: 0,
        start: 0,
        end: 1,
    }
}

fn program(name: &str, f: impl FnOnce(&mut core::Function)) -> Program<core::Function> {
    let s = span();
    let mut function = core::Function::new(Signature {
        module: ModuleId(0),
        item: Named {
            name: name.into(),
            span: s,
        },
        params: vec![Param {
            item: Named {
                name: "a".into(),
                span: s,
            },
            ty: IrTy::Array(Box::new(IrTy::Int)),
            local: false,
        }],
        result: IrTy::Int,
        effects: Effects::default(),
    });
    f(&mut function);
    Program {
        source_file_count: 1,
        modules: vec![Named {
            name: "@".into(),
            span: s,
        }],
        traits: vec![],
        operations: vec![],
        adts: vec![],
        functions: vec![function],
        groups: vec![],
    }
}

/// Shapes of a counted loop `h(i)` over `a` starting at `init`.
#[derive(Clone, Copy)]
enum Shape2 {
    /// Increment in the latch after the guarded body.
    Canonical(Compare, i64),
    /// The increment by two is not a successor step.
    Step(i64),
    /// The increment precedes the guard in the header.
    Header,
    /// The latch is also reached through the false edge of the guard.
    Unguarded,
    /// A second back edge passes `i - 1` when `a[i] == 1`.
    Decrement,
}

fn counted(shape: Shape2, init: i64) -> Program<core::Function> {
    let s = span();
    program("counted", |f| {
        let int = IrTy::Int;
        let b0 = f.block(s, [(s, IrTy::Array(Box::new(IrTy::Int)))]);
        let h = f.block(s, [(s, int.clone())]);
        let body = f.block(s, []);
        let latch = f.block(s, []);
        let done = f.block(s, []);
        let a = f.param(b0, 0);
        let start = f.emit(b0, s, int.clone(), Op::Literal(Literal::Int(init)));
        let len = f.emit(b0, s, int.clone(), Op::Length(a));
        let jump = |target, args| Exit::Jump(Edge { target, args });
        f.finish(b0, s, jump(h, vec![start]));
        let i = f.param(h, 0);
        let (cmp, step) = match shape {
            Shape2::Canonical(cmp, step) => (cmp, step),
            Shape2::Step(step) => (Compare::Lt, step),
            Shape2::Header | Shape2::Unguarded | Shape2::Decrement => (Compare::Lt, 1),
        };
        let early = matches!(shape, Shape2::Header).then(|| {
            let one = f.emit(h, s, int.clone(), Op::Literal(Literal::Int(step)));
            f.emit(h, s, int.clone(), Op::CheckedAdd(i, one))
        });
        let more = f.emit(h, s, IrTy::Bool, Op::Compare(cmp, i, len));
        let exit_to = if matches!(shape, Shape2::Unguarded) {
            latch
        } else {
            done
        };
        f.finish(
            h,
            s,
            Exit::Branch {
                condition: more,
                then_: Edge {
                    target: body,
                    args: vec![],
                },
                else_: Edge {
                    target: exit_to,
                    args: vec![],
                },
            },
        );
        let x = f.emit(body, s, int.clone(), Op::Index(a, i));
        if matches!(shape, Shape2::Decrement) {
            let back = f.block(s, []);
            let one = f.emit(body, s, int.clone(), Op::Literal(Literal::Int(1)));
            let hit = f.emit(body, s, IrTy::Bool, Op::Compare(Compare::Eq, x, one));
            f.finish(
                body,
                s,
                Exit::Branch {
                    condition: hit,
                    then_: Edge {
                        target: back,
                        args: vec![],
                    },
                    else_: Edge {
                        target: latch,
                        args: vec![],
                    },
                },
            );
            let prev = f.emit(back, s, int.clone(), Op::CheckedSub(i, one));
            f.finish(back, s, jump(h, vec![prev]));
        } else {
            f.finish(body, s, jump(latch, vec![]));
        }
        let next = early.unwrap_or_else(|| {
            let one = f.emit(latch, s, int.clone(), Op::Literal(Literal::Int(step)));
            f.emit(latch, s, int.clone(), Op::CheckedAdd(i, one))
        });
        f.finish(latch, s, jump(h, vec![next]));
        f.finish(done, s, Exit::Return(i));
    })
}

fn facts(p: &Program<core::Function>) -> (usize, usize) {
    ir::verify(p).expect("fixture verifies");
    (
        proven_in_bounds(&p.functions[0]).len(),
        proven_increments(&p.functions[0]).len(),
    )
}

#[test]
fn inclusive_stride_is_guarded_only_in_the_private_bool_loop() {
    let src = r#"
fn mark(start: Int, limit: Int, step: Int) -> Bool {
  let mut bits = [false, false, false, false, false]
  let mut i = start
  while i <= limit {
    bits[i] = true
    i += step
  }
  bits[4]
}
fn main() { assert mark(0, 4, 2) }
"#;
    let (error, [(on, checks), (off, disabled)]) = parity(src);
    assert!(error.is_none());
    assert_eq!(disabled, (0, 0));
    // The assignment lowers to an Index and an Update at the same index. In
    // the ordinary loop the Update follows that Index (Issue #894). The
    // array keeps its five elements, so bits[4] needs no check (#1148).
    assert_eq!(checks, (4, 1));
    assert_eq!(on.ops["istore8"], off.ops["istore8"] + 1);
    // An increment depending on the current counter cannot be hoisted. The
    // original loop (#894) and its general copy (#900) both keep the check of
    // the Index, and the Update at the same index does not repeat it.
    // As above, bits[4] is in bounds.
    let varying = src.replace("i += step", "i += i + step");
    assert_eq!(jit_of(&varying, "none").elided_checks(), (3, 0));

    // A zero stride at a valid index never exits. The ordinary loop must
    // remain interruptible, even though it keeps writing the same byte.
    let stalled = src.replace("mark(0, 4, 2)", "mark(0, 4, 0)");
    let jit = jit_of(&stalled, "none");
    let err = jit
        .call(
            jit.function("main").unwrap(),
            Some(jit::Deadline::after(20)),
        )
        .unwrap_err();
    assert_eq!(err.code, "SHK-R009");

    // Use a valid invariant index so an OOB diagnostic cannot mask the
    // final addition when the counter itself is close to Int.MAX.
    let near_max = src
        .replace("bits[i]", "bits[4]")
        .replace("mark(0, 4, 2)", "mark(Int.MAX - 1, Int.MAX, 2)");
    let (error, _) = parity(&near_max);
    let error = error.unwrap();
    assert_eq!(error.code, "SHK-R001");
    assert_eq!(error.span.start, near_max.find("i += step").unwrap());
}

#[test]
fn increment_proof_is_independent_and_local() {
    use Shape2::*;
    // i < len <= Int.MAX: proven even from Int.MAX, where the guard fails.
    assert_eq!(facts(&counted(Canonical(Compare::Lt, 1), 0)), (1, 1));
    assert_eq!(facts(&counted(Canonical(Compare::Lt, 1), i64::MAX)), (1, 1));
    // Inclusive bound, negative start and a step of two prove nothing.
    assert_eq!(facts(&counted(Canonical(Compare::Le, 1), 0)), (0, 0));
    assert_eq!(facts(&counted(Canonical(Compare::Lt, 1), -1)), (0, 0));
    assert_eq!(facts(&counted(Step(2), 0)), (0, 0));
    // An increment before the guard keeps its check. The Index proof relies
    // on that check trapping, so it is still certified.
    assert_eq!(facts(&counted(Header, 0)), (1, 0));
    // A latch also reached from the false edge is not dominated by the body.
    assert_eq!(facts(&counted(Unguarded, 0)), (1, 0));
    // Every incoming edge counts: a second back edge passing i - 1.
    assert_eq!(facts(&counted(Decrement, 0)), (0, 0));
    // An exceptional edge into the header is rejected by the verifier (a
    // cleanup handler has no parameters) and by the analysis itself.
    let mut p = counted(Canonical(Compare::Lt, 1), 0);
    p.functions[0].blocks[2].unwind = Some(BlockId(1));
    assert!(ir::verify(&p).is_err());
    assert!(proven_in_bounds(&p.functions[0]).is_empty());
    assert!(proven_increments(&p.functions[0]).is_empty());
}

fn native(p: &Program<core::Function>, disable: &str) -> Jit {
    let cfg = OptConfig::from_disable_list(disable).unwrap();
    let verified = ir::verify(p).unwrap();
    jit::compile_verified_with_opt(&verified, NativeOptConfig::default(), &cfg).unwrap()
}

/// The private latch advances by two, but a second edge enters the same
/// header at 6 + q. Only the first entry is known to start at zero.
fn inclusive_reentry(q: i64) -> Program<core::Function> {
    let s = span();
    program("main", |f| {
        f.signature.params.clear();
        let array = IrTy::Array(Box::new(IrTy::Bool));
        let b0 = f.block(s, []);
        let h = f.block(s, [(s, array.clone()), (s, IrTy::Int), (s, IrTy::Bool)]);
        let body = f.block(s, []);
        let out = f.block(s, []);
        let again = f.block(s, []);
        let done = f.block(s, []);
        let edge = |target, args| Edge { target, args };
        let branch = |condition, yes, no| Exit::Branch {
            condition,
            then_: edge(yes, vec![]),
            else_: edge(no, vec![]),
        };
        let no = f.emit(b0, s, IrTy::Bool, Op::Literal(Literal::Bool(false)));
        let yes = f.emit(b0, s, IrTy::Bool, Op::Literal(Literal::Bool(true)));
        let bits = f.emit(b0, s, array.clone(), Op::Array(vec![no; 5]));
        let zero = f.emit(b0, s, IrTy::Int, Op::Literal(Literal::Int(0)));
        let bound = f.emit(b0, s, IrTy::Int, Op::Literal(Literal::Int(4)));
        f.finish(b0, s, Exit::Jump(edge(h, vec![bits, zero, yes])));
        let (a, i, first) = (f.param(h, 0), f.param(h, 1), f.param(h, 2));
        let more = f.emit(h, s, IrTy::Bool, Op::Compare(Compare::Le, i, bound));
        f.finish(h, s, branch(more, body, out));
        let updated = f.emit(
            body,
            s,
            array,
            Op::Update {
                source: a,
                index: i,
                value: yes,
            },
        );
        let two = f.emit(body, s, IrTy::Int, Op::Literal(Literal::Int(2)));
        let next = f.emit(body, s, IrTy::Int, Op::CheckedAdd(i, two));
        f.finish(body, s, Exit::Jump(edge(h, vec![updated, next, first])));
        f.finish(out, s, branch(first, again, done));
        let delta = f.emit(again, s, IrTy::Int, Op::Literal(Literal::Int(q)));
        let restart = f.emit(again, s, IrTy::Int, Op::CheckedAdd(i, delta));
        f.finish(again, s, Exit::Jump(edge(h, vec![a, restart, no])));
        f.finish(done, s, Exit::Return(i));
    })
}

#[test]
fn inclusive_loop_checks_the_lower_bound_on_reentry() {
    for q in [-6, -4, -7, -8, -30] {
        let p = inclusive_reentry(q);
        for disable in MODES {
            let jit = native(&p, disable);
            // The guard bounds i on both of its arms, so neither the step
            // nor the restart overflows. The loop leaves with i > 4, so
            // i - 4 is an index of the five elements (#1148).
            let expected = match disable {
                "none" => (1 + usize::from(q == -4), 3),
                _ => (0, 0),
            };
            assert_eq!(jit.elided_checks(), expected, "q={q}, {disable}");
            let result = jit.call(jit.function("main").unwrap(), None);
            if q >= -6 {
                assert_eq!(result.unwrap(), Literal::Int(6));
            } else {
                let d = result.unwrap_err();
                assert_eq!((d.code, d.span), ("SHK-R007", span()), "q={q}, {disable}");
            }
        }
    }
}

/// `counted` called from a zero-argument entry with `[1, 2, 3]`.
fn with_entry(mut p: Program<core::Function>) -> Program<core::Function> {
    let s = span();
    let mut main = core::Function::new(Signature {
        module: ModuleId(0),
        item: Named {
            name: "main".into(),
            span: s,
        },
        params: vec![],
        result: IrTy::Int,
        effects: Effects::default(),
    });
    let b = main.block(s, []);
    let xs: Vec<_> = (1..=3)
        .map(|n| main.emit(b, s, IrTy::Int, Op::Literal(Literal::Int(n))))
        .collect();
    let a = main.emit(b, s, IrTy::Array(Box::new(IrTy::Int)), Op::Array(xs));
    let r = main.emit(
        b,
        s,
        IrTy::Int,
        Op::Call {
            target: core::Callee::Direct(FnId(0)),
            args: vec![a],
            effects: Effects::default(),
        },
    );
    main.finish(b, s, Exit::Return(r));
    p.functions.push(main);
    p
}

#[test]
fn int_max_boundary_traps_only_where_unproven() {
    use Shape2::*;
    for (shape, init, expect) in [
        // The guard fails at once: no overflow, the counter is returned.
        (Canonical(Compare::Lt, 1), i64::MAX, Ok(i64::MAX)),
        (Canonical(Compare::Lt, 1), 0, Ok(3)),
        // The checked increment before the guard overflows.
        (Header, i64::MAX, Err("SHK-R001")),
        // The false edge reaches the unproven increment.
        (Unguarded, i64::MAX, Err("SHK-R001")),
        // a[0] == 1 sends -1 back to the header: a[-1] must still trap.
        (Decrement, 0, Err("SHK-R007")),
    ] {
        let p = with_entry(counted(shape, init));
        let mut elided = vec![];
        for disable in MODES {
            let jit = native(&p, disable);
            let got = jit.call(jit.function("main").unwrap(), None);
            match (&got, expect) {
                (Ok(Literal::Int(n)), Ok(m)) => assert_eq!(*n, m),
                (Err(d), Err(code)) => assert_eq!((d.code, d.span), (code, span())),
                _ => panic!("{disable}: {got:?}"),
            }
            elided.push(jit.elided_checks());
        }
        // Every shape has an original and a specialized copy (#612, #898).
        let index = 2 * usize::from(!matches!(shape, Decrement));
        // In `Decrement`, i + 1 and i - 1 follow the access a[i] (Issue #894).
        let proven = 2 * match shape {
            Canonical(..) => 1,
            Decrement => 2,
            _ => 0,
        };
        assert_eq!(elided, [(index, proven), (0, 0)]);
    }
}

/// `scan(a, t)` reads `a[i]` and byte `i` of `t` in a loop guarded by
/// `i < a.len()`, called with `[1, 2, 3]` and `text`.
fn bytes_fixture(text: &str) -> Program<core::Function> {
    let s = span();
    let array = IrTy::Array(Box::new(IrTy::Int));
    let named = |name: &str| Named {
        name: name.into(),
        span: s,
    };
    let param = |name: &str, ty: &IrTy| Param {
        item: named(name),
        ty: ty.clone(),
        local: false,
    };
    let mut f = core::Function::new(Signature {
        module: ModuleId(0),
        item: named("scan"),
        params: vec![param("a", &array), param("t", &IrTy::String)],
        result: IrTy::Int,
        effects: Effects::default(),
    });
    let b0 = f.block(s, [(s, array.clone()), (s, IrTy::String)]);
    let h = f.block(s, [(s, IrTy::Int)]);
    let body = f.block(s, []);
    let done = f.block(s, []);
    let (a, t) = (f.param(b0, 0), f.param(b0, 1));
    let zero = f.emit(b0, s, IrTy::Int, Op::Literal(Literal::Int(0)));
    let len = f.emit(b0, s, IrTy::Int, Op::Length(a));
    let edge = |target, args| Edge { target, args };
    f.finish(b0, s, Exit::Jump(edge(h, vec![zero])));
    let i = f.param(h, 0);
    let more = f.emit(h, s, IrTy::Bool, Op::Compare(Compare::Lt, i, len));
    f.finish(
        h,
        s,
        Exit::Branch {
            condition: more,
            then_: edge(body, vec![]),
            else_: edge(done, vec![]),
        },
    );
    f.emit(body, s, IrTy::Int, Op::Index(a, i));
    f.emit(
        body,
        s,
        IrTy::Int,
        Op::Intrinsic(ir::intrinsic::Intrinsic::StrByte, vec![t, i]),
    );
    let one = f.emit(body, s, IrTy::Int, Op::Literal(Literal::Int(1)));
    let next = f.emit(body, s, IrTy::Int, Op::CheckedAdd(i, one));
    f.finish(body, s, Exit::Jump(edge(h, vec![next])));
    f.finish(done, s, Exit::Return(i));
    let mut main = core::Function::new(Signature {
        module: ModuleId(0),
        item: named("main"),
        params: vec![],
        result: IrTy::Int,
        effects: Effects::default(),
    });
    let m = main.block(s, []);
    let xs: Vec<_> = (1..=3)
        .map(|n| main.emit(m, s, IrTy::Int, Op::Literal(Literal::Int(n))))
        .collect();
    let a = main.emit(m, s, array, Op::Array(xs));
    let t = main.emit(m, s, IrTy::String, Op::Text(text.into()));
    let r = main.emit(
        m,
        s,
        IrTy::Int,
        Op::Call {
            target: core::Callee::Direct(FnId(0)),
            args: vec![a, t],
            effects: Effects::default(),
        },
    );
    main.finish(m, s, Exit::Return(r));
    Program {
        source_file_count: 1,
        modules: vec![named("@")],
        traits: vec![],
        operations: vec![],
        adts: vec![],
        functions: vec![f, main],
        groups: vec![],
    }
}

#[test]
fn string_bytes_keep_their_check_beside_a_proven_index() {
    for (text, expect) in [
        ("abc", Ok(3)),
        ("ab", Err("SHK-R007")),
        ("é", Err("SHK-R007")),
    ] {
        let p = bytes_fixture(text);
        let mut shapes: Vec<Shape> = vec![];
        for disable in MODES {
            let jit = native(&p, disable);
            let got = jit.call(jit.function("main").unwrap(), None);
            match (&got, expect) {
                (Ok(Literal::Int(n)), Ok(m)) => assert_eq!(*n, m),
                (Err(d), Err(code)) => assert_eq!((d.code, d.span), (code, span())),
                _ => panic!("{disable}: {got:?}"),
            }
            assert_eq!(
                jit.elided_checks(),
                if disable == "none" { (2, 2) } else { (0, 0) }
            );
            shapes.push(shape(jit.clif()));
        }
        // The byte read keeps its comparison, the Index loses its own. So it is
        // in the copy for the read-only array (#1264), which `bce` also makes.
        assert_eq!(shapes[0].ops["icmp uge"], 2);
        assert_eq!(shapes[1].ops["icmp uge"], 2);
    }
}

#[test]
fn byte_length_covers_utf8_bytes_only() {
    for text in ["", "é", "雪"] {
        let mut p = bytes_fixture(text);
        let f = &mut p.functions[0];
        let t = f.param(BlockId(0), 1);
        f.blocks[0].instructions.last_mut().unwrap().op = Op::ByteLength(t);
        let byte = f.blocks[2].instructions[1].result.id;
        assert_eq!(proven_in_bounds(f), [byte].into());
        for mode in MODES {
            let jit = native(&p, mode);
            assert_eq!(
                jit.call(jit.function("main").unwrap(), None).unwrap(),
                Literal::Int(text.len() as i64)
            );
            // One in the loop and one in its copy, or both checks of the loop.
            assert_eq!(shape(jit.clif()).ops["icmp uge"], 2);
        }
    }
}

#[test]
fn while_multi_array_and_carried_updates() {
    let src = "fn main() {
        let a = [1,2,3]
        let mut b = [4,5,6,7]
        let mut i = 0
        while i < 3 {
            b[i] = a[i] + b[i]
            i += 1
        }
        assert b[2] == 9
    }";
    let (err, [(_, (on, _)), (_, off)]) = parity(src);
    assert!(err.is_none());
    assert!(on >= 3, "{on}");
    assert_eq!(off, (0, 0));
    let (err, _) = parity(&src.replace("[4,5,6,7]", "[4,5]"));
    assert_eq!(err.unwrap().code, "SHK-R007");
}

#[test]
fn carried_proof_rejects_rebinding_and_accepts_a_shorter_bound() {
    let src = "fn main() {
        let mut a = [1,2,3,4]
        for i in 0..<a.len() - 1 { a[i] = a[i] + 2 }
        assert a[2] == 5
    }";
    let (err, [(_, (on, _)), (_, off)]) = parity(src);
    assert!(err.is_none());
    assert!(on >= 2);
    assert_eq!(off, (0, 0));
    let rebound = src.replace("a[i] = a[i] + 2", "a[i] = a[i] + 2; a = [0]");
    let (err, [(_, (on, _)), _]) = parity(&rebound);
    assert_eq!(err.unwrap().code, "SHK-R007");
    // The failing first read is checked. The target check of the assignment is
    // the first read itself (#1148, ADR 0486), and its Update repeats the index
    // on an array of the same length (#894).
    assert_eq!(on, 1);
}

#[test]
fn byte_length_of_offset_view_covers_its_bytes_until_reassignment() {
    use ir::intrinsic::Intrinsic;
    enum Input {
        OwnedView,
        OffsetString,
        Reassigned,
    }
    for input in [Input::OwnedView, Input::OffsetString, Input::Reassigned] {
        let reassign = matches!(input, Input::Reassigned);
        let s = span();
        let p = program("main", |f| {
            f.signature.params.clear();
            let entry = f.block(s, []);
            let h = f.block(s, [(s, IrTy::Int), (s, IrTy::Int), (s, IrTy::String)]);
            let body = f.block(s, []);
            let done = f.block(s, []);
            let zero = f.emit(entry, s, IrTy::Int, Op::Literal(Literal::Int(0)));
            let one = f.emit(entry, s, IrTy::Int, Op::Literal(Literal::Int(1)));
            let source = f.emit(entry, s, IrTy::String, Op::Text("x雪y".into()));
            let (text, limit) = match input {
                Input::OffsetString => {
                    // StrBytes retains a pointer inside this small buffer.
                    let end = f.emit(entry, s, IrTy::Int, Op::Literal(Literal::Int(4)));
                    let part = f.emit(
                        entry,
                        s,
                        IrTy::String,
                        Op::Intrinsic(Intrinsic::StrBytes, vec![source, one, end]),
                    );
                    (part, part)
                }
                Input::OwnedView | Input::Reassigned => {
                    let end = f.emit(entry, s, IrTy::Int, Op::Literal(Literal::Int(2)));
                    let view = f.emit(
                        entry,
                        s,
                        IrTy::StrView,
                        Op::View {
                            source,
                            start: one,
                            end,
                        },
                    );
                    // Verified Core requires a String for StrByte.
                    (f.emit(entry, s, IrTy::String, Op::Own(view)), view)
                }
            };
            let len = f.emit(entry, s, IrTy::Int, Op::ByteLength(limit));
            let empty = f.emit(entry, s, IrTy::String, Op::Text("".into()));
            let edge = |target, args| Edge { target, args };
            f.finish(entry, s, Exit::Jump(edge(h, vec![zero, zero, text])));
            let (i, sum) = (f.param(h, 0), f.param(h, 1));
            let more = f.emit(h, s, IrTy::Bool, Op::Compare(Compare::Lt, i, len));
            f.finish(
                h,
                s,
                Exit::Branch {
                    condition: more,
                    then_: edge(body, vec![]),
                    else_: edge(done, vec![]),
                },
            );
            let input = if reassign { f.param(h, 2) } else { text };
            let byte = f.emit(
                body,
                s,
                IrTy::Int,
                Op::Intrinsic(Intrinsic::StrByte, vec![input, i]),
            );
            let total = f.emit(body, s, IrTy::Int, Op::CheckedAdd(sum, byte));
            let next = f.emit(body, s, IrTy::Int, Op::CheckedAdd(i, one));
            f.finish(body, s, Exit::Jump(edge(h, vec![next, total, empty])));
            f.finish(done, s, Exit::Return(sum));
        });
        let f = &p.functions[0];
        let byte = f.blocks[2].instructions[0].result.id;
        assert_eq!(proven_in_bounds(f).contains(&byte), !reassign);
        for mode in MODES {
            let jit = native(&p, mode);
            let result = jit.call(jit.function("main").unwrap(), None);
            if reassign {
                let err = result.unwrap_err();
                assert_eq!((err.code, err.span), ("SHK-R007", s));
            } else {
                assert_eq!(
                    result.unwrap(),
                    Literal::Int("雪".bytes().map(i64::from).sum())
                );
            }
            assert_eq!(
                jit.elided_checks().0,
                usize::from(mode == "none" && !reassign)
            );
        }
    }
}
