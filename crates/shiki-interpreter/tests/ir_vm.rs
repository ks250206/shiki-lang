//! Verified Core IR on the Phase 0 VM (ADR 0263, #463): every result and
//! every trap (code, span, message, backtrace) must equal the legacy
//! evaluator's, and nothing may run before the whole program is accepted.
use shiki_interpreter::{
    check,
    ir::{
        core::{Edge, Exit, Op},
        *,
    },
};
use shiki_syntax::{Diagnostic, Span, parse};

const CHOOSE: &str = "\u{feff}// 分岐で選ばれた加算だけが溢れる\r\nfn choose(flag: Bool, a: Int, b: Int) -> Int {\r\n  if flag { a + b } else { a }\r\n}\r\n";

fn site(src: &str, s: &str) -> Span {
    let start = src.find(s).unwrap();
    Span {
        file: 0,
        start,
        end: start + s.len(),
    }
}

fn lowered(src: &str) -> Program<core::Function> {
    let ast = parse(src).unwrap();
    let checked = check(&ast).unwrap();
    lower_checked_to_core(&checked).unwrap()
}

fn executable(src: &str) -> Executable {
    let core = lowered(src);
    compile(&verify(&core).expect("lowered Core IR must verify")).unwrap()
}

fn show(l: Literal) -> String {
    match l {
        Literal::Unit => "()".into(),
        Literal::Int(i) => i.to_string(),
        Literal::Bool(b) => b.to_string(),
        Literal::F64(bits) => f64::from_bits(bits).to_string(),
        Literal::Char(c) => c.to_string(),
    }
}

/// The legacy evaluator's printed value of `expr` after the functions of `src`.
fn legacy_value(src: &str, expr: &str) -> String {
    let src = format!("{src}\nfn main() effects {{ Console }} {{ println({expr}) }}\n");
    let ast = parse(&src).unwrap();
    let mut out = Vec::new();
    check(&ast).unwrap().run(&mut out).unwrap();
    String::from_utf8(out).unwrap().trim_end().to_owned()
}

/// `main` of `src` on the legacy evaluator and on the Core path.
fn both_mains(src: &str) -> (Result<(), Diagnostic>, Result<Literal, Diagnostic>) {
    let ast = parse(src).unwrap();
    let checked = check(&ast).unwrap();
    let mut out = Vec::new();
    let legacy = checked.run(&mut out);
    assert!(out.is_empty());
    let core = prepare_main(&checked).unwrap().run();
    (legacy, core)
}

fn same_trap(src: &str) -> Diagnostic {
    let (legacy, core) = both_mains(src);
    let (legacy, core) = (legacy.unwrap_err(), core.unwrap_err());
    assert_eq!(
        (legacy.code, legacy.span, &legacy.message),
        (core.code, core.span, &core.message)
    );
    assert_eq!(legacy.backtrace, core.backtrace);
    core
}

fn agree(src: &str, f: &str, args: &[Literal], expr: &str) -> Literal {
    let exe = executable(src);
    let value = exe.call(exe.function(f).unwrap(), args).unwrap();
    assert_eq!(show(value), legacy_value(src, expr), "{f}{args:?}");
    value
}

#[test]
fn branch_guarded_overflow_only_traps_when_selected() {
    let value = agree(
        CHOOSE,
        "choose",
        &[
            Literal::Bool(false),
            Literal::Int(i64::MAX),
            Literal::Int(1),
        ],
        "choose(false, Int.MAX, 1)",
    );
    assert_eq!(value, Literal::Int(i64::MAX));
    let exe = executable(CHOOSE);
    let choose = exe.function("choose").unwrap();
    let d = exe
        .call(
            choose,
            &[Literal::Bool(true), Literal::Int(i64::MAX), Literal::Int(1)],
        )
        .unwrap_err();
    assert_eq!((d.code, d.span), ("SHK-R001", site(CHOOSE, "a + b")));
    // The same trap through main, frame for frame, as the evaluator reports it.
    let src = format!("{CHOOSE}fn main() {{ let r = choose(true, Int.MAX, 1) }}\r\n");
    let d = same_trap(&src);
    assert_eq!(d.span, site(&src, "a + b"));
    let frames = &d.backtrace.as_ref().unwrap().frames;
    assert_eq!(frames.len(), 2);
    assert_eq!(frames[1].span, site(&src, "choose(true, Int.MAX, 1)"));
}

#[test]
fn shadowing_unit_and_bool_results_match_the_evaluator() {
    let src = "fn shadow(x: Int) -> Int {
  let y = { let x = x + 1; x + x };
  let x = y + x;
  x
}
fn flip(b: Bool) -> Bool { if b { false } else { true } }
fn nothing(b: Bool) { if b { () } else { () } }
fn same(x: Int) -> Int { let y = x; let z = y; z + y }";
    agree(src, "shadow", &[Literal::Int(5)], "shadow(5)");
    assert_eq!(
        agree(src, "shadow", &[Literal::Int(5)], "shadow(5)"),
        Literal::Int(17)
    );
    for b in [true, false] {
        agree(src, "flip", &[Literal::Bool(b)], &format!("flip({b})"));
        agree(
            src,
            "nothing",
            &[Literal::Bool(b)],
            &format!("nothing({b})"),
        );
    }
    assert_eq!(
        agree(src, "same", &[Literal::Int(4)], "same(4)"),
        Literal::Int(8)
    );
}

#[test]
fn arguments_trap_left_to_right_at_the_first_operand() {
    let src = "fn pair(a: Int, b: Int) -> Int { a }\nfn main() { let r = pair(Int.MAX + 1, Int.MAX + 2) }\n";
    let d = same_trap(src);
    assert_eq!((d.code, d.span), ("SHK-R001", site(src, "Int.MAX + 1")));
}

#[test]
fn self_and_mutual_recursion_and_early_return() {
    let src = "fn twice(go: Bool, x: Int) -> Int { if go { twice(false, x + x) } else { x } }
fn ping(more: Bool, x: Int) -> Int { if more { pong(x + 1) } else { x } }
fn pong(x: Int) -> Int { ping(false, x + 10) }
fn early(b: Bool, x: Int) -> Int {
  if b { return x + 1 } else { () }
  x + 2
}";
    assert_eq!(
        agree(
            src,
            "twice",
            &[Literal::Bool(true), Literal::Int(21)],
            "twice(true, 21)"
        ),
        Literal::Int(42)
    );
    assert_eq!(
        agree(
            src,
            "ping",
            &[Literal::Bool(true), Literal::Int(1)],
            "ping(true, 1)"
        ),
        Literal::Int(12)
    );
    for b in [true, false] {
        agree(
            src,
            "early",
            &[Literal::Bool(b), Literal::Int(40)],
            &format!("early({b}, 40)"),
        );
    }
    // A recursion ended by overflow: the trap and every frame match.
    let climb =
        "fn climb(x: Int) -> Int { climb(x + 1) }\nfn main() { let r = climb(Int.MAX + -3) }\n";
    let d = same_trap(climb);
    assert_eq!((d.code, d.span), ("SHK-R001", site(climb, "x + 1")));
    assert_eq!(d.backtrace.unwrap().frames.len(), 5);
}

#[test]
fn unbounded_recursion_stops_at_the_call_depth_limit() {
    let src = "fn spin(x: Int) -> Int { spin(x + 1) }\nfn main() { let r = spin(0) }\n";
    let d = same_trap(src);
    assert_eq!(d.code, "SHK-R005");
    assert_eq!(d.span, site(src, "spin"));
}

#[test]
fn re_execution_repeats_results_and_traps_exactly() {
    let exe = executable(CHOOSE);
    let choose = exe.function("choose").unwrap();
    let ok = [
        Literal::Bool(false),
        Literal::Int(i64::MAX),
        Literal::Int(1),
    ];
    let bad = [Literal::Bool(true), Literal::Int(i64::MAX), Literal::Int(1)];
    let first = exe.call(choose, &bad).unwrap_err();
    for _ in 0..3 {
        assert_eq!(exe.call(choose, &ok).unwrap(), Literal::Int(i64::MAX));
        let again = exe.call(choose, &bad).unwrap_err();
        assert_eq!(
            (again.code, again.span, &again.backtrace),
            (first.code, first.span, &first.backtrace)
        );
    }
    // A trap deep in recursion leaves nothing behind for the next run.
    let src = "fn spin(x: Int) -> Int { spin(x + 1) }\nfn main() { let r = spin(0) }\n";
    let ast = parse(src).unwrap();
    let checked = check(&ast).unwrap();
    let main = prepare_main(&checked).unwrap();
    let runs: Vec<_> = (0..2).map(|_| main.run().unwrap_err()).collect();
    assert_eq!(runs[0].backtrace, runs[1].backtrace);
    assert_eq!(dump_core(main.program()), dump_core(&lowered(src)));
}

#[test]
fn unsupported_programs_are_rejected_before_execution() {
    // Lowering refuses what Core cannot hold (an F64) before anything
    // runs, even after a supported `Console` write (#468).
    let src = "fn main() effects { Console } { println(1)\n println(1.5) }";
    let ast = parse(src).unwrap();
    assert!(prepare_main(&check(&ast).unwrap()).is_err());
    let missing = parse("fn f() -> Int { 1 }").unwrap();
    assert_eq!(
        prepare_main(&check(&missing).unwrap())
            .err()
            .unwrap()
            .feature,
        "missing main"
    );

    // The VM checks the whole verified program itself: an exit it
    // cannot run anywhere rejects the program even though `main` would
    // trap first.
    let src = "fn main() { let r = Int.MAX + 1 }\nfn later(a: Int, b: Int) -> Int { a + b }\n";
    let mut core = lowered(src);
    let later = core.functions[1].blocks[0].terminator.as_mut().unwrap();
    // A contract trap runs (#468), but only with a runtime trap code.
    later.kind = Exit::Trap {
        code: "SHK-X999".into(),
        message: "explicit".into(),
    };
    let span = later.span;
    let verified = verify(&core).expect("a trap is valid Core IR");
    let Err(e) = compile(&verified) else {
        panic!("compiled")
    };
    assert_eq!((e.feature, e.span), ("trap code", span));
}

/// Block arguments move simultaneously: a loop header that swaps its two
/// parameters needs temporaries (no lowered program has back edges yet).
#[test]
fn block_arguments_are_parallel_copies() {
    let span = Span {
        file: 0,
        start: 0,
        end: 1,
    };
    let named = |n: &str| Named {
        name: n.into(),
        span,
    };
    let param = |n: &str| Param {
        item: named(n),
        ty: IrTy::Int,
        local: false,
    };
    let mut f = core::Function::new(Signature {
        module: ModuleId(0),
        item: named("swap"),
        params: vec![param("x"), param("y")],
        result: IrTy::Int,
        effects: Effects::default(),
    });
    let entry = f.block(span, [(span, IrTy::Int), (span, IrTy::Int)]);
    let header = f.block(
        span,
        [(span, IrTy::Bool), (span, IrTy::Int), (span, IrTy::Int)],
    );
    let body = f.block(span, []);
    let done = f.block(span, []);
    let yes = f.emit(entry, span, IrTy::Bool, Op::Literal(Literal::Bool(true)));
    let (x, y) = (f.param(entry, 0), f.param(entry, 1));
    f.finish(
        entry,
        span,
        Exit::Jump(Edge {
            target: header,
            args: vec![yes, x, y],
        }),
    );
    let (go, a, b) = (f.param(header, 0), f.param(header, 1), f.param(header, 2));
    f.finish(
        header,
        span,
        Exit::Branch {
            condition: go,
            then_: Edge {
                target: body,
                args: vec![],
            },
            else_: Edge {
                target: done,
                args: vec![],
            },
        },
    );
    let no = f.emit(body, span, IrTy::Bool, Op::Literal(Literal::Bool(false)));
    f.finish(
        body,
        span,
        Exit::Jump(Edge {
            target: header,
            args: vec![no, b, a],
        }),
    );
    let one = f.emit(done, span, IrTy::Int, Op::Literal(Literal::Int(1)));
    let r = f.emit(done, span, IrTy::Int, Op::CheckedAdd(b, one));
    f.finish(done, span, Exit::Return(r));
    let p = Program {
        source_file_count: 1,
        modules: vec![named("main")],
        traits: vec![],
        operations: vec![],
        adts: vec![],
        functions: vec![f],
    };
    let exe = compile(&verify(&p).unwrap()).unwrap();
    // After one swap the header holds (y, x): b + 1 is x + 1.
    assert_eq!(
        exe.call(FnId(0), &[Literal::Int(10), Literal::Int(20)])
            .unwrap(),
        Literal::Int(11)
    );
    assert!(exe.call(FnId(0), &[Literal::Bool(true)]).is_err());
}

/// A cyclic swap of two Unit block parameters next to two Int ones across
/// a backedge (#465 review): the Int registers must survive, since a Unit
/// carries no state to copy.
#[test]
fn unit_block_arguments_in_a_cyclic_swap_leave_int_registers_alone() {
    let span = Span {
        file: 0,
        start: 0,
        end: 1,
    };
    let named = |n: &str| Named {
        name: n.into(),
        span,
    };
    let param = |n: &str| Param {
        item: named(n),
        ty: IrTy::Int,
        local: false,
    };
    let mut f = core::Function::new(Signature {
        module: ModuleId(0),
        item: named("swap"),
        params: vec![param("x"), param("y")],
        result: IrTy::Int,
        effects: Effects::default(),
    });
    let entry = f.block(span, [(span, IrTy::Int), (span, IrTy::Int)]);
    let header = f.block(
        span,
        [
            (span, IrTy::Int),
            (span, IrTy::Int),
            (span, IrTy::Unit),
            (span, IrTy::Unit),
            (span, IrTy::Int),
        ],
    );
    let body = f.block(span, []);
    let done = f.block(span, []);
    let (x, y) = (f.param(entry, 0), f.param(entry, 1));
    let u = f.emit(entry, span, IrTy::Unit, Op::Literal(Literal::Unit));
    let w = f.emit(entry, span, IrTy::Unit, Op::Literal(Literal::Unit));
    let zero = f.emit(entry, span, IrTy::Int, Op::Literal(Literal::Int(0)));
    f.finish(
        entry,
        span,
        Exit::Jump(Edge {
            target: header,
            args: vec![x, y, u, w, zero],
        }),
    );
    let (a, b) = (f.param(header, 0), f.param(header, 1));
    let (pu, pw, k) = (f.param(header, 2), f.param(header, 3), f.param(header, 4));
    let three = f.emit(header, span, IrTy::Int, Op::Literal(Literal::Int(3)));
    let go = f.emit(
        header,
        span,
        IrTy::Bool,
        Op::Compare(core::Compare::Lt, k, three),
    );
    f.finish(
        header,
        span,
        Exit::Branch {
            condition: go,
            then_: Edge {
                target: body,
                args: vec![],
            },
            else_: Edge {
                target: done,
                args: vec![],
            },
        },
    );
    let one = f.emit(body, span, IrTy::Int, Op::Literal(Literal::Int(1)));
    let next = f.emit(body, span, IrTy::Int, Op::CheckedAdd(k, one));
    f.finish(
        body,
        span,
        Exit::Jump(Edge {
            target: header,
            args: vec![b, a, pw, pu, next],
        }),
    );
    let hundred = f.emit(done, span, IrTy::Int, Op::Literal(Literal::Int(100)));
    let scaled = f.emit(done, span, IrTy::Int, Op::CheckedMul(a, hundred));
    let r = f.emit(done, span, IrTy::Int, Op::CheckedAdd(scaled, b));
    f.finish(done, span, Exit::Return(r));
    let p = Program {
        source_file_count: 1,
        modules: vec![named("main")],
        traits: vec![],
        operations: vec![],
        adts: vec![],
        functions: vec![f],
    };
    let exe = compile(&verify(&p).unwrap()).unwrap();
    // Three swaps: (a, b) = (y, x), so 100 * y + x.
    assert_eq!(
        exe.call(FnId(0), &[Literal::Int(1), Literal::Int(2)])
            .unwrap(),
        Literal::Int(201)
    );
}

/// Inner calls in argument position must not clobber the caller's live
/// registers: `live`, `k` and the first argument's result all survive both
/// nested calls, with no trap involved.
#[test]
fn nested_calls_preserve_caller_live_registers() {
    let src = "fn f(x: Int) -> Int { let a = x + 100; let b = a + a; b }
fn g(x: Int) -> Int { let c = x + 7; c + c }
fn add(a: Int, b: Int) -> Int { a + b }
fn outer(k: Int) -> Int {
  let live = k + 1000;
  let r = add(f(1), g(2));
  live + r + k
}";
    assert_eq!(
        agree(
            src,
            "add",
            &[Literal::Int(202), Literal::Int(18)],
            "add(f(1), g(2))"
        ),
        Literal::Int(220)
    );
    assert_eq!(
        agree(src, "outer", &[Literal::Int(5)], "outer(5)"),
        Literal::Int(1230)
    );
    // Called repeatedly, nothing leaks between frames.
    let exe = executable(src);
    let outer = exe.function("outer").unwrap();
    for k in [0, 5, -7] {
        let value = exe.call(outer, &[Literal::Int(k)]).unwrap();
        assert_eq!(value, Literal::Int(1000 + 2 * k + 220));
    }
}

/// A function id the program does not have is a clean error, not a panic.
#[test]
fn unknown_function_ids_are_rejected_without_panicking() {
    let exe = executable(CHOOSE);
    let d = exe.call(FnId(99), &[]).unwrap_err();
    assert_eq!(d.code, "SHK-T001");
    assert!(d.message.contains("unknown function"), "{}", d.message);
}
