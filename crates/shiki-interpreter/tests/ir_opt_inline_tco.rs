use shiki_interpreter::{
    check,
    ir::{
        core::{Exit, Op},
        opt::*,
        *,
    },
};
use shiki_syntax::parse;
fn lower(src: &str) -> Program<core::Function> {
    let ast = parse(src).unwrap();
    lower_checked_to_core(&check(&ast).unwrap()).unwrap()
}
const SUM: &str =
    "fn sum(n: Int, acc: Int) -> Int { if n <= 0 { acc } else { sum(n - 1, acc + n) } }
fn run() -> Int { sum(400, 0) }";
#[test]
fn measurements() {
    for (src, want, pass) in [
        (
            "fn positive(x: Int) -> Bool { x > 0 }\nfn run() -> Bool { positive(8) }",
            Literal::Bool(true),
            OptPass::Inline,
        ),
        (SUM, Literal::Int(80200), OptPass::TailRec),
    ] {
        let base = lower(src);
        let (after, report) = optimize_program(&base, &OptConfig::default()).unwrap();
        assert_eq!(report.total_delta.call_ops, -1);
        let (disabled, _) = optimize_program(&base, &OptConfig::all().disable(pass)).unwrap();
        assert_eq!(
            IrMetrics::collect(&disabled).call_ops,
            report.before.call_ops
        );
        if pass == OptPass::TailRec {
            let blocks = &after.functions[0].blocks;
            assert!(
                matches!(&blocks[0].terminator.as_ref().unwrap().kind,Exit::Jump(e) if e.target==BlockId(1))
            );
            assert!(blocks.iter().any(|b|matches!(&b.terminator.as_ref().unwrap().kind,Exit::TailJump(e) if e.target==BlockId(1))));
            assert!(
                !blocks
                    .iter()
                    .flat_map(|b| &b.instructions)
                    .any(|i| matches!(i.op, Op::Call { .. }))
            );
            let dumped = dump_core(&after);
            assert!(dumped.contains("\n    tail_jump b1("), "{dumped}");
            assert!(!dumped.contains("tail-jump"), "{dumped}");
        }
        let timed = compare_timed_execution(
            &verify(&base).unwrap(),
            &verify(&after).unwrap(),
            report,
            FnId(1),
            &[],
            200,
        )
        .unwrap();
        assert_eq!(timed.before_outcome.unwrap(), want);
        assert_eq!(timed.after_outcome.unwrap(), want);
        println!(
            "{pass}: {:?} -> {:?}",
            timed.report.before, timed.report.after
        );
    }
}

#[test]
fn external_entry_preserves_depth_and_overflow_frames() {
    let base = lower(SUM);
    let (after, _) = optimize_program(&base, &OptConfig::default()).unwrap();
    for (n, a, code) in [(20000, 0, "SHK-R005"), (4, i64::MAX - 5, "SHK-R001")] {
        let run = |p| {
            compile(&verify(p).unwrap())
                .unwrap()
                .call(FnId(0), &[Literal::Int(n), Literal::Int(a)])
                .unwrap_err()
        };
        let l = run(&base);
        let r = run(&after);
        assert_eq!(l.code, code);
        assert_eq!(
            (l.code, l.span, l.message, l.backtrace),
            (r.code, r.span, r.message, r.backtrace)
        );
    }
}

fn differential(src: &str, code: &str) {
    let ast = parse(src).unwrap();
    let checked = check(&ast).unwrap();
    let mut output = vec![];
    let l = checked.run(&mut output).unwrap_err();
    assert_eq!(l.code, code);
    let base = lower(src);
    let (after, report) = optimize_program(&base, &OptConfig::default()).unwrap();
    assert!(!report.passes[0].changed && !report.passes[1].changed);
    let exe = compile(&verify(&after).unwrap()).unwrap();
    let mut printed = String::new();
    let r = exe
        .call_with(exe.function("main").unwrap(), &[], &mut |_, s| {
            printed.push_str(s);
            Ok(())
        })
        .unwrap_err();
    assert_eq!(output, printed.as_bytes());
    assert_eq!((l.code, l.span, l.message), (r.code, r.span, r.message));
    assert_eq!(l.backtrace, r.backtrace);
}
#[test]
fn excluded_calls_match_legacy() {
    for (def, arg, code) in [
        ("{ n + 1 }", "9223372036854775807", "SHK-R001"),
        ("{ 1 / n }", "0", "SHK-R002"),
        ("requires n > 0\n{ n }", "0", "SHK-R004"),
        (
            "ensures result > 0\n{ if n <= 0 { n } else { f(n - 1) } }",
            "4",
            "SHK-R004",
        ),
        (
            "effects { Console } {\ndefer { println(n) }\nerrdefer { println(10 + n) }\nif n <= 0 { 1 / n } else { f(n - 1) } }",
            "3",
            "SHK-R002",
        ),
        ("{ f(n + 1) }", "0", "SHK-R005"),
        ("{ if n <= 0 { n } else { f(n - 1) } }", "20000", "SHK-R005"),
    ] {
        differential(
            &format!(
                "fn f(n: Int) -> Int {def}\nfn main() effects {{ Console }} {{ println(f({arg})) }}"
            ),
            code,
        )
    }
}
#[test]
fn large_and_unknown_counts_are_excluded() {
    for src in [
        SUM.replace("400", "600"),
        SUM.replace("run()", "run(x: Int)").replace("400", "x"),
        SUM.replace("sum(n - 1, acc + n)", "1 + sum(n - 1, acc + n)"),
    ] {
        let base = lower(&src);
        let (_, r) = optimize_program(&base, &OptConfig::all()).unwrap();
        assert!(!r.passes[1].changed);
    }
    assert!(
        !OptConfig::from_disable_list("tco")
            .unwrap()
            .is_enabled(OptPass::TailRec)
    );
}

#[test]
fn resource_leaf_and_identity_chain_preserve_arguments() {
    let src = "fn pair(x: Int) -> Array[Int] { [x, x] }
fn id(x: Int) -> Int { x }
fn run(x: Int) -> Int { pair(id(id(x))).len() }";
    let base = lower(src);
    let (after, r) = optimize_program(&base, &OptConfig::none().enable(OptPass::Inline)).unwrap();
    assert_eq!(r.after.call_ops, 0);
    assert_eq!(r.total_delta.resource_alloc_ops, 1);
    assert_eq!(
        compile(&verify(&after).unwrap())
            .unwrap()
            .call(FnId(2), &[Literal::Int(7)])
            .unwrap(),
        Literal::Int(2)
    );
}

#[test]
fn local_and_recursive_callers_keep_their_frames() {
    for src in [
        "fn width(local xs: Slice[Int]) -> Int { xs.len() }
fn run() -> Int { width([1, 2].view(0, 2)) }",
        "fn id(x: Int) -> Int { x }
fn f(n: Int) -> Int { if n <= 0 { id(n) } else { f(n - 1) } }
fn run() -> Int { f(400) }",
    ] {
        let base = lower(src);
        let (_, r) = optimize_program(&base, &OptConfig::all()).unwrap();
        assert_eq!(r.total_delta.call_ops, 0);
    }
}

#[test]
fn tail_depth_does_not_leak_across_normal_returns() {
    let src = "fn sum(n: Int, acc: Int) -> Int {
  if n <= 0 { acc } else { sum(n - 1, acc + n) }
}
fn down(n: Int) -> Int {
  if n <= 0 { 0 } else { down(n - 1) }
}
fn run() -> Int {
  let mut total = 0
  let mut i = 0
  while i < 30 {
    total = total + sum(400, 0)
    i = i + 1
  }
  total + down(9990)
}";
    let base = lower(src);
    let (after, report) = optimize_program(&base, &OptConfig::default()).unwrap();
    assert!(report.passes[1].changed);
    assert!(after.functions[0].blocks.iter().any(|b| {
        matches!(
            b.terminator.as_ref().map(|t| &t.kind),
            Some(Exit::TailJump(_))
        )
    }));
    assert!(!after.functions[1].blocks.iter().any(|b| {
        matches!(
            b.terminator.as_ref().map(|t| &t.kind),
            Some(Exit::TailJump(_))
        )
    }));
    let exe = compile(&verify(&after).unwrap()).unwrap();
    let run_id = exe.function("run").unwrap();
    assert_eq!(exe.call(run_id, &[]).unwrap(), Literal::Int(30 * 80200));
}

#[test]
fn tail_depth_does_not_leak_across_unwind_and_preserves_full_backtrace() {
    for (steps, total_frames) in [(5, 7), (100, 102)] {
        let src = format!(
            "fn boom(n: Int, acc: Int) -> Int {{
  if n <= 0 {{ acc }} else {{ boom(n - 1, acc + 1 / (n - 1)) }}
}}
fn call_boom() -> Int {{
  boom({steps}, 0)
}}
fn down(n: Int) -> Int {{
  if n <= 0 {{ 42 }} else {{ down(n - 1) }}
}}
fn main() effects {{ Console }} {{
  defer {{ println(down(9990)) }}
  errdefer {{ println(down(9990)) }}
  println(call_boom())
}}"
        );
        let ast = parse(&src).unwrap();
        let checked = check(&ast).unwrap();
        let mut legacy_out = Vec::new();
        let legacy_err = checked.run(&mut legacy_out).unwrap_err();
        assert_eq!(legacy_err.code, "SHK-R002");
        assert_eq!(legacy_out, b"42\n42\n");
        let bt = legacy_err.backtrace.as_ref().unwrap();
        assert_eq!(bt.frames.len() + bt.omitted, total_frames);

        let base = lower_checked_to_core(&checked).unwrap();
        let (unopt, _) = optimize_program(&base, &OptConfig::none()).unwrap();
        let (opt, report) = optimize_program(&base, &OptConfig::default()).unwrap();
        assert!(report.passes[1].changed);
        assert!(opt.functions[0].blocks.iter().any(|b| {
            matches!(
                b.terminator.as_ref().map(|t| &t.kind),
                Some(Exit::TailJump(_))
            )
        }));

        for p in [&unopt, &opt] {
            let exe = compile(&verify(p).unwrap()).unwrap();
            let mut printed = String::new();
            let err = exe
                .call_with(exe.function("main").unwrap(), &[], &mut |_, s| {
                    printed.push_str(s);
                    Ok(())
                })
                .unwrap_err();
            assert_eq!(printed.as_bytes(), legacy_out.as_slice());
            assert_eq!(
                (err.code, err.span, err.message, err.backtrace),
                (
                    legacy_err.code,
                    legacy_err.span,
                    legacy_err.message.clone(),
                    legacy_err.backtrace.clone(),
                )
            );
        }
    }
}

#[test]
fn verifier_rejects_multiple_logical_sites_and_perform_in_tail_loop() {
    let (mut p, _) = optimize_program(&lower(SUM), &OptConfig::default()).unwrap();
    let entry = p.functions[0].blocks[0].terminator.as_mut().unwrap();
    let Exit::Jump(edge) = &entry.kind else {
        panic!()
    };
    entry.kind = Exit::TailJump(core::Edge {
        target: edge.target,
        args: edge.args.clone(),
    });
    assert!(
        verify(&p)
            .unwrap_err()
            .iter()
            .any(|e| matches!(e.kind, ViolationKind::InvalidTailLoop))
    );

    let (mut p, _) = optimize_program(&lower(SUM), &OptConfig::default()).unwrap();
    let span = p.functions[0].signature.item.span;
    p.operations.push(shiki_interpreter::ir::Operation {
        signature: None,
        item: Named {
            name: "Console.print".into(),
            span,
        },
    });
    let eff = EffectOpId(p.operations.len() - 1);
    p.functions[0].signature.effects.operations.insert(eff);
    p.functions[1].signature.effects.operations.insert(eff);
    for inst in &mut p.functions[1].blocks[0].instructions {
        if let Op::Call { effects, .. } = &mut inst.op {
            effects.operations.insert(eff);
        }
    }
    let next_id = p.functions[0]
        .blocks
        .iter()
        .map(|b| b.params.len() + b.instructions.len())
        .sum();
    p.functions[0].blocks[0]
        .instructions
        .push(core::Instruction {
            result: core::Definition {
                id: ValueId(next_id),
                ty: IrTy::Unit,
                span,
            },
            op: Op::Perform(eff, vec![]),
        });
    assert_eq!(
        verify(&p)
            .unwrap_err()
            .into_iter()
            .map(|e| e.kind)
            .collect::<Vec<_>>(),
        vec![ViolationKind::InvalidTailLoop]
    );
}

#[test]
fn environment_owner_is_marked_referenced_by_inliner() {
    let mut p = lower("fn leaf(x: Int) -> Bool { x > 0 }\nfn owner(x: Int) -> Bool { leaf(x) }");
    let span = p.functions[1].signature.item.span;
    p.functions[1].signature.params[0].ty = IrTy::Environment(FnId(1));
    p.functions[1].captures = vec![IrTy::Int];
    p.functions[1].blocks[0].params[0].ty = IrTy::Environment(FnId(1));
    let env_param = p.functions[1].blocks[0].params[0].id;
    let cap_val = ValueId(2);
    p.functions[1].blocks[0].instructions = vec![
        core::Instruction {
            result: core::Definition {
                id: ValueId(1),
                ty: IrTy::Int,
                span,
            },
            op: Op::Capture(env_param, FieldId(0)),
        },
        core::Instruction {
            result: core::Definition {
                id: cap_val,
                ty: IrTy::Bool,
                span,
            },
            op: Op::Call {
                target: core::Callee::Direct(FnId(0)),
                args: vec![ValueId(1)],
                effects: Effects::default(),
            },
        },
    ];
    p.functions[1].blocks[0].terminator = Some(core::Terminator {
        span,
        kind: Exit::Return(cap_val),
    });

    let (_, unreferenced_report) =
        optimize_program(&p, &OptConfig::none().enable(OptPass::Inline)).unwrap();
    assert!(unreferenced_report.passes[0].changed);

    let mut builder = core::Function::new(Signature {
        module: ModuleId(0),
        item: Named {
            name: "make_env".into(),
            span,
        },
        params: vec![],
        result: IrTy::Environment(FnId(1)),
        effects: Effects::default(),
    });
    let b0 = builder.block(span, []);
    let one = builder.emit(b0, span, IrTy::Int, Op::Literal(Literal::Int(7)));
    let env = builder.emit(
        b0,
        span,
        IrTy::Environment(FnId(1)),
        Op::Environment(FnId(1), vec![one]),
    );
    builder.finish(b0, span, Exit::Return(env));
    p.functions.push(builder);

    let (_, report) = optimize_program(&p, &OptConfig::none().enable(OptPass::Inline)).unwrap();
    assert!(!report.passes[0].changed);
}

#[test]
fn benchmark_barrier_preserves_scalar_and_heap_work() {
    let source = r#"import std.bench
fn main() {
  let x = bench.black_box(41)
  let _ = bench.black_box(x + 1)
  let xs = bench.black_box([41])
  let _ = bench.black_box([xs[0] + 1])
}"#;
    let ast = shiki_syntax::load(source, |_, _| Err(std::io::ErrorKind::NotFound.into())).unwrap();
    let base = lower_checked_to_core(&check(&ast).unwrap()).unwrap();
    let (after, _) = optimize_program(&base, &OptConfig::default()).unwrap();
    assert_eq!(IrMetrics::collect(&after).call_ops, 4);
    assert_eq!(
        after
            .functions
            .iter()
            .flat_map(|f| &f.blocks)
            .flat_map(|b| &b.instructions)
            .filter(|i| matches!(i.op, Op::CheckedAdd(..)))
            .count(),
        2
    );
}
