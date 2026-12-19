//! Downstream construction through the same public surface available to JS.
use IrTy::{Bool, Int};
use shiki_interpreter::ir::{
    core::{self, Behavior, Callee, Edge, Exit, Op, SwitchCase, TrapClass},
    hir::{self, Dispatch, Expr, ExprKind as K, Pattern, PatternKind, Statement, StatementKind},
    *,
};
use shiki_syntax::Span;

fn at(start: usize, end: usize) -> Span {
    Span {
        file: 2,
        start,
        end,
    }
}
fn named(name: &str, span: Span) -> Named {
    Named {
        name: name.into(),
        span,
    }
}
fn signature() -> Signature {
    Signature {
        module: ModuleId(0),
        item: named("choose", at(0, 6)),
        params: [
            ("cond", at(7, 11), Bool),
            ("a", at(13, 14), Int),
            ("b", at(16, 17), Int),
        ]
        .into_iter()
        .map(|(name, span, ty)| Param {
            item: named(name, span),
            ty,
            local: false,
        })
        .collect(),
        result: Int,
        effects: Effects::default(),
    }
}

// Fragment of a module where function 0 is id(Int) -> Int.
// return id(if cond { let a = a + b; a } else { a })
const ID: FnId = FnId(0);

#[test]
fn structured_shadowing() {
    let mut locals = hir::Locals::default();
    let mut bind = |name, span, ty, scope| {
        locals.bind(hir::Local {
            item: named(name, span),
            ty,
            scope: ScopeId(scope),
            local: false,
            affine: false,
            mutable: false,
        })
    };
    let cond = bind("cond", at(7, 11), Bool, 0);
    let a = bind("a", at(13, 14), Int, 0);
    let b = bind("b", at(16, 17), Int, 0);
    let shadow = bind("a", at(55, 56), Int, 1);
    assert_ne!(a, shadow);
    assert_eq!(
        locals.get(a).unwrap().item.name,
        locals.get(shadow).unwrap().item.name
    );
    let read = |i, id| Box::new(Expr::new(at(i, i + 1), Int, K::Read(id)));
    let sum = Expr::new(at(59, 64), Int, K::CheckedAdd(read(59, a), read(63, b)));
    let stmt = Statement {
        span: at(51, 65),
        kind: StatementKind::Let(
            Pattern {
                span: at(55, 56),
                ty: Int,
                kind: PatternKind::Bind(shadow),
            },
            sum,
        ),
    };
    let branch = Expr::new(
        at(42, 81),
        Int,
        K::If {
            condition: Box::new(Expr::new(at(45, 49), Bool, K::Read(cond))),
            then_: Box::new(Expr::new(
                at(50, 70),
                Int,
                K::Block(ScopeId(1), vec![stmt], read(66, shadow)),
            )),
            else_: read(78, a),
        },
    );
    let call = Expr::new(
        at(39, 82),
        Int,
        K::Call {
            target: Dispatch::Direct(ID),
            types: vec![],
            args: vec![branch],
            effects: Effects::default(),
        },
    );
    let f = hir::Function {
        lifted: None,
        captures: vec![],
        signature: signature(),
        type_params: vec![],
        row_params: vec![],
        obligations: vec![],
        scopes: vec![
            hir::Scope {
                span: at(0, 90),
                parent: None,
            },
            hir::Scope {
                span: at(50, 70),
                parent: Some(ScopeId(0)),
            },
        ],
        locals,
        params: vec![cond, a, b],
        requires: vec![],
        ensures: vec![],
        body: Expr::new(at(32, 82), IrTy::Never, K::Return(Box::new(call))),
    };
    let K::Return(call) = &f.body.kind else {
        panic!()
    };
    let K::Call {
        target: Dispatch::Direct(ID),
        args,
        ..
    } = &call.kind
    else {
        panic!()
    };
    let K::If { then_, else_, .. } = &args[0].kind else {
        panic!()
    };
    let K::Block(_, stmts, tail) = &then_.kind else {
        panic!()
    };
    let StatementKind::Let(_, init) = &stmts[0].kind else {
        panic!()
    };
    assert_eq!(init.span, at(59, 64));
    assert!(matches!(tail.kind,K::Read(id) if id==shadow));
    assert!(matches!(else_.kind,K::Read(id) if id==a));
}

#[test]
fn checked_add_stays_in_then_and_join_feeds_call() {
    let mut f = core::Function::new(signature());
    let entry = f.block(
        at(0, 90),
        [(at(7, 11), Bool), (at(13, 14), Int), (at(16, 17), Int)],
    );
    let yes = f.block(at(50, 70), []);
    let no = f.block(at(76, 81), []);
    let join = f.block(at(42, 81), [(at(42, 81), Int)]);
    let a = f.param(entry, 1);
    f.finish(
        entry,
        at(42, 81),
        Exit::Branch {
            condition: f.param(entry, 0),
            then_: Edge {
                target: yes,
                args: vec![],
            },
            else_: Edge {
                target: no,
                args: vec![],
            },
        },
    );
    let shadow = f.emit(yes, at(59, 64), Int, Op::CheckedAdd(a, f.param(entry, 2)));
    assert_ne!(a, shadow);
    for (block, value, span) in [(yes, shadow, at(66, 67)), (no, a, at(78, 79))] {
        f.finish(
            block,
            span,
            Exit::Jump(Edge {
                target: join,
                args: vec![value],
            }),
        );
    }
    let merged = f.param(join, 0);
    let result = f.emit(
        join,
        at(39, 82),
        Int,
        Op::Call {
            target: Callee::Direct(ID),
            args: vec![merged],
            effects: Effects::default(),
        },
    );
    f.finish(join, at(32, 82), Exit::Return(result));
    assert!(f.blocks.iter().all(|b| b.terminator.is_some()));
    assert!(f.blocks[entry.0].instructions.is_empty());
    assert!(f.blocks[no.0].instructions.is_empty());
    let add = &f.blocks[yes.0].instructions[0];
    assert_eq!(add.result.span, at(59, 64));
    assert_eq!(add.op.behavior(), Behavior::MayTrap(TrapClass::Semantic));
    for (block, value) in [(yes, shadow), (no, a)] {
        let Exit::Jump(edge) = &f.blocks[block.0].terminator.as_ref().unwrap().kind else {
            panic!()
        };
        assert_eq!(edge.target, join);
        assert_eq!(edge.args, [value]);
    }
    let call = &f.blocks[join.0].instructions[0];
    assert!(matches!(&call.op,Op::Call{target:Callee::Direct(ID),args,..} if args==&[merged]));
    assert_eq!(call.op.behavior(), Behavior::MayTrap(TrapClass::Semantic));
}

#[test]
fn portable_schema_guard() {
    // Cheap tripwire for accidental backend imports or physical instructions.
    assert!(!include_str!("../Cargo.toml").contains("shiki-cli"));
    for source in [
        include_str!("../src/ir/mod.rs"),
        include_str!("../src/ir/verify.rs"),
        include_str!("../src/ir/core.rs"),
        include_str!("../src/ir/hir.rs"),
    ] {
        for line in source
            .lines()
            .filter(|line| !line.trim_start().starts_with("//"))
        {
            for forbidden in [
                "shiki_cli",
                "*const",
                "*mut",
                "Pointer",
                "Ptr",
                "Offset",
                "offset",
                "Retain",
                "Release",
                "HashMap",
            ] {
                assert!(!line.contains(forbidden), "{line}");
            }
        }
    }
}

#[test]
fn exhaustive_switch_binds_payload_before_explicit_arguments() {
    // enum E { Some(Int), None }
    let span = at(0, 20);
    let ty = IrTy::Adt(AdtId(0), vec![]);
    let mut f = core::Function::new(Signature {
        params: vec![Param {
            item: named("e", span),
            ty: ty.clone(),
            local: false,
        }],
        ..signature()
    });
    let entry = f.block(span, [(span, ty)]);
    let some = f.block(span, [(span, Int), (span, Bool)]);
    let none = f.block(span, []);
    let flag = f.emit(entry, span, Bool, Op::Literal(Literal::Bool(true)));
    f.finish(
        entry,
        span,
        Exit::Switch {
            value: f.param(entry, 0),
            cases: vec![
                SwitchCase {
                    variant: VariantId(0),
                    edge: Edge {
                        target: some,
                        args: vec![flag],
                    },
                },
                SwitchCase {
                    variant: VariantId(1),
                    edge: Edge {
                        target: none,
                        args: vec![],
                    },
                },
            ],
            default: None,
        },
    );
    f.finish(some, span, Exit::Return(f.param(some, 0)));
    let zero = f.emit(none, span, Int, Op::Literal(Literal::Int(0)));
    f.finish(none, span, Exit::Return(zero));
    let Exit::Switch {
        cases,
        default: None,
        ..
    } = &f.blocks[entry.0].terminator.as_ref().unwrap().kind
    else {
        panic!()
    };
    let edge = &cases[0].edge;
    let dest = &f.blocks[edge.target.0];
    assert_eq!(edge.args, [flag]);
    assert_eq!(dest.params.len(), 1 + edge.args.len());
    assert_eq!(dest.params[0].ty, Int);
    assert!(dest.instructions.is_empty());
}
