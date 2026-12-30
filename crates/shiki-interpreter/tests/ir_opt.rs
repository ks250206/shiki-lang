//! Integration and differential tests for the Core IR optimization pass
//! manager, constant folding, unreachable-block elimination, dead-value
//! elimination, and before/after metrics (ADR 0276, #476).
use shiki_interpreter::{
    check,
    ir::{
        core::{self, Callee, Compare, Edge, Exit, Op, SwitchCase},
        opt::{
            IrMetrics, MetricsDelta, OPT_DISABLE_ENV, OptConfig, OptPass, compare_timed_execution,
            is_deletable_when_unused, optimize, optimize_program, verify_native,
        },
        *,
    },
};
use shiki_syntax::{Diagnostic, Span, parse};

fn site(src: &str, needle: &str) -> Span {
    let start = src
        .find(needle)
        .unwrap_or_else(|| panic!("missing {needle:?} in {src:?}"));
    Span {
        file: 0,
        start,
        end: start + needle.len(),
    }
}

fn at(start: usize, end: usize) -> Span {
    Span {
        file: 0,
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

fn field(name: &str, ty: IrTy) -> Field {
    Field {
        item: named(name, at(0, 1)),
        ty,
    }
}

fn signature(name: &str, params: &[(&str, IrTy)], result: IrTy) -> Signature {
    Signature {
        module: ModuleId(0),
        item: named(name, at(0, 6)),
        params: params
            .iter()
            .enumerate()
            .map(|(i, (n, ty))| Param {
                item: named(n, at(7 + i, 8 + i)),
                ty: ty.clone(),
                local: false,
            })
            .collect(),
        result,
        effects: Effects::default(),
    }
}

fn lowered(src: &str) -> Program<core::Function> {
    let ast = parse(src).unwrap();
    let checked = check(&ast).unwrap();
    lower_checked_to_core(&checked).unwrap()
}

fn show_literal(lit: Literal) -> String {
    match lit {
        Literal::Unit => "()".into(),
        Literal::Int(i) => i.to_string(),
        Literal::Bool(b) => b.to_string(),
        Literal::Char(c) => c.to_string(),
        Literal::F64(bits) => f64::from_bits(bits).to_string(),
    }
}

fn legacy_eval_expr(src: &str, expr: &str) -> String {
    let full = format!("{src}\nfn main() effects {{ Console }} {{ println({expr}) }}\n");
    let ast = parse(&full).unwrap();
    let mut out = Vec::new();
    check(&ast).unwrap().run(&mut out).unwrap();
    String::from_utf8(out).unwrap().trim_end().to_owned()
}

fn legacy_trap_main(src: &str) -> Diagnostic {
    let ast = parse(src).unwrap();
    let checked = check(&ast).unwrap();
    let mut out = Vec::new();
    let err = checked
        .run(&mut out)
        .expect_err("legacy evaluator must trap");
    assert!(out.is_empty());
    err
}

fn assert_same_diagnostic(lhs: &Diagnostic, rhs: &Diagnostic) {
    assert_eq!(
        (lhs.code, lhs.span, &lhs.message, &lhs.backtrace),
        (rhs.code, rhs.span, &rhs.message, &rhs.backtrace)
    );
}

fn all_sixteen_configs() -> Vec<OptConfig> {
    (0u8..16)
        .map(|mask| {
            OptConfig::none()
                .set(OptPass::EscapeAnalysis, (mask & 8) != 0)
                .set(OptPass::ConstFold, (mask & 1) != 0)
                .set(OptPass::UnreachableBlocks, (mask & 2) != 0)
                .set(OptPass::DeadValueElim, (mask & 4) != 0)
        })
        .collect()
}

fn assert_report_invariants(report: &opt::OptReport, config: &OptConfig) {
    assert_eq!(report.passes.len(), OptPass::ALL.len());
    assert_eq!(report.passes[0].before, report.before);
    for pair in report.passes.windows(2) {
        assert_eq!(pair[0].after, pair[1].before);
    }
    assert_eq!(report.passes.last().unwrap().after, report.after);
    assert_eq!(report.total_delta, report.before.delta_to(&report.after));

    for pass_report in &report.passes {
        assert_eq!(pass_report.enabled, config.is_enabled(pass_report.pass));
        assert_eq!(
            pass_report.delta,
            pass_report.before.delta_to(&pass_report.after)
        );
        if !pass_report.enabled {
            assert!(!pass_report.changed);
            assert_eq!(pass_report.before, pass_report.after);
            assert_eq!(pass_report.delta, MetricsDelta::default());
        }
    }
}

// ---------------------------------------------------------------------------
// 1. Unused Semantic trap & effect preservation
// ---------------------------------------------------------------------------

#[test]
fn an_unused_oversized_case_conversion_still_traps() {
    // `s` is 16 MiB. One byte more is SHK-R007, also in a result that dead
    // value elimination would otherwise remove (#691).
    for (method, bytes) in [("to_upper", 16777217), ("to_lower", 16777217)] {
        let src = format!(
            "fn double(s: String, n: Int) -> String {{ if n == 0 {{ s }} else {{ double(s + s, n - 1) }} }}\nfn main() effects {{ Console }} {{\n  let s = double(\"a\", 24)\n  let _ = (s + \"a\").{method}()\n  println(\"after\")\n}}\n"
        );
        let base = lowered(&src);
        let verified = verify(&base).unwrap();
        let expected = legacy_trap_main(&src);
        assert_eq!(expected.code, "SHK-R007");
        assert_eq!(
            expected.message.to_string(),
            format!(
                "String.{method} output is {bytes} bytes, over the limit of 16777216 bytes (16 MiB)"
            )
        );
        for config in [OptConfig::none(), OptConfig::default()] {
            let (program, _) = optimize(&verified, &config).unwrap();
            let program = verify(&program).unwrap();
            let exe = compile(&program).unwrap();
            let mut out = String::new();
            let trap = exe
                .call_with(exe.function("main").unwrap(), &[], &mut |_, s| {
                    out.push_str(s);
                    Ok(())
                })
                .unwrap_err();
            assert_same_diagnostic(&expected, &trap);
            assert_eq!(out, "", "{method}");
        }
    }
}

#[test]
fn unused_semantic_traps_and_effects_are_preserved() {
    // 1a. Unused overflow (`let _unused = Int.MAX + 1; 42`) with BOM + CRLF + JA comment.
    let overflow_src = "\u{feff}// 未使用でも溢れる加算は残す\r\nfn f() -> Int {\r\n  let unused = Int.MAX + 1\r\n  42\r\n}\r\nfn main() {\r\n  let r = f()\r\n}\r\n";
    let base_overflow = lowered(overflow_src);
    let base_verified = verify(&base_overflow).unwrap();
    let base_exe = compile(&base_verified).unwrap();
    let base_main = base_exe.function("main").unwrap();
    let base_trap = base_exe.call(base_main, &[]).unwrap_err();
    let legacy_trap = legacy_trap_main(overflow_src);
    assert_eq!(base_trap.code, "SHK-R001");
    assert_eq!(base_trap.span, site(overflow_src, "Int.MAX + 1"));
    assert_same_diagnostic(&legacy_trap, &base_trap);

    let (opt_overflow, report) = optimize(&base_verified, &OptConfig::default()).unwrap();
    assert_report_invariants(&report, &OptConfig::default());
    assert_eq!(
        report.after.semantic_trap_ops, report.before.semantic_trap_ops,
        "unused CheckedAdd(Int.MAX, 1) and Call(f) must not be deleted"
    );
    let opt_verified = verify(&opt_overflow).unwrap();
    let opt_exe = compile(&opt_verified).unwrap();
    let opt_trap = opt_exe
        .call(opt_exe.function("main").unwrap(), &[])
        .unwrap_err();
    assert_same_diagnostic(&base_trap, &opt_trap);

    // 1b. Unused infinite recursion (`let _unused = recurse_forever(0); 42`) -> SHK-R005.
    let recurse_src = "fn recurse_forever(x: Int) -> Int { recurse_forever(x + 1) }\nfn f() -> Int {\n  let unused = recurse_forever(0)\n  42\n}\nfn main() {\n  let r = f()\n}\n";
    let base_rec = lowered(recurse_src);
    let base_rec_v = verify(&base_rec).unwrap();
    let base_rec_exe = compile(&base_rec_v).unwrap();
    let base_rec_trap = base_rec_exe
        .call(base_rec_exe.function("main").unwrap(), &[])
        .unwrap_err();
    let legacy_rec_trap = legacy_trap_main(recurse_src);
    assert_eq!(base_rec_trap.code, "SHK-R005");
    assert_eq!(base_rec_trap.span, site(recurse_src, "recurse_forever"));
    assert_same_diagnostic(&legacy_rec_trap, &base_rec_trap);

    let (opt_rec, rec_report) = optimize(&base_rec_v, &OptConfig::default()).unwrap();
    assert_report_invariants(&rec_report, &OptConfig::default());
    let opt_rec_v = verify(&opt_rec).unwrap();
    let opt_rec_exe = compile(&opt_rec_v).unwrap();
    let opt_rec_trap = opt_rec_exe
        .call(opt_rec_exe.function("main").unwrap(), &[])
        .unwrap_err();
    assert_same_diagnostic(&base_rec_trap, &opt_rec_trap);

    // 1c. Unused division by zero (`let _unused = 1 / 0; 42`) and `Int.MIN / -1`:
    // Legacy evaluator traps with SHK-R002; in Core IR, CheckedDiv(1, 0) and
    // CheckedDiv(Int.MIN, -1) must neither fold nor be deleted by DCE, while a
    // safe unused division `20 / 4` folds to `const 5` and is then removed!
    let legacy_div_src = "fn main() {\n  let unused = 1 / 0\n}\n";
    let legacy_div_trap = legacy_trap_main(legacy_div_src);
    assert_eq!(
        (legacy_div_trap.code, legacy_div_trap.span),
        ("SHK-R002", site(legacy_div_src, "1 / 0"))
    );

    let div_zero_span = at(14, 19);
    let div_min_span = at(25, 38);
    let mut div_fn = core::Function::new(signature("div_traps", &[], IrTy::Int));
    let entry = div_fn.block(at(0, 50), []);
    let one = div_fn.emit(entry, at(14, 15), IrTy::Int, Op::Literal(Literal::Int(1)));
    let zero = div_fn.emit(entry, at(18, 19), IrTy::Int, Op::Literal(Literal::Int(0)));
    let _unused_div_zero = div_fn.emit(entry, div_zero_span, IrTy::Int, Op::CheckedDiv(one, zero));
    let min_i = div_fn.emit(
        entry,
        at(25, 32),
        IrTy::Int,
        Op::Literal(Literal::Int(i64::MIN)),
    );
    let neg_one = div_fn.emit(entry, at(35, 37), IrTy::Int, Op::Literal(Literal::Int(-1)));
    let _unused_div_min = div_fn.emit(
        entry,
        div_min_span,
        IrTy::Int,
        Op::CheckedDiv(min_i, neg_one),
    );
    // Safe unused division `20 / 4` DOES fold to `const 5` and then DCE drops it,
    // and safe used division `84 / 2` folds to `const 42`!
    let twenty = div_fn.emit(entry, at(40, 42), IrTy::Int, Op::Literal(Literal::Int(20)));
    let four = div_fn.emit(entry, at(45, 46), IrTy::Int, Op::Literal(Literal::Int(4)));
    let _safe_unused = div_fn.emit(entry, at(40, 46), IrTy::Int, Op::CheckedDiv(twenty, four));
    let eighty_four = div_fn.emit(entry, at(47, 49), IrTy::Int, Op::Literal(Literal::Int(84)));
    let two = div_fn.emit(entry, at(49, 50), IrTy::Int, Op::Literal(Literal::Int(2)));
    let answer = div_fn.emit(
        entry,
        at(47, 50),
        IrTy::Int,
        Op::CheckedDiv(eighty_four, two),
    );
    div_fn.finish(entry, at(0, 50), Exit::Return(answer));

    let div_prog = Program {
        source_file_count: 1,
        modules: vec![named("main", at(0, 0))],
        traits: vec![],
        operations: vec![],
        adts: vec![],
        functions: vec![div_fn],
        groups: vec![],
    };
    let div_v = verify(&div_prog).unwrap();
    let before_div_exe = compile(&div_v).unwrap();
    let before_div_trap = before_div_exe.call(FnId(0), &[]).unwrap_err();
    assert_eq!(
        (before_div_trap.code, before_div_trap.span),
        ("SHK-R002", div_zero_span)
    );

    let (opt_div_prog, div_report) = optimize(&div_v, &OptConfig::default()).unwrap();
    assert_eq!(div_report.before.semantic_trap_ops, 4);
    assert_eq!(
        div_report.after.semantic_trap_ops, 2,
        "1 / 0 and Int.MIN / -1 must survive while 20 / 4 and 84 / 2 fold"
    );
    let opt_div_v = verify(&opt_div_prog).unwrap();
    let after_div_exe = compile(&opt_div_v).unwrap();
    let after_div_trap = after_div_exe.call(FnId(0), &[]).unwrap_err();
    assert_same_diagnostic(&before_div_trap, &after_div_trap);
    let surviving_divs: Vec<Span> = opt_div_prog.functions[0].blocks[0]
        .instructions
        .iter()
        .filter(|i| matches!(i.op, Op::CheckedDiv(..)))
        .map(|i| i.result.span)
        .collect();
    assert_eq!(surviving_divs, vec![div_zero_span, div_min_span]);

    // 1d. Unused Op::Perform and unused effectful Op::Call must never be deleted.
    let effect_op = EffectOpId(0);
    let mut eff_sig = signature("effect_callee", &[], IrTy::Unit);
    eff_sig.effects.operations.insert(effect_op);
    let mut eff_callee = core::Function::new(eff_sig.clone());
    let cb = eff_callee.block(at(0, 10), []);
    let u0 = eff_callee.emit(cb, at(1, 3), IrTy::Unit, Op::Literal(Literal::Unit));
    eff_callee.finish(cb, at(0, 10), Exit::Return(u0));

    let mut caller_sig = signature("effect_caller", &[], IrTy::Int);
    caller_sig.effects.operations.insert(effect_op);
    let mut eff_caller = core::Function::new(caller_sig);
    let eb = eff_caller.block(at(10, 40), []);
    let msg = eff_caller.emit(eb, at(12, 14), IrTy::Int, Op::Literal(Literal::Int(7)));
    let perform_span = at(15, 25);
    let call_span = at(26, 36);
    let _unused_perform = eff_caller.emit(
        eb,
        perform_span,
        IrTy::Unit,
        Op::Perform(effect_op, vec![msg]),
    );
    let _unused_eff_call = eff_caller.emit(
        eb,
        call_span,
        IrTy::Unit,
        Op::Call {
            target: Callee::Direct(FnId(0)),
            args: vec![],
            effects: eff_sig.effects.clone(),
        },
    );
    let dead_const = eff_caller.emit(eb, at(37, 38), IrTy::Int, Op::Literal(Literal::Int(999)));
    let _ = dead_const;
    let ret = eff_caller.emit(eb, at(39, 40), IrTy::Int, Op::Literal(Literal::Int(42)));
    eff_caller.finish(eb, at(10, 40), Exit::Return(ret));

    let eff_prog = Program {
        source_file_count: 1,
        modules: vec![named("main", at(0, 0))],
        traits: vec![],
        operations: vec![shiki_interpreter::ir::Operation {
            item: named("Console.print", at(0, 0)),
            signature: None,
        }],
        adts: vec![],
        functions: vec![eff_callee, eff_caller],
        groups: vec![],
    };
    let (opt_eff, eff_report) = optimize_program(&eff_prog, &OptConfig::default()).unwrap();
    verify(&opt_eff).unwrap();
    assert_eq!(eff_report.before.effectful_ops, 2);
    assert_eq!(eff_report.after.effectful_ops, 2);
    assert!(eff_report.after.instruction_count < eff_report.before.instruction_count);
    let effect_spans: Vec<Span> = opt_eff.functions[1].blocks[0]
        .instructions
        .iter()
        .filter(|i| matches!(i.op, Op::Perform(..) | Op::Call { .. }))
        .map(|i| i.result.span)
        .collect();
    assert_eq!(effect_spans, vec![perform_span, call_span]);
}

// ---------------------------------------------------------------------------
// 2. Untaken-branch exception non-preemption
// ---------------------------------------------------------------------------

#[test]
fn untaken_branch_exceptions_are_never_preempted() {
    // 2a. Constant condition: `if false { Int.MAX + 1 } else { 10 + 20 }`
    let const_branch_src = "fn f() -> Int {\n  if false { Int.MAX + 1 } else { 10 + 20 }\n}\n";
    let base_const = lowered(const_branch_src);
    let base_const_v = verify(&base_const).unwrap();
    let (opt_const, const_report) = optimize(&base_const_v, &OptConfig::default()).unwrap();
    assert_report_invariants(&const_report, &OptConfig::default());

    assert!(
        const_report.after.block_count < const_report.before.block_count,
        "unreachable `then` block with Int.MAX + 1 must be removed: {const_report:?}"
    );
    assert!(const_report.after.instruction_count < const_report.before.instruction_count);
    assert!(const_report.after.dump_byte_len < const_report.before.dump_byte_len);
    assert_eq!(const_report.before.semantic_trap_ops, 2);
    assert_eq!(
        const_report.after.semantic_trap_ops, 0,
        "both CheckedAdd ops removed: 10+20 folded to 30, Int.MAX+1 dropped as unreachable"
    );

    let opt_const_v = verify(&opt_const).unwrap();
    let opt_const_exe = compile(&opt_const_v).unwrap();
    assert_eq!(
        opt_const_exe
            .call(opt_const_exe.function("f").unwrap(), &[])
            .unwrap(),
        Literal::Int(30)
    );
    assert_eq!(legacy_eval_expr(const_branch_src, "f()"), "30");

    // Also test untaken `1 / 0` in Core IR: `if true { 10 + 20 } else { 1 / 0 }`
    // Once optimized, the unreachable `1 / 0` block vanishes and Phase 0 VM runs it!
    let mut div_branch = core::Function::new(signature("safe_when_true", &[], IrTy::Int));
    let b0 = div_branch.block(at(0, 40), []);
    let b_then = div_branch.block(at(10, 20), []);
    let b_else = div_branch.block(at(25, 35), []);
    let b_join = div_branch.block(at(0, 40), [(at(0, 40), IrTy::Int)]);
    let cond = div_branch.emit(b0, at(3, 7), IrTy::Bool, Op::Literal(Literal::Bool(true)));
    div_branch.finish(
        b0,
        at(0, 40),
        Exit::Branch {
            condition: cond,
            then_: Edge {
                target: b_then,
                args: vec![],
            },
            else_: Edge {
                target: b_else,
                args: vec![],
            },
        },
    );
    let c10 = div_branch.emit(b_then, at(10, 12), IrTy::Int, Op::Literal(Literal::Int(10)));
    let c20 = div_branch.emit(b_then, at(15, 17), IrTy::Int, Op::Literal(Literal::Int(20)));
    let sum = div_branch.emit(b_then, at(10, 17), IrTy::Int, Op::CheckedAdd(c10, c20));
    div_branch.finish(
        b_then,
        at(10, 20),
        Exit::Jump(Edge {
            target: b_join,
            args: vec![sum],
        }),
    );
    let c1 = div_branch.emit(b_else, at(25, 26), IrTy::Int, Op::Literal(Literal::Int(1)));
    let c0 = div_branch.emit(b_else, at(29, 30), IrTy::Int, Op::Literal(Literal::Int(0)));
    let bad_div = div_branch.emit(b_else, at(25, 30), IrTy::Int, Op::CheckedDiv(c1, c0));
    div_branch.finish(
        b_else,
        at(25, 35),
        Exit::Jump(Edge {
            target: b_join,
            args: vec![bad_div],
        }),
    );
    let joined = div_branch.param(b_join, 0);
    div_branch.finish(b_join, at(0, 40), Exit::Return(joined));

    let div_branch_prog = Program {
        source_file_count: 1,
        modules: vec![named("main", at(0, 0))],
        traits: vec![],
        operations: vec![],
        adts: vec![],
        functions: vec![div_branch],
        groups: vec![],
    };
    let (opt_div_branch, _) = optimize_program(&div_branch_prog, &OptConfig::default()).unwrap();
    let opt_div_branch_exe = compile(&verify(&opt_div_branch).unwrap()).unwrap();
    assert_eq!(
        opt_div_branch_exe.call(FnId(0), &[]).unwrap(),
        Literal::Int(30)
    );

    // 2b. Runtime flag: `fn f(flag: Bool) -> Int { if flag { Int.MAX + 1 } else { (1 + 2) + (3 + 4) } }`
    let runtime_src =
        "fn f(flag: Bool) -> Int {\n  if flag { Int.MAX + 1 } else { (1 + 2) + (3 + 4) }\n}\n";
    let base_rt = lowered(runtime_src);
    let base_rt_v = verify(&base_rt).unwrap();
    let (opt_rt, rt_report) = optimize(&base_rt_v, &OptConfig::default()).unwrap();
    assert_report_invariants(&rt_report, &OptConfig::default());

    // `(1 + 2) + (3 + 4)` (3 CheckedAdd + 4 Literal = 7 ops) folds down to a single `const 10`,
    // while `Int.MAX + 1` remains intact in `then` with its exact source Span!
    assert_eq!(rt_report.before.semantic_trap_ops, 4);
    assert_eq!(rt_report.after.semantic_trap_ops, 1);
    assert!(rt_report.after.instruction_count < rt_report.before.instruction_count);
    assert!(rt_report.after.dump_byte_len < rt_report.before.dump_byte_len);

    let dump = dump_core(&opt_rt);
    assert!(
        dump.contains("const 10 [total]"),
        "expected folded `const 10` in optimized dump:\n{dump}"
    );
    let expected_trap_span = site(runtime_src, "Int.MAX + 1");
    let remaining_adds: Vec<Span> = opt_rt.functions[0]
        .blocks
        .iter()
        .flat_map(|b| &b.instructions)
        .filter(|i| matches!(i.op, Op::CheckedAdd(..)))
        .map(|i| i.result.span)
        .collect();
    assert_eq!(remaining_adds, vec![expected_trap_span]);

    let base_rt_exe = compile(&base_rt_v).unwrap();
    let opt_rt_exe = compile(&verify(&opt_rt).unwrap()).unwrap();
    let base_fn = base_rt_exe.function("f").unwrap();
    let opt_fn = opt_rt_exe.function("f").unwrap();

    assert_eq!(
        opt_rt_exe.call(opt_fn, &[Literal::Bool(false)]).unwrap(),
        Literal::Int(10)
    );
    assert_eq!(legacy_eval_expr(runtime_src, "f(false)"), "10");

    let base_err = base_rt_exe
        .call(base_fn, &[Literal::Bool(true)])
        .unwrap_err();
    let opt_err = opt_rt_exe.call(opt_fn, &[Literal::Bool(true)]).unwrap_err();
    assert_eq!(
        (opt_err.code, opt_err.span),
        ("SHK-R001", expected_trap_span)
    );
    assert_same_diagnostic(&base_err, &opt_err);
}

// ---------------------------------------------------------------------------
// 3. Dead Total & MayTrap(Resource) elimination + allocation reduction
// ---------------------------------------------------------------------------

#[test]
fn dead_total_and_resource_allocations_are_eliminated_and_toggleable() {
    // Declare ADTs Point { x: Int, y: Bool } and Opt { Some(Int), None },
    // plus a lifted closure body `lifted(env: env f0, k: Int) -> Int`.
    let point_adt = AdtId(0);
    let opt_adt = AdtId(1);
    let point_ty = IrTy::Adt(point_adt, vec![]);
    let opt_ty = IrTy::Adt(opt_adt, vec![]);
    let lifted_id = FnId(0);
    let env_ty = IrTy::Environment(lifted_id);
    let fn_ty = IrTy::Function(vec![IrTy::Int], Box::new(IrTy::Int), Effects::default());

    let mut lifted = core::Function::new(signature(
        "lifted",
        &[("env", env_ty.clone()), ("k", IrTy::Int)],
        IrTy::Int,
    ));
    lifted.lifted = Some(core::LiftedKind::Lambda);
    lifted.captures = vec![IrTy::Int];
    let lb = lifted.block(
        at(0, 10),
        [(at(0, 3), env_ty.clone()), (at(4, 5), IrTy::Int)],
    );
    lifted.finish(lb, at(0, 10), Exit::Return(lifted.param(lb, 1)));

    // Function 1 (`kernel(x: Int) -> Int`): allocates unused Record, Variant,
    // Array, Environment, Closure (`MayTrap(Resource)`), reads unused Total
    // projections (`Field`, `IsVariant`, `Length`, `Capture`), passes dead
    // allocations across a non-entry block parameter, and returns `x + 1`.
    let mut kernel = core::Function::new(signature("kernel", &[("x", IrTy::Int)], IrTy::Int));
    let b0 = kernel.block(at(10, 80), [(at(17, 18), IrTy::Int)]);
    let b1 = kernel.block(
        at(50, 80),
        [
            (at(50, 52), IrTy::Int),
            (at(53, 56), IrTy::Array(Box::new(IrTy::Int))),
            (at(57, 60), point_ty.clone()),
        ],
    );
    let x = kernel.param(b0, 0);
    let dead_c1 = kernel.emit(b0, at(20, 22), IrTy::Int, Op::Literal(Literal::Int(100)));
    let dead_c2 = kernel.emit(b0, at(23, 27), IrTy::Bool, Op::Literal(Literal::Bool(true)));
    let rec = kernel.emit(
        b0,
        at(28, 35),
        point_ty.clone(),
        Op::Record(vec![(FieldId(0), dead_c1), (FieldId(1), dead_c2)]),
    );
    let _dead_field = kernel.emit(b0, at(36, 39), IrTy::Int, Op::Field(rec, FieldId(0)));
    let var = kernel.emit(
        b0,
        at(40, 45),
        opt_ty,
        Op::Variant(VariantId(0), vec![dead_c1]),
    );
    let _dead_is_var = kernel.emit(b0, at(46, 49), IrTy::Bool, Op::IsVariant(var, VariantId(0)));
    let arr = kernel.emit(
        b0,
        at(50, 55),
        IrTy::Array(Box::new(IrTy::Int)),
        Op::Array(vec![x, dead_c1]),
    );
    let _dead_len = kernel.emit(b0, at(56, 59), IrTy::Int, Op::Length(arr));
    let env = kernel.emit(
        b0,
        at(60, 65),
        env_ty,
        Op::Environment(lifted_id, vec![dead_c1]),
    );
    let _dead_cap = kernel.emit(b0, at(66, 69), IrTy::Int, Op::Capture(env, FieldId(0)));
    let _dead_closure = kernel.emit(b0, at(70, 75), fn_ty, Op::Closure(lifted_id, env));
    kernel.finish(
        b0,
        at(75, 76),
        Exit::Jump(Edge {
            target: b1,
            args: vec![x, arr, rec],
        }),
    );

    let live_x = kernel.param(b1, 0);
    let one = kernel.emit(b1, at(77, 78), IrTy::Int, Op::Literal(Literal::Int(1)));
    let res = kernel.emit(b1, at(76, 79), IrTy::Int, Op::CheckedAdd(live_x, one));
    kernel.finish(b1, at(76, 80), Exit::Return(res));

    for op in [
        &Op::Record(vec![]),
        &Op::Variant(VariantId(0), vec![]),
        &Op::Array(vec![]),
        &Op::Push(ValueId(0), ValueId(0)),
        &Op::Concat(ValueId(0), ValueId(0)),
        &Op::Own(ValueId(0)),
        &Op::Environment(lifted_id, vec![]),
        &Op::Closure(lifted_id, ValueId(0)),
        &Op::MakeDyn {
            value: ValueId(0),
            methods: vec![],
        },
        &Op::Literal(Literal::Unit),
        &Op::Text("式".into()),
        &Op::ByteLength(ValueId(0)),
        &Op::Compare(Compare::Eq, ValueId(0), ValueId(0)),
        &Op::Not(ValueId(0)),
    ] {
        assert!(is_deletable_when_unused(op), "{op:?} must be deletable");
    }
    for op in [
        &Op::CheckedAdd(ValueId(0), ValueId(0)),
        &Op::CheckedSub(ValueId(0), ValueId(0)),
        &Op::CheckedMul(ValueId(0), ValueId(0)),
        &Op::CheckedDiv(ValueId(0), ValueId(0)),
        &Op::CheckedRem(ValueId(0), ValueId(0)),
        &Op::CheckedNeg(ValueId(0)),
        &Op::Index(ValueId(0), ValueId(0)),
        &Op::Update {
            source: ValueId(0),
            index: ValueId(0),
            value: ValueId(0),
        },
        &Op::Call {
            target: Callee::Direct(lifted_id),
            args: vec![],
            effects: Effects::default(),
        },
        &Op::Perform(EffectOpId(0), vec![]),
        &Op::Intrinsic(intrinsic::Intrinsic::StrUpper, vec![ValueId(0)]),
        &Op::Intrinsic(intrinsic::Intrinsic::StrLower, vec![ValueId(0)]),
    ] {
        assert!(
            !is_deletable_when_unused(op),
            "{op:?} must NOT be deletable"
        );
    }

    let program = Program {
        source_file_count: 1,
        modules: vec![named("main", at(0, 0))],
        traits: vec![],
        operations: vec![],
        adts: vec![
            Adt {
                named_variants: Vec::new(),
                module: ModuleId(0),
                item: named("Point", at(0, 1)),
                params: vec![],
                shape: Shape::Record(vec![field("x", IrTy::Int), field("y", IrTy::Bool)]),
                affine: false,
            },
            Adt {
                named_variants: Vec::new(),
                module: ModuleId(0),
                item: named("Opt", at(0, 1)),
                params: vec![],
                shape: Shape::Enum(vec![
                    (named("Some", at(0, 1)), vec![field("0", IrTy::Int)]),
                    (named("None", at(0, 1)), vec![]),
                ]),
                affine: false,
            },
        ],
        functions: vec![lifted, kernel],
        groups: vec![],
    };

    // With all passes enabled: every single unused Resource & Total op and both
    // dead block parameters on `b1` vanish!
    let (opt_prog, report) = optimize_program(&program, &OptConfig::default()).unwrap();
    assert_report_invariants(&report, &OptConfig::default());
    verify(&opt_prog).unwrap();
    assert_eq!(report.before.resource_alloc_ops, 5);
    assert_eq!(report.after.resource_alloc_ops, 0);
    assert_eq!(report.total_delta.resource_alloc_ops, -5);
    assert_eq!(
        opt_prog.functions[1].blocks[0].instructions.len(),
        0,
        "all dead allocations and literals in b0 must be eliminated"
    );
    assert_eq!(
        opt_prog.functions[1].blocks[1].params.len(),
        1,
        "both dead non-entry block parameters on b1 must be pruned"
    );
    assert_eq!(opt_prog.functions[1].blocks[1].instructions.len(), 2);
    assert!(report.after.instruction_count < report.before.instruction_count);
    assert!(report.after.dump_byte_len < report.before.dump_byte_len);

    // SROA independently eliminates the shallow record and variant.
    let no_dve = OptConfig::from_disable_list("dead-value-elim").unwrap();
    assert_eq!(no_dve, OptConfig::default().disable(OptPass::DeadValueElim));
    let (retained_prog, retained_report) = optimize_program(&program, &no_dve).unwrap();
    assert_report_invariants(&retained_report, &no_dve);
    verify(&retained_prog).unwrap();
    assert_eq!(retained_report.after.resource_alloc_ops, 3);
    let (_, both_off) =
        optimize_program(&program, &no_dve.disable(OptPass::EscapeAnalysis)).unwrap();
    assert_eq!(both_off.after.resource_alloc_ops, 5);
}

// ---------------------------------------------------------------------------
// 4. Per-pass individual disable toggles & 8-way differential equivalence
// ---------------------------------------------------------------------------

#[test]
fn all_sixteen_pass_combinations_preserve_verification_and_vm_equivalence() {
    struct Case<'a> {
        name: &'a str,
        program: Program<core::Function>,
        entry: &'a str,
        calls: Vec<(Vec<Literal>, Option<&'a str>)>,
    }

    // Build the parallel-copy swap loop from tests/ir_vm.rs to exercise cycles.
    let swap_prog = {
        let span = at(0, 1);
        let mut f = core::Function::new(signature(
            "swap",
            &[("x", IrTy::Int), ("y", IrTy::Int)],
            IrTy::Int,
        ));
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
        let c2 = f.emit(done, span, IrTy::Int, Op::Literal(Literal::Int(2)));
        let c3 = f.emit(done, span, IrTy::Int, Op::Literal(Literal::Int(3)));
        let five = f.emit(done, span, IrTy::Int, Op::CheckedAdd(c2, c3));
        let r = f.emit(done, span, IrTy::Int, Op::CheckedAdd(b, five));
        f.finish(done, span, Exit::Return(r));
        Program {
            source_file_count: 1,
            modules: vec![named("main", span)],
            traits: vec![],
            operations: vec![],
            adts: vec![],
            functions: vec![f],
            groups: vec![],
        }
    };

    let src_const_guard = "fn f() -> Int { let base = if false { Int.MAX + 1 } else { (1 + 2) + (3 + 4) }; base + 32 }";
    let src_runtime_guard =
        "fn f(flag: Bool) -> Int { if flag { Int.MAX + 1 } else { (1 + 2) + (3 + 4) } }";
    let src_uniform_join =
        "fn f(flag: Bool) -> Int { let k = if flag { 10 + 5 } else { 7 + 8 }; k + 27 }";
    let src_shadow = "fn shadow(x: Int) -> Int {\n  let c = 10\n  let alias = c\n  let folded = alias + 5\n  let y = { let x = x + 1; x + x }\n  y + folded\n}";
    let src_recursion = "fn twice(go: Bool, x: Int) -> Int { if go { twice(false, x + x) } else { x } }\nfn ping(more: Bool, x: Int) -> Int { if more { pong(x + 1) } else { x } }\nfn pong(x: Int) -> Int { ping(false, x + (4 + 6)) }";
    let src_unused_trap =
        "fn f() -> Int { let unused = Int.MAX + 1; 42 }\nfn main() { let r = f() }";
    let src_arg_order = "fn pair(a: Int, b: Int) -> Int { a }\nfn main() { let r = pair(Int.MAX + 1, Int.MAX + 2) }";
    let src_depth_trap =
        "fn spin(x: Int) -> Int { spin(x + 1) }\nfn main() { let unused = spin(0) }";

    let cases = vec![
        Case {
            name: "const_guard",
            program: lowered(src_const_guard),
            entry: "f",
            calls: vec![(vec![], Some(src_const_guard))],
        },
        Case {
            name: "runtime_guard",
            program: lowered(src_runtime_guard),
            entry: "f",
            calls: vec![
                (vec![Literal::Bool(false)], Some(src_runtime_guard)),
                (vec![Literal::Bool(true)], None),
            ],
        },
        Case {
            name: "uniform_join",
            program: lowered(src_uniform_join),
            entry: "f",
            calls: vec![
                (vec![Literal::Bool(false)], Some(src_uniform_join)),
                (vec![Literal::Bool(true)], Some(src_uniform_join)),
            ],
        },
        Case {
            name: "shadow_and_jump_prop",
            program: lowered(src_shadow),
            entry: "shadow",
            calls: vec![(vec![Literal::Int(5)], Some(src_shadow))],
        },
        Case {
            name: "recursion",
            program: lowered(src_recursion),
            entry: "ping",
            calls: vec![
                (
                    vec![Literal::Bool(true), Literal::Int(1)],
                    Some(src_recursion),
                ),
                (
                    vec![Literal::Bool(false), Literal::Int(9)],
                    Some(src_recursion),
                ),
            ],
        },
        Case {
            name: "swap_loop",
            program: swap_prog,
            entry: "swap",
            calls: vec![(vec![Literal::Int(10), Literal::Int(20)], None)],
        },
        Case {
            name: "unused_overflow_trap",
            program: lowered(src_unused_trap),
            entry: "main",
            calls: vec![(vec![], None)],
        },
        Case {
            name: "arg_order_trap",
            program: lowered(src_arg_order),
            entry: "main",
            calls: vec![(vec![], None)],
        },
        Case {
            name: "unused_recursion_depth_trap",
            program: lowered(src_depth_trap),
            entry: "main",
            calls: vec![(vec![], None)],
        },
    ];

    let configs = all_sixteen_configs();
    assert_eq!(configs.len(), 16);

    for case in &cases {
        let base_verified = verify(&case.program).unwrap();
        let base_dump = dump_core(&case.program);
        let base_exe = compile(&base_verified).unwrap();
        let base_fn = base_exe.function(case.entry).unwrap();

        let baseline_outcomes: Vec<_> = case
            .calls
            .iter()
            .map(|(args, src)| {
                let res = base_exe.call(base_fn, args);
                if let (Ok(val), Some(src)) = (&res, src) {
                    let formatted_args: Vec<_> = args.iter().copied().map(show_literal).collect();
                    let expr = format!("{}({})", case.entry, formatted_args.join(", "));
                    assert_eq!(show_literal(*val), legacy_eval_expr(src, &expr));
                }
                res
            })
            .collect();

        for config in &configs {
            let (opt_prog, report) = optimize_program(&case.program, config)
                .unwrap_or_else(|v| panic!("{} failed under {config:?}: {v:#?}", case.name));
            assert_report_invariants(&report, config);

            if *config == OptConfig::none() {
                assert_eq!(
                    dump_core(&opt_prog),
                    base_dump,
                    "OptConfig::none() must preserve canonical dump verbatim on {}",
                    case.name
                );
            }

            // Idempotence: running the exact same config a second time changes nothing.
            let opt_dump = dump_core(&opt_prog);
            let (second_prog, second_report) = optimize_program(&opt_prog, config).unwrap();
            assert_eq!(dump_core(&second_prog), opt_dump);
            assert!(
                second_report.passes.iter().all(|p| !p.changed),
                "second pass run must reach fixed point for {} under {config:?}",
                case.name
            );

            let opt_verified = verify(&opt_prog).unwrap();
            let opt_exe = compile(&opt_verified).unwrap();
            let opt_fn = opt_exe.function(case.entry).unwrap();

            for ((args, _), expected) in case.calls.iter().zip(&baseline_outcomes) {
                let actual = opt_exe.call(opt_fn, args);
                match (expected, &actual) {
                    (Ok(exp), Ok(act)) => assert_eq!(
                        exp, act,
                        "value mismatch on {}({args:?}) under {config:?}",
                        case.name
                    ),
                    (Err(exp_d), Err(act_d)) => assert_same_diagnostic(exp_d, act_d),
                    _ => panic!(
                        "outcome mismatch on {}({args:?}) under {config:?}: expected {expected:?}, got {actual:?}",
                        case.name
                    ),
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// 5. CLI/env disable list parsing, SwitchCase implicit payload safety,
//    timed execution comparison, unverified rejection, and portable guard
// ---------------------------------------------------------------------------

#[test]
fn pass_disable_list_parsing_and_unverified_rejection() {
    assert_eq!(OPT_DISABLE_ENV, "SHIKI_OPT_DISABLE");
    for pass in OptPass::ALL {
        assert_eq!(pass.name().parse::<OptPass>(), Ok(pass));
        let single = OptConfig::from_disable_list(pass.name()).unwrap();
        assert!(!single.is_enabled(pass));
        for other in OptPass::ALL {
            if other != pass {
                assert!(single.is_enabled(other));
            }
        }
    }

    assert_eq!(OptConfig::from_disable_list("").unwrap(), OptConfig::all());
    assert_eq!(
        OptConfig::from_disable_list("none").unwrap(),
        OptConfig::all()
    );
    assert_eq!(
        OptConfig::from_disable_list("all").unwrap(),
        OptConfig::none()
    );
    assert_eq!(
        OptConfig::from_disable_list(" * ").unwrap(),
        OptConfig::none()
    );
    assert_eq!(
        "escape_analysis".parse::<OptPass>(),
        Ok(OptPass::EscapeAnalysis)
    );
    assert_eq!(
        OptConfig::from_disable_list("escape_analysis").unwrap(),
        OptConfig::default().disable(OptPass::EscapeAnalysis)
    );
    assert_eq!(
        OptConfig::from_disable_list(
            "inline, tail-rec, const-fold, dce, fusion, bce, escape, rc-elision, reuse, slot-compression, composite-calls, heap-calls"
        )
        .unwrap(),
        OptConfig::none()
    );
    assert_eq!(
        OptConfig::from_disable_list("dce").unwrap(),
        OptConfig::default()
            .disable(OptPass::UnreachableBlocks)
            .disable(OptPass::DeadValueElim)
    );
    for name in ["reuse", "perceus-reuse"] {
        let config = OptConfig::from_disable_list(name).unwrap();
        assert!(config.rc_elision && !config.reuse);
        assert!(OptPass::ALL.iter().all(|p| config.is_enabled(*p)));
    }
    let err = OptConfig::from_disable_list("const-fold,unknown-pass").unwrap_err();
    assert_eq!(err.token, "unknown-pass");
    assert!(err.to_string().contains("unknown-pass"));

    // Invalid input IR must be rejected by pre-pass `ir::verify` even when
    // every optimization pass is disabled (`OptConfig::none()`).
    let mut bad_fn = core::Function::new(signature("bad", &[], IrTy::Int));
    let _open_block = bad_fn.block(at(0, 5), []);
    let bad_prog = Program {
        source_file_count: 1,
        modules: vec![named("main", at(0, 0))],
        traits: vec![],
        operations: vec![],
        adts: vec![],
        functions: vec![bad_fn],
        groups: vec![],
    };
    let violations = optimize_program(&bad_prog, &OptConfig::none()).unwrap_err();
    assert_eq!(violations.len(), 1);
    assert_eq!(violations[0].kind, ViolationKind::MissingTerminator);
}

#[test]
fn switch_implicit_payload_params_survive_while_unused_explicit_args_are_pruned() {
    // enum E { Some(Int), None }
    let e_ty = IrTy::Adt(AdtId(0), vec![]);
    let span = at(0, 20);
    let mut f = core::Function::new(signature("match_ignore", &[("e", e_ty.clone())], IrTy::Int));
    let entry = f.block(span, [(span, e_ty)]);
    // `some` has 1 implicit payload param (`Int`) + 1 explicit param (`Bool`),
    // neither of which is read by `Return(const 99)`.
    let some = f.block(span, [(span, IrTy::Int), (span, IrTy::Bool)]);
    let none = f.block(span, []);
    let dead_flag = f.emit(entry, span, IrTy::Bool, Op::Literal(Literal::Bool(true)));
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
                        args: vec![dead_flag],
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
    let c99 = f.emit(some, span, IrTy::Int, Op::Literal(Literal::Int(99)));
    f.finish(some, span, Exit::Return(c99));
    let c0 = f.emit(none, span, IrTy::Int, Op::Literal(Literal::Int(0)));
    f.finish(none, span, Exit::Return(c0));

    let prog = Program {
        source_file_count: 1,
        modules: vec![named("main", span)],
        traits: vec![],
        operations: vec![],
        adts: vec![Adt {
            named_variants: Vec::new(),
            module: ModuleId(0),
            item: named("E", span),
            params: vec![],
            shape: Shape::Enum(vec![
                (named("Some", span), vec![field("0", IrTy::Int)]),
                (named("None", span), vec![]),
            ]),
            affine: false,
        }],
        functions: vec![f],
        groups: vec![],
    };

    let (opt_prog, report) = optimize_program(&prog, &OptConfig::default()).unwrap();
    verify(&opt_prog).unwrap();
    // Explicit `Bool` param + `dead_flag` literal removed, implicit `Int` payload param kept!
    assert_eq!(opt_prog.functions[0].blocks[1].params.len(), 1);
    assert_eq!(opt_prog.functions[0].blocks[1].params[0].ty, IrTy::Int);
    assert_eq!(report.after.block_param_count, 2);
    assert!(opt_prog.functions[0].blocks[0].instructions.is_empty());
}

#[test]
fn timed_execution_comparison_populates_compile_and_exec_ns() {
    let src = "fn compute(flag: Bool) -> Int {\n  let a = (1 + 2) + (3 + 4)\n  let b = if false { Int.MAX + 1 } else { (10 + 20) + (30 + 40) }\n  if flag { a + b } else { b }\n}\n";
    let base = lowered(src);
    let base_v = verify(&base).unwrap();
    let (opt_prog, report) = optimize(&base_v, &OptConfig::default()).unwrap();
    let opt_v = verify(&opt_prog).unwrap();
    let fn_id = FnId(0);

    let timed =
        compare_timed_execution(&base_v, &opt_v, report, fn_id, &[Literal::Bool(true)], 200)
            .unwrap();

    assert_eq!(timed.before_outcome.unwrap(), Literal::Int(110));
    assert_eq!(timed.after_outcome.unwrap(), Literal::Int(110));
    assert!(timed.report.total_delta.block_count < 0);
    assert!(timed.report.total_delta.instruction_count < 0);
    assert!(timed.report.total_delta.dump_byte_len < 0);
    assert_eq!(
        timed.report.before,
        IrMetrics {
            compile_and_exec_ns: timed.report.before.compile_and_exec_ns,
            ..IrMetrics::collect(&base)
        }
    );
    #[cfg(not(target_family = "wasm"))]
    {
        assert!(timed.report.before.compile_and_exec_ns > 0);
        assert!(timed.report.after.compile_and_exec_ns > 0);
    }
    println!(
        "compute metrics: blocks {} -> {} ({:+}), insts {} -> {} ({:+}), dump_bytes {} -> {} ({:+}), exec_ns {} -> {} ({:+})",
        timed.report.before.block_count,
        timed.report.after.block_count,
        timed.report.total_delta.block_count,
        timed.report.before.instruction_count,
        timed.report.after.instruction_count,
        timed.report.total_delta.instruction_count,
        timed.report.before.dump_byte_len,
        timed.report.after.dump_byte_len,
        timed.report.total_delta.dump_byte_len,
        timed.report.before.compile_and_exec_ns,
        timed.report.after.compile_and_exec_ns,
        timed.report.total_delta.compile_and_exec_ns,
    );
}

#[test]
fn opt_sources_avoid_unordered_or_physical_state() {
    for source in [
        include_str!("../src/ir/opt/mod.rs"),
        include_str!("../src/ir/opt/const_fold.rs"),
        include_str!("../src/ir/opt/dce.rs"),
        include_str!("../src/ir/opt/escape.rs"),
        include_str!("../src/ir/opt/metrics.rs"),
    ] {
        for line in source
            .lines()
            .filter(|line| !line.trim_start().starts_with("//"))
        {
            for forbidden in [
                "shiki_cli",
                "HashMap",
                "HashSet",
                "*const",
                "*mut",
                "Pointer",
                "as_ptr",
            ] {
                assert!(!line.contains(forbidden), "{line}");
            }
        }
    }
}

// ---------------------------------------------------------------------------
// 6. Phase 1c regressions: SCCP loop induction, unwind/defer/errdefer + new Ops,
//    and SHIKI_OPT_DISABLE / prepare_main pipeline integration
// ---------------------------------------------------------------------------

#[test]
fn sccp_loop_induction_variable_is_not_misfolded() {
    // Explicit CFG: `b0 -> b1(0)`, header `b1(i)` checks `i < 10`, back-edge
    // `b2 -> b1(i + 1)`, exit `b3 -> return i`. SCCP must widen `i` from
    // `Const(0)` to `Bottom` across the back-edge and return `10`, never `0`.
    let s = at(0, 20);
    let mut f = core::Function::new(signature("loop_to_ten", &[], IrTy::Int));
    let b0 = f.block(s, []);
    let b1 = f.block(s, [(s, IrTy::Int)]);
    let b2 = f.block(s, []);
    let b3 = f.block(s, []);

    let zero = f.emit(b0, s, IrTy::Int, Op::Literal(Literal::Int(0)));
    f.finish(
        b0,
        s,
        Exit::Jump(Edge {
            target: b1,
            args: vec![zero],
        }),
    );

    let i = f.param(b1, 0);
    let ten = f.emit(b1, s, IrTy::Int, Op::Literal(Literal::Int(10)));
    let cond = f.emit(b1, s, IrTy::Bool, Op::Compare(Compare::Lt, i, ten));
    f.finish(
        b1,
        s,
        Exit::Branch {
            condition: cond,
            then_: Edge {
                target: b2,
                args: vec![],
            },
            else_: Edge {
                target: b3,
                args: vec![],
            },
        },
    );

    let one = f.emit(b2, s, IrTy::Int, Op::Literal(Literal::Int(1)));
    let next = f.emit(b2, s, IrTy::Int, Op::CheckedAdd(i, one));
    f.finish(
        b2,
        s,
        Exit::Jump(Edge {
            target: b1,
            args: vec![next],
        }),
    );
    f.finish(b3, s, Exit::Return(i));

    let manual_prog = Program {
        source_file_count: 1,
        modules: vec![named("main", s)],
        traits: vec![],
        operations: vec![],
        adts: vec![],
        functions: vec![f],
        groups: vec![],
    };

    let while_src = "fn loop_to_ten() -> Int {\n  let mut i = 0\n  while i < 10 {\n    i = i + 1\n  }\n  i\n}\n";
    let lowered_while = lowered(while_src);
    assert_eq!(legacy_eval_expr(while_src, "loop_to_ten()"), "10");

    for prog in [&manual_prog, &lowered_while] {
        for cfg in all_sixteen_configs() {
            let (opt_prog, report) = optimize_program(prog, &cfg).unwrap();
            assert_report_invariants(&report, &cfg);
            let verified = verify(&opt_prog).unwrap();
            let exe = compile(&verified).unwrap();
            let fn_id = exe.function("loop_to_ten").unwrap();
            assert_eq!(
                exe.call(fn_id, &[]).unwrap(),
                Literal::Int(10),
                "loop induction variable mis-folded under {cfg:?}:\n{}",
                dump_core(&opt_prog)
            );
        }
    }
}

#[test]
fn phase1c_unwind_cleanup_and_new_ops_preserved_across_all_configs() {
    let run_legacy = |src: &str| -> (String, Result<(), Diagnostic>) {
        let ast = parse(src).unwrap();
        let checked = check(&ast).unwrap();
        let mut out = Vec::new();
        let res = checked.run(&mut out).map(|_| ());
        (String::from_utf8(out).unwrap(), res)
    };
    let run_core_program =
        |prog: &Program<core::Function>| -> (String, Result<Literal, Diagnostic>) {
            let verified = verify(prog).unwrap();
            let exe = compile(&verified).unwrap();
            let main = ["main", "@::main"]
                .iter()
                .find_map(|n| exe.function(n))
                .unwrap();
            let mut captured = String::new();
            let res = exe.call_with(main, &[], &mut |_stderr, text| {
                captured.push_str(text);
                Ok(())
            });
            (captured, res)
        };

    // 6a. Normal execution with `defer`, `errdefer`, `dyn Trait` (`MakeDyn` +
    // bodiless trait declaration), closures (`lifted` + `captures`), generics
    // (`instance`), `CheckedSub`/`CheckedMul`/`CheckedRem`/`CheckedNeg`,
    // `Compare`, `Not`, `Text` `.len()` / `.byte_len()`, and dead allocations
    // (`Push`, `Concat`, `Array`, `MakeDyn`), plus a dead `if false` arm with
    // its own `defer` cleanup handler (whose `Exit::Resume` block must be
    // eliminated together with the dead arm!).
    let ok_src = r#"trait Tag {
  fn tag(self: Self) -> Int
}
impl Tag for Int {
  fn tag(self: Self) -> Int { self + 1 }
}
fn id[T](x: T) -> T { x }
fn work(n: Int) -> Int effects { Console } {
  defer { println(100 + (9 - 4)) }
  errdefer { println(999) }
  let dead_arr = [1, 2].push(3)
  let dead_str = "ab" + "cd"
  let dead_dyn: dyn Tag = 7
  let folded_branch = if !(6 * 7 == 42 && 17 % 5 == 2 && -(-3) == 3) {
    defer { println(888) }
    Int.MAX + 1
  } else {
    "式abc".len() + "式abc".byte_len()
  }
  let scale = 3
  let clos = fn(x: Int) -> Int { x * scale - 2 }
  let live_dyn: dyn Tag = id(n)
  clos(live_dyn.tag()) + folded_branch
}
fn main() effects { Console } {
  println(work(4))
}
"#;
    let base_ok = lowered(ok_src);
    let (legacy_ok_out, legacy_ok_res) = run_legacy(ok_src);
    assert!(legacy_ok_res.is_ok());
    assert_eq!(legacy_ok_out, "105\n23\n");

    let (_opt_ok_all, ok_report) = optimize_program(&base_ok, &OptConfig::default()).unwrap();
    assert!(
        ok_report.after.resource_alloc_ops < ok_report.before.resource_alloc_ops,
        "dead Array/Push/Concat/MakeDyn allocations must be eliminated: {ok_report:?}"
    );
    assert!(
        ok_report.after.block_count < ok_report.before.block_count,
        "dead branch and its orphaned defer handler must be eliminated: {ok_report:?}"
    );

    for cfg in all_sixteen_configs() {
        let (opt_prog, report) = optimize_program(&base_ok, &cfg).unwrap();
        assert_report_invariants(&report, &cfg);
        let (core_out, core_res) = run_core_program(&opt_prog);
        assert_eq!(core_res.unwrap(), Literal::Unit);
        assert_eq!(core_out, legacy_ok_out, "stdout mismatch under {cfg:?}");
    }

    // 6b. `SHK-R001` trap under `defer` + `errdefer` (`CheckedSub` / `CheckedMul`
    // overflow) AND `SHK-R007` out-of-bounds array index under `defer` + `errdefer`,
    // plus `Int.MIN % -1` and `-Int.MIN` overflow preservation.
    let r001_src = "fn boom(flag: Bool) -> Int effects { Console } {\n  defer { println(10) }\n  errdefer { println(20) }\n  let dead = [10, 20].push(30)\n  if flag { Int.MIN - 1 } else { 42 }\n}\nfn main() effects { Console } {\n  println(boom(true))\n}\n";
    let r001_rem_src = "fn rem_min() -> Int effects { Console } {\n  defer { println(1) }\n  errdefer { println(2) }\n  Int.MIN % -1\n}\nfn main() effects { Console } {\n  println(rem_min())\n}\n";
    let r001_neg_src = "fn neg_min() -> Int effects { Console } {\n  defer { println(3) }\n  errdefer { println(4) }\n  -Int.MIN\n}\nfn main() effects { Console } {\n  println(neg_min())\n}\n";
    let r007_src = "fn oob(n: Int) -> Int effects { Console } {\n  defer { println(30) }\n  errdefer { println(40) }\n  let dead = [1, 2].push(3)\n  let xs = [7, 8]\n  xs[n + 1]\n}\nfn main() effects { Console } {\n  println(oob(4))\n}\n";

    for (label, trap_src, expected_code, needle) in [
        ("sub_overflow", r001_src, "SHK-R001", "Int.MIN - 1"),
        ("rem_min_overflow", r001_rem_src, "SHK-R001", "Int.MIN % -1"),
        ("neg_min_overflow", r001_neg_src, "SHK-R001", "-Int.MIN"),
        ("index_oob", r007_src, "SHK-R007", "n + 1"),
    ] {
        let base_prog = lowered(trap_src);
        let (legacy_out, legacy_res) = run_legacy(trap_src);
        let legacy_diag = legacy_res.expect_err(label);
        assert_eq!(legacy_diag.code, expected_code, "{label}");
        assert_eq!(legacy_diag.span, site(trap_src, needle), "{label}");
        assert!(!legacy_out.is_empty(), "{label} must run cleanup prints");

        for cfg in all_sixteen_configs() {
            let (opt_prog, report) = optimize_program(&base_prog, &cfg).unwrap();
            assert_report_invariants(&report, &cfg);
            let (core_out, core_res) = run_core_program(&opt_prog);
            let core_diag = core_res.expect_err(label);
            assert_eq!(core_out, legacy_out, "{label} cleanup stdout under {cfg:?}");
            assert_same_diagnostic(&legacy_diag, &core_diag);
        }
    }
}

const ENV_PROBE_MARKER: &str = "SHIKI_IR_OPT_SUBPROCESS_PROBE";

#[test]
fn opt_config_from_env_and_prepare_main_pipeline_integration() {
    let src = "fn main() effects { Console } {\n  let dead = [1, 2].push(3)\n  let v = if false { Int.MAX + 1 } else { (10 + 20) * 2 - 18 }\n  println(v)\n}\n";
    let ast = parse(src).unwrap();
    let checked = check(&ast).unwrap();
    let raw_lowered = lower_checked_to_core(&checked).unwrap();
    let raw_dump = dump_core(&raw_lowered);

    // Subprocess worker mode: exercises `OptConfig::from_env()` and `prepare_main`
    // directly against the child process's real `SHIKI_OPT_DISABLE` env var.
    if let Ok(mode) = std::env::var(ENV_PROBE_MARKER) {
        match mode.as_str() {
            "default" => {
                assert_eq!(OptConfig::from_env().unwrap(), OptConfig::default());
                let prepared = prepare_main(&checked).unwrap();
                let opt_dump = dump_core(prepared.program());
                assert!(opt_dump.len() < raw_dump.len());
                assert!(opt_dump.contains("const 42 [total]"), "{opt_dump}");
                assert!(!opt_dump.contains("push "), "{opt_dump}");
                let mut out = String::new();
                prepared
                    .run_with(&mut |_, text| {
                        out.push_str(text);
                        Ok(())
                    })
                    .unwrap();
                assert_eq!(out, "42\n");
            }
            "disable_all" => {
                assert_eq!(OptConfig::from_env().unwrap(), OptConfig::none());
                let prepared = prepare_main(&checked).unwrap();
                assert_eq!(dump_core(prepared.program()), raw_dump);
                let mut out = String::new();
                prepared
                    .run_with(&mut |_, text| {
                        out.push_str(text);
                        Ok(())
                    })
                    .unwrap();
                assert_eq!(out, "42\n");
            }
            "invalid" => {
                let err = OptConfig::from_env().unwrap_err();
                assert_eq!(err.token, "not-a-real-pass");
                let prep_err = prepare_main(&checked).err().expect("must reject bad env");
                assert_eq!(prep_err.feature, "invalid SHIKI_OPT_DISABLE");
            }
            other => panic!("unexpected probe mode {other}"),
        }
        return;
    }

    // Direct API check via `prepare_main_with_config`.
    let unopt_main = prepare_main_with_config(&checked, &OptConfig::none()).unwrap();
    let opt_main = prepare_main_with_config(&checked, &OptConfig::default()).unwrap();
    assert_eq!(dump_core(unopt_main.program()), raw_dump);
    assert!(dump_core(opt_main.program()).len() < raw_dump.len());

    // Isolated subprocess checks for unset, empty, `all`, and invalid `SHIKI_OPT_DISABLE`.
    let exe = std::env::current_exe().unwrap();
    for (mode, env_val) in [
        ("default", None),
        ("default", Some("")),
        ("disable_all", Some("all")),
        ("invalid", Some("not-a-real-pass")),
    ] {
        let mut cmd = std::process::Command::new(&exe);
        cmd.args([
            "--exact",
            "opt_config_from_env_and_prepare_main_pipeline_integration",
            "--nocapture",
        ])
        .env(ENV_PROBE_MARKER, mode);
        match env_val {
            Some(v) => {
                cmd.env(OPT_DISABLE_ENV, v);
            }
            None => {
                cmd.env_remove(OPT_DISABLE_ENV);
            }
        }
        let out = cmd.output().unwrap();
        assert!(
            out.status.success(),
            "subprocess probe ({mode}, {env_val:?}) failed:\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

#[test]
fn unused_handler_and_trap_text_survive_optimization() {
    let program = lowered(
        "effect Ask(x: Int) -> Int
fn body() -> Int effects { Ask } { Ask(3) }
fn main() { let unused = Ask.handle(body, fn(x: Int) { x + 1 }) }",
    );
    let (optimized, _) = optimize_program(&program, &OptConfig::default()).unwrap();
    verify(&optimized).unwrap();
    assert!(
        optimized
            .functions
            .iter()
            .flat_map(|f| &f.blocks)
            .flat_map(|b| &b.instructions)
            .any(|i| matches!(i.op, Op::Handle(..)))
    );
    assert!(!is_deletable_when_unused(&Op::Intrinsic(
        intrinsic::Intrinsic::TrapText,
        vec![ValueId(0)]
    )));
}

/// Repeated-read elimination looks names up along the only predecessor of each
/// block. Blocks that the entry cannot reach may be their own ancestors, and
/// stay in the program when unreachable-block elimination is off (#655).
#[test]
fn repeated_read_elimination_ends_on_an_unreachable_cycle() {
    let row = IrTy::Array(Box::new(IrTy::Int));
    let grid = IrTy::Array(Box::new(row.clone()));
    let s = at(0, 6);
    let program = |length: usize| {
        let mut f = core::Function::new(signature("f", &[("g", grid.clone())], row.clone()));
        let entry = f.block(s, [(s, grid.clone())]);
        let cycle: Vec<_> = (0..length).map(|_| f.block(s, [])).collect();
        let g = f.param(entry, 0);
        let read = |f: &mut core::Function, b| {
            let zero = f.emit(b, s, IrTy::Int, Op::Literal(Literal::Int(0)));
            f.emit(b, s, row.clone(), Op::Index(g, zero))
        };
        read(&mut f, entry);
        let result = read(&mut f, entry);
        f.finish(entry, s, Exit::Return(result));
        for (i, &b) in cycle.iter().enumerate() {
            read(&mut f, b);
            let target = cycle[(i + 1) % length];
            let args = vec![];
            f.finish(b, s, Exit::Jump(Edge { target, args }));
        }
        Program {
            source_file_count: 1,
            modules: vec![named("@", s)],
            traits: vec![],
            operations: vec![],
            adts: vec![],
            functions: vec![f],
            groups: vec![],
        }
    };
    let config = OptConfig::all().disable(OptPass::UnreachableBlocks);
    assert!(config.rc_elision);
    for length in 1..=3 {
        let mut program = program(length);
        verify(&program).unwrap();
        // A lookup that never ends must fail this test, not hang the suite.
        let (done, wait) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            verify_native(&mut program, &config).unwrap();
            done.send(program).unwrap();
        });
        let program = wait
            .recv_timeout(std::time::Duration::from_secs(20))
            .unwrap_or_else(|e| panic!("a cycle of {length} blocks: {e}"));
        let blocks = &program.functions[0].blocks;
        assert_eq!(blocks.len(), length + 1, "the cycle must reach the pass");
        // The two reads of the entry still merge.
        let entry = blocks[0].instructions.iter();
        let reads = entry.filter(|i| matches!(i.op, Op::Index(..)));
        assert_eq!(reads.count(), 1);
    }
}

/// Issue #1148: constants fold to exactly what the operation computes, and an
/// operation that can fail, or whose result is not finite, stays.
#[cfg(not(target_family = "wasm"))]
#[test]
fn constants_fold_to_the_value_of_the_operation() {
    use shiki_interpreter::native_codegen::jit;
    let native = |src: &str| {
        let ast = parse(src).unwrap();
        let checked = check(&ast).unwrap();
        lower_checked_to_core_with(&checked, Extensions::NATIVE).unwrap()
    };
    let call = |p: &Program<core::Function>| {
        let jit = jit::compile_verified(&verify(p).unwrap()).unwrap();
        jit.call(jit.function("run").unwrap(), None)
    };
    // (expression of a: Int = 5, b: Bool = true; left alone)
    for (expr, ty, stays) in [
        ("'a' < 'b'", "Bool", false),
        ("'é' == 'e'", "Bool", false),
        ("a + 0 - 0", "Int", false),
        ("0 + a * 1 / 1", "Int", false),
        ("a * 0", "Int", false),
        ("0 - a", "Int", true),
        ("a / 5", "Int", true),
        ("!(!b)", "Bool", false),
        ("\"ab\" + (\"\" + \"é\")", "String", false),
        ("match Some(3) { Some(n) => n, None => 9 }", "Int", false),
    ] {
        let raw = native(&format!(
            "fn f(a: Int, b: Bool) -> {ty} {{ {expr} }}\nfn run() -> {ty} {{ f(5, true) }}"
        ));
        let config = OptConfig::none()
            .enable(OptPass::ConstFold)
            .enable(OptPass::UnreachableBlocks)
            .enable(OptPass::DeadValueElim);
        let (p, _) = optimize_program(&raw, &config).unwrap();
        let left = p.functions[0]
            .blocks
            .iter()
            .flat_map(|b| &b.instructions)
            .any(|i| !matches!(i.op, Op::Literal(_) | Op::Text(_) | Op::Variant(..)));
        assert_eq!(left, stays, "{expr}\n{}", dump_core(&p));
        if ty != "String" {
            assert_eq!(call(&raw).unwrap(), call(&p).unwrap(), "{expr}");
        }
    }
    // An overflow and a division by zero still fail.
    for (expr, code) in [
        ("Int.MAX + 1", "SHK-R001"),
        ("0 / 0", "SHK-R002"),
        ("Int.MIN / -1", "SHK-R001"),
        ("(1 / 0) * 0", "SHK-R002"),
    ] {
        let raw = native(&format!("fn run() -> Int {{ {expr} }}"));
        let (p, _) = optimize_program(&raw, &OptConfig::all()).unwrap();
        let [before, after] = [&raw, &p].map(|p| call(p).unwrap_err());
        assert_eq!(after.code, code, "{expr}");
        assert_same_diagnostic(&before, &after);
    }
}

/// The same for F64 and the bit operations, whose operators the seed frontend
/// does not lower. The folded bits must be those that the backend computes.
#[cfg(not(target_family = "wasm"))]
#[test]
fn float_constants_fold_bit_for_bit() {
    use intrinsic::Intrinsic;
    use shiki_interpreter::native_codegen::jit;
    let s = Span::default();
    let run = |ty: &IrTy, op: &dyn Fn(ValueId, ValueId) -> Op, x: f64, y: f64, fold: bool| {
        let mut p = lowered("fn main() {}");
        let mut f = core::Function::new(signature(
            "test",
            &[],
            if *ty == IrTy::F64 {
                IrTy::Int
            } else {
                ty.clone()
            },
        ));
        let b = f.block(s, []);
        let mut float = |x: f64| f.emit(b, s, IrTy::F64, Op::Literal(Literal::F64(x.to_bits())));
        let (x, y) = (float(x), float(y));
        let mut v = f.emit(b, s, ty.clone(), op(x, y));
        // The entry of the JIT returns no F64.
        if *ty == IrTy::F64 {
            v = f.emit(b, s, IrTy::Int, Op::Intrinsic(Intrinsic::F64Bits, vec![v]));
        }
        f.finish(b, s, Exit::Return(v));
        p.functions.push(f);
        if fold {
            let config = OptConfig::none().enable(OptPass::ConstFold);
            p = optimize_program(&p, &config).unwrap().0;
        }
        let folded = matches!(p.functions[1].blocks[0].instructions[2].op, Op::Literal(_));
        let jit = jit::compile_verified(&verify(&p).unwrap()).unwrap();
        (
            folded,
            jit.call(jit.function("test").unwrap(), None).unwrap(),
        )
    };
    let values = [
        0.0,
        -0.0,
        1.5,
        -3.0,
        0.1,
        f64::MIN_POSITIVE / 8.0,
        -5.0e-324,
        f64::MAX,
        f64::INFINITY,
        f64::NAN,
    ];
    for x in values {
        for y in values {
            for op in [
                Intrinsic::F64Add,
                Intrinsic::F64Sub,
                Intrinsic::F64Mul,
                Intrinsic::F64Div,
            ] {
                let make = |x, y| Op::Intrinsic(op, vec![x, y]);
                let (_, plain) = run(&IrTy::F64, &make, x, y, false);
                let (folded, value) = run(&IrTy::F64, &make, x, y, true);
                assert_eq!(value, plain, "{x:?} {op:?} {y:?}");
                let Literal::Int(bits) = plain else {
                    panic!("{plain:?}")
                };
                assert_eq!(
                    folded,
                    f64::from_bits(bits as u64).is_finite(),
                    "{x:?} {op:?} {y:?}"
                );
            }
            for (op, holds) in [
                (Compare::Eq, x == y),
                (Compare::Ne, x != y),
                (Compare::Lt, x < y),
                (Compare::Le, x <= y),
                (Compare::Gt, x > y),
                (Compare::Ge, x >= y),
            ] {
                let make = |x, y| Op::Compare(op, x, y);
                let (_, plain) = run(&IrTy::Bool, &make, x, y, false);
                let (folded, value) = run(&IrTy::Bool, &make, x, y, true);
                assert_eq!((folded, &value), (true, &plain), "{x:?} {op:?} {y:?}");
                assert_eq!(value, Literal::Bool(holds));
            }
        }
    }
    let words = [0, 1, -1, 12, 63, 64, i64::MIN, i64::MAX];
    for x in words {
        for y in words {
            for op in [
                Intrinsic::IntBitAnd,
                Intrinsic::IntBitOr,
                Intrinsic::IntBitXor,
                Intrinsic::IntShl,
                Intrinsic::IntShr,
            ] {
                if matches!(op, Intrinsic::IntShl | Intrinsic::IntShr) && !(0..64).contains(&y) {
                    continue;
                }
                let [(_, plain), (folded, value)] = [false, true].map(|fold| {
                    let mut p = lowered("fn main() {}");
                    let mut f = core::Function::new(signature("test", &[], IrTy::Int));
                    let b = f.block(s, []);
                    let mut int = |x| f.emit(b, s, IrTy::Int, Op::Literal(Literal::Int(x)));
                    let args = vec![int(x), int(y)];
                    let v = f.emit(b, s, IrTy::Int, Op::Intrinsic(op, args));
                    f.finish(b, s, Exit::Return(v));
                    p.functions.push(f);
                    if fold {
                        let config = OptConfig::none().enable(OptPass::ConstFold);
                        p = optimize_program(&p, &config).unwrap().0;
                    }
                    let last = &p.functions[1].blocks[0].instructions[2].op;
                    let folded = matches!(last, Op::Literal(_));
                    let jit = jit::compile_verified(&verify(&p).unwrap()).unwrap();
                    let value = jit.call(jit.function("test").unwrap(), None);
                    (folded, value.unwrap())
                });
                assert_eq!((folded, value), (true, plain), "{x} {op:?} {y}");
            }
        }
    }
}
