//! Differential tests and reproducible measurements for ADR 0284.
use shiki_interpreter::{
    check,
    ir::{
        self,
        core::{Callee, Edge, Exit, Op},
        opt::{OptConfig, OptPass, optimize_program},
        *,
    },
};
use shiki_syntax::{Span, parse};

const LOOP: &str = include_str!("escape/loop.shiki");

fn lower(src: &str, enabled: bool) -> Program<core::Function> {
    lower_with(src, OptConfig::all().set(OptPass::EscapeAnalysis, enabled))
}

fn lower_with(src: &str, config: OptConfig) -> Program<core::Function> {
    let ast = parse(src).unwrap();
    let checked = check(&ast).unwrap();
    let raw = lower_checked_to_core(&checked).unwrap();
    optimize_program(&raw, &config).unwrap().0
}

fn median(mut run: impl FnMut()) -> std::time::Duration {
    run();
    let mut times = [std::time::Duration::ZERO; 11];
    for t in &mut times {
        let start = std::time::Instant::now();
        run();
        *t = start.elapsed();
    }
    times.sort();
    times[5]
}

#[test]
fn loop_allocations() {
    for enabled in [false, true] {
        let p = lower(LOOP, enabled);
        let metrics = opt::IrMetrics::collect(&p);
        assert_eq!(metrics.resource_alloc_ops, if enabled { 0 } else { 2 });
        let verified = verify(&p).unwrap();
        let vm = ir::compile(&verified).unwrap();
        let main = vm.function("main").unwrap();
        let elapsed = median(|| {
            vm.call(main, &[]).unwrap();
        });
        eprintln!("escape={enabled} {metrics:?} VM {elapsed:?}");
        #[cfg(not(target_family = "wasm"))]
        {
            use shiki_interpreter::native_codegen::jit;
            let jit = jit::compile_verified(&verified).unwrap();
            let mut counts = jit::Counts::default();
            let elapsed = median(|| {
                jit.call_counted(main, None, &mut counts).unwrap();
            });
            eprintln!("JIT {elapsed:?} {} bytes", jit.code_bytes());
            assert_eq!(counts.alloc_count, usize::from(!enabled));
            assert_eq!(counts.free_count, counts.alloc_count);
        }
    }
}

#[test]
fn escaping_values_survive() {
    for (prefix, body) in [
        (
            "fn make_adder(a: Int) -> fn(Int) -> Int { fn(x: Int) { x + a } }",
            "let g = make_adder(2); g(40)",
        ),
        (
            "fn keep(f: fn(Int) -> Int) -> fn(Int) -> Int { f }",
            "let a = 2; let g = keep(fn(x: Int) { x + a }); g(40)",
        ),
        (
            "",
            "let a = 2; let fs = [fn(x: Int) { x + a }]; let g = fs[0]; g(40)",
        ),
        (
            "",
            "let a = 2; let f = fn(x: Int) { x + a }; let g = fn(x: Int) { f(x) }; g(40)",
        ),
        (
            "fn choose(b: Bool) -> Int { let a = 2; let g = if b { fn(x: Int) { x + a } } else { fn(x: Int) { x - a } }; g(40) }",
            "choose(true)",
        ),
    ] {
        let src = format!("{prefix}\nfn answer() -> Int {{ {body} }}");
        for enabled in [false, true] {
            // `inline` (ADR 0281) would expand `keep` and make its argument
            // local; keep the call so the closure really escapes.
            let config = OptConfig::all()
                .set(OptPass::EscapeAnalysis, enabled)
                .disable(OptPass::Inline);
            let p = lower_with(&src, config);
            assert!(opt::IrMetrics::collect(&p).resource_alloc_ops >= 2);
            let verified = verify(&p).unwrap();
            // VM element registers cannot store function handles (ADR 0267),
            // but `bounds-check-elim` (ADR 0282) forwards the literal element
            // of `fs[0]`, so the closure itself (and its environment) remain.
            let vm = ir::compile(&verified).unwrap();
            assert_eq!(
                vm.call(vm.function("answer").unwrap(), &[]).unwrap(),
                Literal::Int(42)
            );
            #[cfg(not(target_family = "wasm"))]
            {
                use shiki_interpreter::native_codegen::jit;
                let jit = jit::compile_verified(&verified).unwrap();
                let mut counts = jit::Counts::default();
                assert_eq!(
                    jit.call_counted(jit.function("answer").unwrap(), None, &mut counts)
                        .unwrap(),
                    Literal::Int(42)
                );
                assert!(counts.alloc_count > 0);
                assert_eq!(counts.alloc_count, counts.free_count);
            }
        }
    }
}

#[test]
fn diagnostics_and_cleanup() {
    for (src, code, stdout) in [
        (include_str!("escape/trap.shiki"), "SHK-R002", "2\n1\n"),
        (include_str!("escape/unwind.shiki"), "SHK-R002", "5\n10\n"),
        (
            "fn spin() { let f = fn() { spin() }; f() } fn main() { spin() }",
            "SHK-R005",
            "",
        ),
    ] {
        let ast = parse(src).unwrap();
        let checked = check(&ast).unwrap();
        let mut expected = Vec::new();
        let d = checked.run(&mut expected).unwrap_err();
        assert_eq!(d.code, code);
        assert_eq!(expected, stdout.as_bytes());
        for enabled in [false, true] {
            let p = lower(src, enabled);
            assert_eq!(
                opt::IrMetrics::collect(&p).resource_alloc_ops,
                if enabled { 0 } else { 2 }
            );
            let verified = verify(&p).unwrap();
            let vm = ir::compile(&verified).unwrap();
            let mut out = String::new();
            let err = vm
                .call_with(vm.function("main").unwrap(), &[], &mut |_, s| {
                    out.push_str(s);
                    Ok(())
                })
                .unwrap_err();
            assert_eq!(expected, out.as_bytes());
            assert_eq!(
                (d.code, d.span, &d.message),
                (err.code, err.span, &err.message)
            );
            assert_eq!(d.backtrace, err.backtrace);
            #[cfg(not(target_family = "wasm"))]
            {
                use shiki_interpreter::native_codegen::jit;
                let jit = jit::compile_verified(&verified).unwrap();
                let mut counts = jit::Counts::default();
                let mut jit_out = Vec::new();
                let jit_err = jit
                    .call_with_output(
                        jit.function("main").unwrap(),
                        None,
                        &mut counts,
                        Some(&mut jit_out),
                    )
                    .unwrap_err();
                assert_eq!(expected, jit_out);
                assert_eq!(
                    (d.code, d.span, &d.message),
                    (jit_err.code, jit_err.span, &jit_err.message)
                );
                assert_eq!(d.backtrace, jit_err.backtrace);
                assert_eq!(counts.alloc_count, counts.free_count);
                if enabled {
                    assert_eq!((counts.alloc_count, counts.free_count), (0, 0));
                } else {
                    assert!(counts.alloc_count > 0);
                }
            }
        }
        #[cfg(not(target_family = "wasm"))]
        {
            use shiki_interpreter::native_codegen::jit;
            let jit = jit::compile(&checked).unwrap();
            let mut counts = jit::Counts::default();
            let mut jit_out = Vec::new();
            let jit_err = jit
                .call_with_output(
                    jit.function("main").unwrap(),
                    None,
                    &mut counts,
                    Some(&mut jit_out),
                )
                .unwrap_err();
            assert_eq!(expected, jit_out);
            assert_eq!(
                (d.code, d.span, &d.message),
                (jit_err.code, jit_err.span, &jit_err.message)
            );
            assert_eq!(d.backtrace, jit_err.backtrace);
            assert_eq!((counts.alloc_count, counts.free_count), (0, 0));
        }
    }
}

fn named(name: &str, span: Span) -> Named {
    Named {
        name: name.into(),
        span,
    }
}

fn signature(name: &str, params: &[(&str, IrTy)], result: IrTy) -> Signature {
    let span = Span::default();
    Signature {
        module: ModuleId(0),
        item: named(name, span),
        params: params
            .iter()
            .map(|(n, ty)| Param {
                item: named(n, span),
                ty: ty.clone(),
                local: false,
            })
            .collect(),
        result,
        effects: Effects::default(),
    }
}

fn make_adder_lambda(id: FnId) -> core::Function {
    let span = Span::default();
    let env_ty = IrTy::Environment(id);
    let mut f = core::Function::new(signature(
        "<closure>",
        &[("$env", env_ty.clone()), ("x", IrTy::Int)],
        IrTy::Int,
    ));
    f.lifted = Some(core::LiftedKind::Lambda);
    f.captures = vec![IrTy::Int];
    let entry = f.block(span, [(span, env_ty), (span, IrTy::Int)]);
    let env = f.param(entry, 0);
    let x = f.param(entry, 1);
    let cap = f.emit(entry, span, IrTy::Int, Op::Capture(env, FieldId(0)));
    let sum = f.emit(entry, span, IrTy::Int, Op::CheckedAdd(x, cap));
    f.finish(entry, span, Exit::Return(sum));
    f
}

#[test]
fn unreachable_environment_does_not_violate_dominance_without_dce() {
    let span = Span::default();
    let fn_ty = IrTy::Function(vec![IrTy::Int], Box::new(IrTy::Int), Effects::default());
    let dead_lambda_id = FnId(0);
    let unwind_lambda_id = FnId(1);
    let dead_lambda = make_adder_lambda(dead_lambda_id);
    let unwind_lambda = make_adder_lambda(unwind_lambda_id);

    let mut caller = core::Function::new(signature("caller", &[], IrTy::Int));
    let b0 = caller.block(span, []);
    let b_cleanup = caller.block(span, []);
    let b1 = caller.block(span, []);
    let b2 = caller.block(span, []);
    caller.set_unwind(b0, Some(b_cleanup));

    // Entry block `b0`: returns 42, protected by `b_cleanup` via `b0.unwind`.
    let ans = caller.emit(b0, span, IrTy::Int, Op::Literal(Literal::Int(42)));
    caller.finish(b0, span, Exit::Return(ans));

    // Cleanup handler `b_cleanup` (reachable only along `b0.unwind`): its local
    // closure environment must still be recognized as reachable and promoted.
    let u_cap = caller.emit(b_cleanup, span, IrTy::Int, Op::Literal(Literal::Int(5)));
    let u_env = caller.emit(
        b_cleanup,
        span,
        IrTy::Environment(unwind_lambda_id),
        Op::Environment(unwind_lambda_id, vec![u_cap]),
    );
    let u_clos = caller.emit(
        b_cleanup,
        span,
        fn_ty.clone(),
        Op::Closure(unwind_lambda_id, u_env),
    );
    let u_arg = caller.emit(b_cleanup, span, IrTy::Int, Op::Literal(Literal::Int(37)));
    let _u_call = caller.emit(
        b_cleanup,
        span,
        IrTy::Int,
        Op::Call {
            target: Callee::Closure(u_clos),
            args: vec![u_arg],
            effects: Effects::default(),
        },
    );
    caller.finish(b_cleanup, span, Exit::Resume);

    // Unreachable cycle `b1 -> b2`: `b1` calls `clos` (defined in `b2`) BEFORE
    // defining `cap` and `env` later in `b1`. Pre-pass `ir::verify` accepts
    // cross-block uses in unreachable blocks, whereas rewriting the `Call` in
    // `b1` to read `cap` directly would violate same-block dominance.
    let arg = caller.emit(b1, span, IrTy::Int, Op::Literal(Literal::Int(40)));
    let future_clos = ValueId(10);
    let res = caller.emit(
        b1,
        span,
        IrTy::Int,
        Op::Call {
            target: Callee::Closure(future_clos),
            args: vec![arg],
            effects: Effects::default(),
        },
    );
    let cap = caller.emit(b1, span, IrTy::Int, Op::Literal(Literal::Int(2)));
    let env = caller.emit(
        b1,
        span,
        IrTy::Environment(dead_lambda_id),
        Op::Environment(dead_lambda_id, vec![cap]),
    );
    caller.finish(
        b1,
        span,
        Exit::Jump(Edge {
            target: b2,
            args: vec![],
        }),
    );

    let clos = caller.emit(b2, span, fn_ty, Op::Closure(dead_lambda_id, env));
    assert_eq!(clos, future_clos);
    caller.finish(b2, span, Exit::Return(res));

    let prog = Program {
        source_file_count: 1,
        modules: vec![named("main", span)],
        traits: vec![],
        operations: vec![],
        adts: vec![],
        functions: vec![dead_lambda, unwind_lambda, caller],
        groups: vec![],
    };
    verify(&prog).unwrap();

    for cfg in [
        OptConfig::none().set(OptPass::EscapeAnalysis, true),
        OptConfig::from_disable_list("unreachable-blocks").unwrap(),
        OptConfig::default(),
    ] {
        let (opt_prog, _report) = optimize_program(&prog, &cfg).unwrap();
        let verified = verify(&opt_prog).unwrap();
        assert_eq!(
            opt_prog.functions[dead_lambda_id.0].lifted,
            Some(core::LiftedKind::Lambda),
            "unreachable environment target must stay unpromoted under {cfg:?}"
        );
        assert_eq!(
            opt_prog.functions[unwind_lambda_id.0].lifted, None,
            "unwind-reachable environment target must be promoted under {cfg:?}"
        );
        let vm = ir::compile(&verified).unwrap();
        assert_eq!(
            vm.call(vm.function("caller").unwrap(), &[]).unwrap(),
            Literal::Int(42)
        );
    }
}

#[test]
fn instance_types_referencing_environment_prevent_promotion() {
    let span = Span::default();
    let fn_ty = IrTy::Function(vec![IrTy::Int], Box::new(IrTy::Int), Effects::default());
    let lambda_id = FnId(0);

    for instance_ty in [
        IrTy::Environment(lambda_id),
        IrTy::Array(Box::new(IrTy::Environment(lambda_id))),
    ] {
        let lambda = make_adder_lambda(lambda_id);

        let mut spec = core::Function::new(signature("spec", &[], IrTy::Int));
        spec.instance = Some(core::Instance {
            source: FnId(0),
            types: vec![instance_ty],
        });
        let sb = spec.block(span, []);
        let zero = spec.emit(sb, span, IrTy::Int, Op::Literal(Literal::Int(0)));
        spec.finish(sb, span, Exit::Return(zero));

        let mut caller = core::Function::new(signature("caller", &[], IrTy::Int));
        let cb = caller.block(span, []);
        let cap = caller.emit(cb, span, IrTy::Int, Op::Literal(Literal::Int(2)));
        let env = caller.emit(
            cb,
            span,
            IrTy::Environment(lambda_id),
            Op::Environment(lambda_id, vec![cap]),
        );
        let clos = caller.emit(cb, span, fn_ty.clone(), Op::Closure(lambda_id, env));
        let arg = caller.emit(cb, span, IrTy::Int, Op::Literal(Literal::Int(40)));
        let res = caller.emit(
            cb,
            span,
            IrTy::Int,
            Op::Call {
                target: Callee::Closure(clos),
                args: vec![arg],
                effects: Effects::default(),
            },
        );
        caller.finish(cb, span, Exit::Return(res));

        let prog = Program {
            source_file_count: 1,
            modules: vec![named("main", span)],
            traits: vec![],
            operations: vec![],
            adts: vec![],
            functions: vec![lambda, spec, caller],
            groups: vec![],
        };
        verify(&prog).unwrap();

        for cfg in [
            OptConfig::none().set(OptPass::EscapeAnalysis, true),
            OptConfig::default(),
        ] {
            let (opt_prog, _report) = optimize_program(&prog, &cfg).unwrap();
            let verified = verify(&opt_prog).unwrap();
            assert_eq!(
                opt_prog.functions[lambda_id.0].lifted,
                Some(core::LiftedKind::Lambda)
            );
            let vm = ir::compile(&verified).unwrap();
            assert_eq!(
                vm.call(vm.function("caller").unwrap(), &[]).unwrap(),
                Literal::Int(42)
            );
            #[cfg(not(target_family = "wasm"))]
            {
                use shiki_interpreter::native_codegen::jit;
                let jit = jit::compile_verified(&verified).unwrap();
                let mut counts = jit::Counts::default();
                assert_eq!(
                    jit.call_counted(jit.function("caller").unwrap(), None, &mut counts)
                        .unwrap(),
                    Literal::Int(42)
                );
                assert_eq!((counts.alloc_count, counts.free_count), (1, 1));
            }
        }
    }
}

#[test]
#[cfg(not(target_family = "wasm"))]
fn escaping_chain_keeps_each_backend_limit() {
    use shiki_interpreter::native_codegen::jit;
    for enabled in [false, true] {
        let p = lower(include_str!("escape/deep.shiki"), enabled);
        let verified = verify(&p).unwrap();
        let vm = ir::compile(&verified).unwrap();
        let main = vm.function("main").unwrap();
        let d = vm.call(main, &[]).unwrap_err();
        assert_eq!(
            (d.code, d.message.as_str()),
            ("SHK-R005", "closure environment limit exceeded")
        );
        let jit = jit::compile_verified(&verified).unwrap();
        let mut counts = jit::Counts::default();
        let err = jit.call_counted(main, None, &mut counts).unwrap_err();
        assert_eq!(
            (err.code, err.message.as_str()),
            ("SHK-R005", "value depth limit exceeded")
        );
        assert_eq!(counts.alloc_count, shiki_interpreter::VALUE_DEPTH_LIMIT);
        assert_eq!(counts.alloc_count, counts.free_count);
    }
}

// Count constructors separately from reads. Constant folding alone can
// replace a literal field without removing its native depth check.
fn aggregate_counts(src: &str, config: OptConfig) -> (usize, usize, usize) {
    let ast = parse(src).unwrap();
    let checked = check(&ast).unwrap();
    let mut p = lower_checked_to_core(&checked).unwrap();
    opt::verify_aot_counted(&mut p, &config).unwrap();
    let mut counts = (0, 0, 0);
    for b in p.functions.iter().flat_map(|f| &f.blocks) {
        for i in &b.instructions {
            match i.op {
                Op::Record(_) | Op::Variant(..) => counts.0 += 1,
                Op::Field(..) | Op::IsVariant(..) => counts.1 += 1,
                _ => {}
            }
        }
        if matches!(b.terminator.as_ref().unwrap().kind, Exit::Switch { .. }) {
            counts.2 += 1;
        }
    }
    counts
}

#[test]
fn scalar_replacement_in_verified_aot() {
    let only = OptConfig::none().enable(OptPass::EscapeAnalysis);
    let off = OptConfig::none();
    let deep = "enum L { Nil, Cons(L) } fn f(l: L) -> Int { let p = (42, l); p.0 }";
    // Even after the literal read folds, the sibling can force SHK-R005.
    assert_eq!(aggregate_counts(deep, OptConfig::all()), (1, 0, 0));
    let generic = lower(deep, true);
    assert_eq!(opt::IrMetrics::collect(&generic).resource_alloc_ops, 1);
    let lit = "fn f() -> Int { let p = (1, 2); p.1 }";
    assert_eq!(
        aggregate_counts(lit, OptConfig::all().disable(OptPass::EscapeAnalysis)),
        (1, 0, 0)
    );
    assert_eq!(aggregate_counts(lit, OptConfig::all()), (0, 0, 0));
    for (src, before) in [
        (
            "struct P { a: Int, b: Int } fn f(x: Int) -> Int { let p = P { b: x, a: x+1 }; p.b + p.a }",
            (1, 2, 0),
        ),
        (
            "fn f(x: Int) -> Int { let p = (x, x); p.0 + p.1 }",
            (1, 2, 0),
        ),
        (
            "fn f(x: Int) -> Int { let p = if x > 0 { (x, 1) } else { (2, x) }; p.0 - p.1 }",
            (2, 2, 0),
        ),
        (
            "enum E { A(Int), B } fn f(x: Int) -> Int { let e = if x > 0 { E.A(x) } else { E.A(3) }; match e { E.A(n) => n, E.B => 0 } }",
            (2, 0, 1),
        ),
        (
            "enum E { A(Int), B } fn f(x: Int) -> Int { let e = if x > 0 { E.A(x) } else { E.B }; match e { E.A(n) => n, E.B => 0 } }",
            (2, 0, 1),
        ),
        (
            "fn f(s: String) -> String { let p = (s, s); p.0 + p.1 }",
            (1, 2, 0),
        ),
    ] {
        assert_eq!(aggregate_counts(src, off), before, "{src}");
        assert_eq!(aggregate_counts(src, only), (0, 0, 0), "{src}");
    }
}

#[test]
fn whole_values_and_unproven_depth_stay_materialized() {
    let only = OptConfig::none().enable(OptPass::EscapeAnalysis);
    for src in [
        "fn f(x: Int) -> (Int, Int) { (x, x) }",
        "fn g(p: (Int, Int)) -> Int { p.0 } fn f(x: Int) -> Int { let p = (x, x); p.1 + g(p) }",
        "fn f(x: Int) -> Array[(Int, Int)] { [(x, x)] }",
        "trait Tag { fn tag(self: Self) -> Int } struct P { a: Int } impl Tag for P { fn tag(self: Self) -> Int { self.a } } fn f(x: Int) -> Int { let t: dyn Tag = P { a: x }; t.tag() }",
        "fn f(x: Int) -> fn(Int) -> Int { let p = (x, x); fn(n: Int) { p.0 + n } }",
        "fn f(x: Int, q: (Int, Int)) -> Int { let p = if x > 0 { (x, 1) } else { q }; p.0 }",
        "struct P { a: Int } fn f(x: Int, q: P) -> Int { let p = if x > 0 { P { a: x } } else { q }; p.a }",
        "struct P { a: Int } fn f(x: Int) -> P { let mut p = P { a: 0 }; for _ in 0..<x { p = P { a: p.a + 1 } }; p }",
        "enum L { Nil, Cons(L) } fn f(l: L) -> Int { let p = (42, l); p.0 }",
    ] {
        let before = aggregate_counts(src, OptConfig::none());
        assert!(before.0 > 0, "{src}");
        assert_eq!(aggregate_counts(src, only), before, "{src}");
    }
}

#[test]
fn known_tag_preserves_explicit_arguments_on_case_and_default() {
    let src = "enum E { A(Int), B(Int) } fn make(x: Int) -> E { E.A(x) }";
    let s = Span::default();
    for tag in [VariantId(0), VariantId(1)] {
        let mut p = lower_with(src, OptConfig::none());
        let ty = p.functions[0].signature.result.clone();
        let mut f = core::Function::new(signature("test", &[], IrTy::Bool));
        let entry = f.block(s, []);
        let case = f.block(s, [(s, IrTy::Int), (s, IrTy::Bool)]);
        let default = f.block(s, [(s, IrTy::Bool)]);
        let x = f.emit(entry, s, IrTy::Int, Op::Literal(Literal::Int(42)));
        let e = f.emit(entry, s, ty, Op::Variant(tag, vec![x]));
        let yes = f.emit(entry, s, IrTy::Bool, Op::IsVariant(e, VariantId(0)));
        f.finish(
            entry,
            s,
            Exit::Switch {
                value: e,
                cases: vec![core::SwitchCase {
                    variant: VariantId(0),
                    edge: Edge {
                        target: case,
                        args: vec![yes],
                    },
                }],
                default: Some(Edge {
                    target: default,
                    args: vec![yes],
                }),
            },
        );
        f.finish(case, s, Exit::Return(f.param(case, 1)));
        f.finish(default, s, Exit::Return(f.param(default, 0)));
        p.functions[0] = f;
        let cfg = OptConfig::none().enable(OptPass::EscapeAnalysis);
        let verified = opt::verify_aot(&mut p, &cfg).unwrap();
        let blocks = &verified.program().functions[0].blocks;
        assert_eq!(blocks.len(), 2);
        assert_eq!(blocks[1].params.len(), if tag.0 == 0 { 2 } else { 1 });
        assert!(
            blocks[0]
                .instructions
                .iter()
                .all(|i| matches!(i.op, Op::Literal(_)))
        );
        assert_eq!(
            ir::compile(&verified).unwrap().call(FnId(0), &[]).unwrap(),
            Literal::Bool(tag.0 == 0)
        );
    }
}

#[test]
fn immutable_components_cross_calls_loops_and_swaps() {
    let only = OptConfig::none().enable(OptPass::EscapeAnalysis);
    for src in [
        "fn f(x: Int) -> Int effects { Console } { let p = (x, x); println(x); p.0 }",
        "fn g(x: Int) -> Int { x + 1 } fn f(x: Int) -> Int { let p = (x, x); let y = g(x); p.0 + y }",
        "enum E { A(Int), B } fn f(x: Int) -> Int { let e = E.A(x); if x > 0 { match e { E.A(y) => y, E.B => 1 } } else { 0 } }",
        "struct W { v: Int } fn f(n: Int) -> Int { let mut w = W { v: 1 }; let mut i = 0; while i < n { if i % 2 == 0 { w = W { v: w.v + i } }; i += 1 }; w.v }",
        "fn f(n: Int) -> Int { let mut a = (1, n); let mut b = (2, n); let mut i = 0; while i < n { let t = a; a = b; b = t; i += 1 }; a.0 - b.0 }",
    ] {
        assert!(aggregate_counts(src, OptConfig::none()).0 > 0, "{src}");
        assert_eq!(aggregate_counts(src, only), (0, 0, 0), "{src}");
    }
    for src in [
        "fn f(n: Int) -> (Int, Int) { let mut w = (n, 1); let mut i = 0; while i < n { w = (w.0 + i, i); i += 1 }; w }",
        "fn f(n: Int) -> Bool { let p = (n, n); let q = if n > 0 { p } else { (0, n) }; p == q }",
        "fn f(n: Int) -> Int effects { Console } { let p = (n, 1); if n > 0 { println(p) }; p.0 }",
    ] {
        let before = aggregate_counts(src, OptConfig::none());
        assert!(before.0 > 0);
        assert_eq!(aggregate_counts(src, only), before, "{src}");
    }
}
