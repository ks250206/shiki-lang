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
