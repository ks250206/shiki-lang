use shiki_interpreter::{
    ir::{
        self,
        core::{Callee, Edge, Exit, Function, Op},
        *,
    },
    native_abi::*,
};
use shiki_syntax::Span;
const S: Span = Span {
    file: 0,
    start: 0,
    end: 1,
};
const B: BlockId = BlockId(0);
fn name() -> Named {
    Named {
        name: "test".into(),
        span: S,
    }
}
fn array(t: IrTy) -> IrTy {
    IrTy::Array(Box::new(t))
}
fn heap() -> IrTy {
    array(IrTy::Int)
}
fn function(params: Vec<(IrTy, bool)>, result: IrTy) -> Function {
    let mut f = Function::new(Signature {
        module: ModuleId(0),
        item: name(),
        params: params
            .iter()
            .map(|(ty, local)| Param {
                item: name(),
                ty: ty.clone(),
                local: *local,
            })
            .collect(),
        result,
        effects: Effects::default(),
    });
    f.block(S, params.into_iter().map(|(t, _)| (S, t)));
    f
}
fn call(id: usize, args: Vec<ValueId>) -> Op {
    Op::Call {
        target: Callee::Direct(FnId(id)),
        args,
        effects: Effects::default(),
    }
}
fn planned(functions: Vec<Function>) -> Plan {
    let p = Program {
        source_file_count: 1,
        modules: vec![name()],
        traits: vec![name()],
        operations: vec![],
        adts: vec![],
        functions,
        groups: vec![],
    };
    let plan = shiki_interpreter::native_abi::lower(&ir::verify(&p).unwrap()).unwrap();
    verify_plan(&plan).unwrap();
    plan
}
fn check(functions: Vec<Function>) -> (Plan, Vec<Trace>) {
    let plan = planned(functions);
    let paths = verify_paths(&plan, FnId(0), 256).unwrap();
    assert!(
        paths
            .iter()
            .all(|t| t.allocations + t.retains == t.releases)
    );
    assert!(paths.iter().any(|t| t.trapped));
    (plan, paths)
}
#[test]
fn target_layout_and_capture_drops() {
    use PointerWidth::*;
    use Repr::*;
    assert_eq!(Bits32.header().offsets, [0, 4, 8, 12, 16, 20]);
    assert_eq!(Bits64.header().offsets, [0, 8, 12, 16, 24, 32]);
    assert_eq!(Bits32.value(Closure).size, 8);
    assert_eq!(Bits64.value(Dyn).size, 16);
    assert_eq!(Bits64.value(Unit).size, 0);
    assert_eq!(Bits32.value(Number(Scalar::I64)).align, 8);
    let frame = Bits64
        .payload(&[String, Number(Scalar::U8), Closure])
        .unwrap();
    assert_eq!(frame.layout.offsets, [0, 8, 16]);
    assert_eq!(
        frame.drops.iter().map(|d| d.offset).collect::<Vec<_>>(),
        [16, 0]
    );
    for view in [Slice, StrView] {
        assert_eq!(Bits64.value(view).size, 24);
        assert_eq!(Bits32.value(view).size, 12);
        assert_eq!(Bits64.payload(&[view]).unwrap().drops[0].repr, view);
        assert_eq!(view.mode(true), PassMode::Borrow);
        assert_eq!(view.mode(false), PassMode::Own);
    }
    assert_eq!(SYMBOLS[0].name, "shiki_rt_version");
    assert_eq!(VERSION, shiki_interpreter::ABI_VERSION);
}
#[test]
fn shared_across_branches_and_join() {
    let pair = array(heap());
    let mut main = function(vec![(IrTy::Bool, false)], pair.clone());
    let x = main.emit(B, S, heap(), Op::Array(vec![]));
    let left = main.block(S, []);
    let right = main.block(S, []);
    let join = main.block(S, [(S, pair.clone())]);
    let edge = |target, args| Edge { target, args };
    main.finish(
        B,
        S,
        Exit::Branch {
            condition: main.param(B, 0),
            then_: edge(left, vec![]),
            else_: edge(right, vec![]),
        },
    );
    for (b, args) in [(left, vec![x]), (right, vec![x, x])] {
        let y = main.emit(b, S, pair.clone(), call(args.len(), args));
        main.finish(b, S, Exit::Jump(edge(join, vec![y])));
    }
    main.finish(join, S, Exit::Return(main.param(join, 0)));
    let pack = |n| {
        let mut f = function(vec![(heap(), false); n], pair.clone());
        let y = f.emit(
            B,
            S,
            pair.clone(),
            Op::Array((0..n).map(|i| f.param(B, i)).collect()),
        );
        f.finish(B, S, Exit::Return(y));
        f
    };
    let (mut p, paths) = check(vec![main, pack(1), pack(2)]);
    let mut counts: Vec<_> = paths
        .iter()
        .filter(|t| !t.trapped)
        .map(|t| t.retains)
        .collect();
    counts.sort();
    assert_eq!(counts, [0, 1]);
    let args = &mut p.functions[0].blocks[right.0].steps[0].args;
    assert_eq!(*args, [Action::Retain(x), Action::Move(x)]);
    args[0] = Action::Move(x);
    assert!(verify_plan(&p).is_err());
    assert!(verify_paths(&p, FnId(0), 256).is_err());
}
#[test]
fn argument_failure_skips_later_allocation() {
    let mut f = function(vec![], heap());
    let a = f.emit(B, S, heap(), Op::Array(vec![]));
    let max = f.emit(B, S, IrTy::Int, Op::Literal(Literal::Int(i64::MAX)));
    let add = f.emit(B, S, IrTy::Int, Op::CheckedAdd(max, max));
    let b = f.emit(B, S, heap(), Op::Array(vec![]));
    let y = f.emit(B, S, heap(), call(1, vec![a, add, b]));
    f.finish(B, S, Exit::Return(y));
    let mut g = function(
        vec![(heap(), false), (IrTy::Int, false), (heap(), false)],
        heap(),
    );
    g.finish(B, S, Exit::Return(g.param(B, 0)));
    let (_, paths) = check(vec![f, g]);
    let fail = paths
        .iter()
        .find(|t| t.executed.last() == Some(&(FnId(0), add)))
        .unwrap();
    assert!(fail.trapped);
    assert_eq!(fail.allocations, 1);
    assert_eq!(fail.dropped, [(FnId(0), a)]);
    assert!(!fail.executed.contains(&(FnId(0), b)));
}
#[test]
fn nested_call_returns_or_fails_with_borrow_and_move() {
    for local in [true, false] {
        let mut f = function(vec![], heap());
        let x = f.emit(B, S, heap(), Op::Array(vec![]));
        let y = f.emit(B, S, heap(), call(1, vec![x]));
        let z = f.emit(B, S, heap(), call(2, vec![x, y]));
        f.finish(B, S, Exit::Return(z));
        let mut g = function(vec![(heap(), local)], heap());
        let v = g.param(B, 0);
        let n = g.emit(B, S, IrTy::Int, Op::Literal(Literal::Int(1)));
        let add = g.emit(B, S, IrTy::Int, Op::CheckedAdd(n, n));
        g.finish(B, S, Exit::Return(v));
        let mut h = function(vec![(heap(), false); 2], heap());
        h.finish(B, S, Exit::Return(h.param(B, 0)));
        let (p, paths) = check(vec![f, g, h]);
        let failed = paths
            .iter()
            .find(|t| t.executed.last() == Some(&(FnId(1), add)))
            .unwrap();
        let mut expected = vec![(FnId(0), x)];
        if !local {
            expected.insert(0, (FnId(1), v))
        }
        assert_eq!(failed.dropped, expected);
        assert_eq!(
            p.functions[1].blocks[0].exits[0].args,
            [if local {
                Action::Retain(v)
            } else {
                Action::Move(v)
            }]
        );
        assert!(paths.iter().any(|t| !t.trapped && t.retains == 1));
    }
}

#[test]
fn c_boundary_elides_unit_and_borrows_environment() {
    use Scalar::*;
    let target = if usize::BITS == 64 {
        PointerWidth::Bits64
    } else {
        PointerWidth::Bits32
    };
    assert_eq!(target.header().size, std::mem::size_of::<Header>() as u64);
    assert_eq!(
        target.header().offsets[5],
        std::mem::offset_of!(Header, descriptor) as u64
    );
    let c = target
        .call(
            &[Repr::Unit, Repr::Number(I64), Repr::Slice],
            Repr::Closure,
            true,
        )
        .unwrap();
    assert_eq!(c.args, [Ptr, Ptr, I64, Ptr, Ptr, Ptr, Ptr]);
    assert_eq!(c.output, Some(target.value(Repr::Closure)));
    assert_eq!(target.call(&[], Repr::Unit, false).unwrap().args, [Ptr]);
    assert_eq!(
        target.call(&[], Repr::Slice, false).unwrap().output,
        Some(target.value(Repr::Slice))
    );
    let small = [U8, I8, U16, I16].map(Repr::Number);
    let layout = target.call(&small, small[0], false).unwrap();
    assert_eq!(layout.args, [Ptr, U32, I32, U32, I32, Ptr]);
    assert_eq!(layout.output.unwrap().size, 1);
}

#[test]
fn sibling_borrow_pins_the_owner_in_either_argument_order() {
    for first_local in [true, false] {
        let mut f = function(vec![], heap());
        let x = f.emit(B, S, heap(), Op::Array(vec![]));
        let result = f.emit(B, S, heap(), call(1, vec![x, x]));
        f.finish(B, S, Exit::Return(result));
        let mut g = function(vec![(heap(), first_local), (heap(), !first_local)], heap());
        g.finish(B, S, Exit::Return(g.param(B, usize::from(!first_local))));
        let (plan, paths) = check(vec![f, g]);
        let step = &plan.functions[0].blocks[0].steps[1];
        assert!(step.args.contains(&Action::Retain(x)));
        assert_eq!(step.failure, [Action::Release(x)]);
        assert!(paths.iter().any(|t| !t.trapped && t.retains == 2));
    }
}

#[test]
fn loop_carries_owner_and_checks_early_failure() {
    let mut f = function(
        vec![(heap(), false), (IrTy::Bool, false), (IrTy::Int, false)],
        heap(),
    );
    let body = f.block(S, [(S, heap())]);
    let done = f.block(S, [(S, heap())]);
    let x = f.param(body, 0);
    f.finish(
        B,
        S,
        Exit::Jump(Edge {
            target: body,
            args: vec![f.param(B, 0)],
        }),
    );
    let n = f.emit(body, S, IrTy::Int, Op::Literal(Literal::Int(0)));
    f.emit(body, S, IrTy::Int, Op::CheckedDiv(n, f.param(B, 2)));
    f.finish(
        body,
        S,
        Exit::Branch {
            condition: f.param(B, 1),
            then_: Edge {
                target: body,
                args: vec![x],
            },
            else_: Edge {
                target: done,
                args: vec![x],
            },
        },
    );
    f.finish(done, S, Exit::Return(f.param(done, 0)));
    let mut p = planned(vec![f]);
    let failure = &mut p.functions[0].blocks[body.0].steps[1].failure;
    assert_eq!(*failure, [Action::Release(x)]);
    failure.clear();
    assert!(verify_plan(&p).is_err());
    p.functions[0].blocks[body.0].steps[1]
        .failure
        .push(Action::Release(x));
    p.functions[0].blocks[body.0].exits[0]
        .cleanup
        .push(Action::Release(x));
    assert!(verify_plan(&p).is_err());
}

#[test]
fn recursive_calls_use_only_the_signature() {
    let mut f = function(vec![(heap(), false), (IrTy::Bool, false)], heap());
    let x = f.param(B, 0);
    let stop = f.param(B, 1);
    let base = f.block(S, []);
    let recurse = f.block(S, []);
    f.finish(
        B,
        S,
        Exit::Branch {
            condition: stop,
            then_: Edge {
                target: base,
                args: vec![],
            },
            else_: Edge {
                target: recurse,
                args: vec![],
            },
        },
    );
    f.finish(base, S, Exit::Return(x));
    let yes = f.emit(recurse, S, IrTy::Bool, Op::Literal(Literal::Bool(true)));
    f.emit(recurse, S, heap(), call(0, vec![x, yes]));
    let r = f.emit(recurse, S, heap(), call(0, vec![x, yes]));
    f.finish(recurse, S, Exit::Return(r));
    let mut p = planned(vec![f]);
    let step = &mut p.functions[0].blocks[recurse.0].steps[1];
    assert_eq!(step.args, [Action::Retain(x)]);
    step.args[0] = Action::Move(x);
    step.failure.clear();
    assert!(verify_plan(&p).is_err());
}

#[test]
fn indirect_self_application_pins_c_even_at_last_use() {
    let ty = IrTy::Dyn(TraitId(0), vec![]);
    let mut f = function(vec![(ty.clone(), false)], heap());
    let c = f.param(B, 0);
    let r = f.emit(
        B,
        S,
        heap(),
        Op::Call {
            target: Callee::Dyn {
                receiver: c,
                method: FnId(1),
            },
            args: vec![],
            effects: Effects::default(),
        },
    );
    f.finish(B, S, Exit::Return(r));
    let mut method = Function::new(Signature {
        module: ModuleId(0),
        item: name(),
        params: vec![Param {
            item: name(),
            ty,
            local: false,
        }],
        result: heap(),
        effects: Effects::default(),
    });
    method.declaration = Some((TraitId(0), 0));
    let mut p = planned(vec![f, method]);
    // A dynamic Own receiver produces exactly the erased operands of c(c).
    // Core has no recursive function types, so exercise that closure at ABI level.
    for closure in [false, true] {
        if closure {
            p.functions[0].values.insert(c, Repr::Closure);
            p.functions[0].blocks[0].steps[0].kind = Kind::Closure;
        }
        elide_rc(&mut p);
        verify_plan(&p).unwrap();
        verify_paths(&p, FnId(0), 32).unwrap();
        let step = &mut p.functions[0].blocks[0].steps[0];
        assert_eq!(step.args, [Action::Borrow(c), Action::Retain(c)]);
        assert_eq!(step.failure, [Action::Release(c)]);
        step.args[1] = Action::Move(c);
        step.failure.clear();
        p.functions[0].blocks[0].exits[0].cleanup.clear();
        assert!(verify_plan(&p).is_err());
        let block = &mut p.functions[0].blocks[0];
        block.steps[0].args[1] = Action::Retain(c);
        block.steps[0].failure.push(Action::Release(c));
        block.exits[0].cleanup.push(Action::Release(c));
    }
}

#[test]
fn closure_owns_arguments_and_adapters_drop_local_parameters() {
    use PassMode::*;
    let ty = IrTy::Function(vec![heap()], Box::new(heap()), Effects::default());
    let mut f = function(vec![(ty, false), (heap(), false)], heap());
    let (c, x) = (f.param(B, 0), f.param(B, 1));
    let r = f.emit(
        B,
        S,
        heap(),
        Op::Call {
            target: Callee::Closure(c),
            args: vec![x],
            effects: Effects::default(),
        },
    );
    f.finish(B, S, Exit::Return(r));
    let p = planned(vec![f]);
    assert_eq!(
        p.functions[0].blocks[0].steps[0].args,
        [Action::Borrow(c), Action::Move(x)]
    );
    assert_eq!(
        adapter_releases(&[Own, Immediate, Own], &[Borrow, Immediate, Borrow]),
        Some(vec![2, 0])
    );
    assert_eq!(adapter_releases(&[Borrow], &[Own]), None);
}

#[test]
fn checked_view_and_index_own_their_results() {
    let mut f = function(vec![(array(heap()), false), (IrTy::Int, false)], heap());
    let a = f.param(B, 0);
    let n = f.emit(B, S, IrTy::Int, Op::Literal(Literal::Int(0)));
    let view = f.emit(
        B,
        S,
        IrTy::Slice(Box::new(heap())),
        Op::View {
            source: a,
            start: n,
            end: f.param(B, 1),
        },
    );
    let item = f.emit(B, S, heap(), Op::Index(view, n));
    f.finish(B, S, Exit::Return(item));
    let p = planned(vec![f]);
    let b = &p.functions[0].blocks[0];
    assert_eq!(b.steps[1].args, [Action::Borrow(a)]);
    assert_eq!(b.steps[2].args, [Action::Borrow(view)]);
    assert_eq!(
        b.steps[2].failure,
        [Action::Release(view), Action::Release(a)]
    );
    assert_eq!(b.exits[0].args, [Action::Move(item)]);
}

#[test]
fn chained_diamonds_verify_without_enumerating_paths() {
    let mut f = function(vec![(heap(), false), (IrTy::Bool, false)], heap());
    let mut head = B;
    for _ in 0..64 {
        let left = f.block(S, []);
        let right = f.block(S, []);
        let join = f.block(S, []);
        let edge = |target| Edge {
            target,
            args: vec![],
        };
        f.finish(
            head,
            S,
            Exit::Branch {
                condition: f.param(B, 1),
                then_: edge(left),
                else_: edge(right),
            },
        );
        for arm in [left, right] {
            f.finish(arm, S, Exit::Jump(edge(join)));
        }
        head = join;
    }
    f.finish(head, S, Exit::Return(f.param(B, 0)));
    planned(vec![f]);
}

#[test]
fn repeated_edge_source_cannot_use_a_source_wide_move_mask() {
    let mut f = function(vec![(heap(), false)], heap());
    let x = f.param(B, 0);
    let join = f.block(S, [(S, heap()), (S, heap())]);
    f.finish(
        B,
        S,
        Exit::Jump(Edge {
            target: join,
            args: vec![x, x],
        }),
    );
    f.finish(join, S, Exit::Return(f.param(join, 1)));
    let mut p = planned(vec![f]);
    verify_paths(&p, FnId(0), 32).unwrap();
    let edge = &mut p.functions[0].blocks[0].exits[0];
    assert_eq!(edge.args, [Action::Retain(x), Action::Retain(x)]);
    assert_eq!(edge.cleanup, [Action::Release(x)]);
    edge.args[1] = Action::Move(x);
    edge.cleanup.clear();
    assert_eq!(verify_plan(&p), Err("repeated edge move"));
}
