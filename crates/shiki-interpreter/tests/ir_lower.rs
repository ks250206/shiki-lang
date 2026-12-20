use shiki_interpreter::{
    check,
    ir::{
        core::{Behavior, Callee, Exit, Op, TrapClass},
        hir::ExprKind as H,
        *,
    },
};
use shiki_syntax::{Span, parse};

fn lower(src: &str) -> (Program<hir::Function>, Program<core::Function>) {
    let ast = parse(src).unwrap();
    let checked = check(&ast).unwrap();
    let h = lower_to_hir(&checked).unwrap();
    let c = lower_to_core(&h).unwrap();
    // Every positive lowering must also certify (ADR 0261) and compile for
    // the Phase 0 VM (ADR 0263).
    let verified = verify(&c).expect("lowered Core IR must verify");
    compile(&verified).expect("lowered Core IR must compile for the Phase 0 VM");
    (h, c)
}

fn site(src: &str, s: &str) -> Span {
    let start = src.find(s).unwrap();
    Span {
        file: 0,
        start,
        end: start + s.len(),
    }
}

fn tail(e: &hir::Expr) -> &hir::Expr {
    let H::Block(_, _, t) = &e.kind else { panic!() };
    t
}

fn exit(b: &core::BasicBlock) -> &Exit {
    &b.terminator.as_ref().unwrap().kind
}

#[test]
fn checked_add_stays_in_then_with_original_bytes() {
    for (src, add) in [
        (
            "\u{feff}// 日本語\r\nfn choose(flag: Bool, x: Int, y: Int) -> Int {\r\n if flag { x + y } else { x }\r\n}\r\nfn run() -> Int { choose(false, Int.MAX, 1) }",
            "x + y",
        ),
        (
            "fn 選択(cond: Bool) -> Int { if cond { Int.MAX + 1 } else { 42 } }",
            "Int.MAX + 1",
        ),
    ] {
        let (h, c) = lower(src);
        let H::If { then_, else_, .. } = &tail(&h.functions[0].body).kind else {
            panic!()
        };
        assert!(matches!(tail(then_).kind, H::CheckedAdd(..)));
        assert_eq!(tail(then_).span, site(src, add));
        assert!(matches!(tail(else_).kind, H::Read(_) | H::Literal(_)));
        let b = &c.functions[0].blocks;
        let Exit::Branch { then_, else_, .. } = exit(&b[0]) else {
            panic!()
        };
        let adds: Vec<_> = b
            .iter()
            .enumerate()
            .flat_map(|(i, b)| b.instructions.iter().map(move |x| (i, x)))
            .filter(|(_, x)| matches!(x.op, Op::CheckedAdd(..)))
            .collect();
        assert_eq!(adds.len(), 1);
        let (i, x) = adds[0];
        assert_eq!(i, then_.target.0);
        assert_eq!(x.result.span, site(src, add));
        assert_eq!(x.op.behavior(), Behavior::MayTrap(TrapClass::Semantic));
        let Exit::Jump(a) = exit(&b[i]) else { panic!() };
        let Exit::Jump(d) = exit(&b[else_.target.0]) else {
            panic!()
        };
        assert_eq!(a.target, d.target);
        assert_eq!(a.args, [x.result.id]);
        assert_eq!(b[a.target.0].params[0].ty, IrTy::Int);
        assert!(matches!(exit(&b[a.target.0]),Exit::Return(v) if *v==b[a.target.0].params[0].id));
    }
}

#[test]
fn nested_shadowing_restores_outer_read() {
    let (h, c) = lower(
        "fn f(b: Bool, x: Int) -> Int { let y = if b { let x = x + 1; x } else { let x = 2; x }; y + x }",
    );
    let f = &h.functions[0];
    let ids: Vec<_> = f
        .locals
        .iter()
        .filter(|(_, l)| l.item.name == "x")
        .map(|(id, _)| id)
        .collect();
    assert_eq!(ids, [LocalId(1), LocalId(2), LocalId(3)]);
    let H::CheckedAdd(_, x) = &tail(&f.body).kind else {
        panic!()
    };
    assert!(matches!(x.kind,H::Read(id) if id==ids[0]));
    let b = &c.functions[0].blocks;
    let outer = b[0].params[1].id;
    let Exit::Jump(a) = exit(&b[1]) else { panic!() };
    let Exit::Jump(d) = exit(&b[2]) else { panic!() };
    let join = &b[a.target.0];
    let values = std::collections::BTreeSet::from([outer, a.args[0], d.args[0], join.params[0].id]);
    assert_eq!(values.len(), 4);
    assert!(
        matches!(join.instructions[0].op,Op::CheckedAdd(y,x) if y==join.params[0].id && x==outer)
    );
}

#[test]
fn forward_calls_are_evaluated_left_to_right() {
    let src = "fn run() -> Int { f(g(1), h(2)) }
fn f(a: Int,b: Int) -> Int { a + b }
fn g(x: Int) -> Int { x }
fn h(x: Int) -> Int { x }";
    let (h, c) = lower(src);
    assert_eq!(
        c.functions[1].signature.params,
        h.functions[1].signature.params
    );
    let ins = &c.functions[0].blocks[0].instructions;
    assert_eq!(ins.len(), 5);
    for (i, id, s, args) in [
        (1, 2, "g(1)", vec![0]),
        (3, 3, "h(2)", vec![2]),
        (4, 1, "f(g(1), h(2))", vec![1, 3]),
    ] {
        let Op::Call {
            target: Callee::Direct(fid),
            args: actual,
            ..
        } = &ins[i].op
        else {
            panic!()
        };
        assert_eq!(*fid, FnId(id));
        assert_eq!(
            *actual,
            args.into_iter()
                .map(|j: usize| ins[j].result.id)
                .collect::<Vec<_>>()
        );
        assert_eq!(ins[i].result.span, site(src, s));
    }
}

#[test]
fn early_return_has_no_edge_to_recursive_continuation() {
    let (_, c) = lower(
        "fn step(done: Bool, x: Int) -> Int { if done { return x }; step(true, x + 1) }
fn stop(b: Bool) { if b { return } else { return } }",
    );
    let b = &c.functions[0].blocks;
    assert!(matches!(exit(&b[1]),Exit::Return(v) if *v==b[0].params[1].id));
    let Exit::Jump(e) = exit(&b[2]) else { panic!() };
    let join = &b[e.target.0];
    assert_eq!(join.params[0].ty, IrTy::Unit);
    assert!(matches!(
        join.instructions.last().unwrap().op,
        Op::Call {
            target: Callee::Direct(FnId(0)),
            ..
        }
    ));
    assert!(matches!(exit(join), Exit::Return(_)));
    let stop = &c.functions[1].blocks;
    assert_eq!(stop.len(), 3);
    assert!(stop[1..].iter().all(|b| matches!(exit(b), Exit::Return(_))));
}

#[test]
fn unsupported_is_located_before_execution() {
    for (src, s) in [
        (
            "fn f() { Console.handle(fn() effects { Console } { print(1) }, fn(s: String) {}) }",
            "Console.handle(fn() effects { Console } { print(1) }, fn(s: String) {})",
        ),
        // Generics and closures are lowered since ADR 0265/0267, arrays,
        // strings and views since ADR 0268, ADTs, `match`, operators,
        // contracts, cleanups and `Console` since #465/#468, `F64`, `Char`
        // and array iteration since ADR 0288, and `F32` / `Complex` since
        // ADR 0343; other types, builtin collections without the WasmGC
        // prelude, or-patterns and shifts are not.
        ("fn f(x: F16) {}", "F16"),
        ("fn f(xs: Set[Int]) -> Int { xs.len() }", "Set"),
        (
            "fn f(x: Int) -> Int { match x { 1 | 2 => 0, _ => 1 } }",
            "1 | 2",
        ),
        ("fn f() -> Int { if false { 2 << 3 } else { 0 } }", "2 << 3"),
    ] {
        let p = parse(src).unwrap();
        let checked = check(&p).unwrap();
        let err = lower_checked_to_core(&checked).unwrap_err();
        assert_eq!(err.span, site(src, s), "{src}: {err}");
        assert!(!err.feature.is_empty());
    }
}

#[test]
fn alias_shadowing_gets_a_fresh_definition() {
    let (h, c) = lower("fn f(x: Int) -> Int { { let x = x; x } }");
    assert_eq!(h.functions[0].locals.iter().count(), 2);
    let b = &c.functions[0].blocks;
    let Exit::Jump(e) = exit(&b[0]) else { panic!() };
    assert_eq!(e.args, [b[0].params[0].id]);
    let next = &b[e.target.0];
    assert_ne!(next.params[0].id, e.args[0]);
    assert!(matches!(exit(next),Exit::Return(v) if *v==next.params[0].id));
}

#[test]
fn public_hir_checks_a_defer_body_even_after_return() {
    let (mut h, _) = lower("fn f() { return }");
    let body = &mut h.functions[0].body;
    let H::Block(_, ss, tail) = &mut body.kind else {
        panic!()
    };
    let span = tail.span;
    let unit = || hir::Expr::new(span, IrTy::Unit, H::Literal(Literal::Unit));
    let ret = std::mem::replace(tail.as_mut(), unit());
    ss.push(hir::Statement {
        span,
        kind: hir::StatementKind::Eval(ret),
    });
    // Dead cleanups run nowhere, but their bodies are still checked (#468):
    // here an expression of an open type in a function without parameters.
    let open = hir::Expr::new(span, IrTy::Param(TypeParamId(0)), H::Literal(Literal::Unit));
    ss.push(hir::Statement {
        span,
        kind: hir::StatementKind::Defer(open),
    });
    assert_eq!(lower_to_core(&h).unwrap_err().span, span);
}

#[test]
fn argument_after_if_is_emitted_at_the_join() {
    let src = "fn run(b: Bool) -> Unit { sink(if b { true } else { false }, 1 + 2) }
fn sink(b: Bool, n: Int) -> Unit { () }";
    let (_, c) = lower(src);
    let blocks = &c.functions[0].blocks;
    let Exit::Jump(edge) = exit(&blocks[1]) else {
        panic!()
    };
    let join = &blocks[edge.target.0];
    assert_eq!(join.params[0].ty, IrTy::Bool);
    assert_eq!(
        join.params[0].span,
        site(src, "if b { true } else { false }")
    );
    assert!(blocks[0].instructions.is_empty());
    let ins = &join.instructions;
    assert!(matches!(ins[2].op, Op::CheckedAdd(..)));
    assert!(matches!(&ins[3].op,Op::Call{args,..} if args==&[join.params[0].id,ins[2].result.id]));
    assert_eq!(ins[3].result.ty, IrTy::Unit);
}
