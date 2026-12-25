//! ADR 0282. Compare the same checked source on the evaluator and Core.
use shiki_interpreter::{
    check,
    ir::{
        core::{Callee, Compare, Edge, Exit, Op},
        opt::{OptConfig, OptPass, bounds::proven_in_bounds, optimize, optimize_program},
        *,
    },
};
use shiki_syntax::{Span, parse};

#[allow(dead_code)]
#[path = "../../shiki-cli/src/allocations.rs"]
mod allocations;

fn lowered(src: &str) -> Program<core::Function> {
    let ast = parse(src).unwrap();
    lower_checked_to_core(&check(&ast).unwrap()).unwrap()
}
fn pushes(p: &Program<core::Function>) -> usize {
    p.functions
        .iter()
        .flat_map(|f| &f.blocks)
        .flat_map(|b| &b.instructions)
        .filter(|i| matches!(i.op, Op::Push(..)))
        .count()
}
fn compare(src: &str, expected: usize, trap: Option<&str>) {
    let ast = parse(src).unwrap();
    let checked = check(&ast).unwrap();
    let mut legacy = vec![];
    let err = checked.run(&mut legacy).err();
    assert_eq!(err.as_ref().map(|e| e.code), trap);
    for disabled in [
        "",
        "fusion",
        "bce",
        "iterator-fusion,bounds-check-elim",
        "all",
    ] {
        let cfg = OptConfig::from_disable_list(disabled).unwrap();
        let main = prepare_main_with_config(&checked, &cfg).unwrap();
        let mut out = vec![];
        let actual = main
            .run_with(&mut |_, s| {
                out.extend_from_slice(s.as_bytes());
                Ok(())
            })
            .err();
        assert_eq!(out, legacy);
        assert_eq!(
            actual.as_ref().map(|e| (e.code, e.span)),
            err.as_ref().map(|e| (e.code, e.span))
        );
        let n = if !cfg.is_enabled(OptPass::IteratorFusion) && expected == 1 {
            2
        } else {
            expected
        };
        assert_eq!(pushes(main.program()), n, "{}", dump_core(main.program()));
    }
}
#[test]
fn eager_boundaries() {
    for base in ["[1,0,2]", "[1,0,2].as_slice()"] {
        for stage in ["filter(fn(x:Int){x>0})", "map(fn(x:Int){x>0})"] {
            compare(
                &format!(
                    "fn main() effects {{ Console }} {{ let a={base}.iter().map(fn(x:Int){{x}}).collect().iter().{stage}.collect(); println(a.len()) }}"
                ),
                1,
                None,
            );
        }
    }
    compare(
        "fn main() effects { Console } { let mid=[1,0].iter().map(fn(x:Int){x}).collect(); let a=mid.iter().filter(fn(x:Int){x>0}).collect(); println(mid.len()+a.len()) }",
        2,
        None,
    );
}
#[test]
fn failure_order() {
    compare(
        "fn main() effects { Console } { println(7); let a=[1,0].iter().map(fn(x:Int){1/x}).collect().iter().filter(fn(x:Int){1/(x-1)>0}).collect(); println(a.len()) }",
        2,
        Some("SHK-R002"),
    );
    // Iterator callbacks require the empty effect row, even with Console in main.
    let ast=parse("fn main() effects { Console } { let a=[1,0].iter().map(fn(x:Int) effects { Console } {println(x); x}).collect() }").unwrap();
    assert!(check(&ast).is_err());
}
#[test]
fn ranges() {
    for (range, access) in [
        ("0..<a.len()", "b[i]"),
        ("0..=a.len()", "a[i]"),
        ("-1..<a.len()", "a[i]"),
    ] {
        let src = format!(
            "fn test(a:Array[Int],b:Array[Int]) effects {{ Console }} {{ for i in {range} {{ println({access}) }} }} fn main() effects {{ Console }} {{test([1,2],[3])}}"
        );
        compare(&src, 0, Some("SHK-R007"));
        assert_eq!(
            optimize_program(&lowered(&src), &OptConfig::all())
                .unwrap()
                .1
                .bounds
                .eliminated_bounds_checks,
            0
        );
    }
    let src = "fn main() effects { Console } { println([2,3][1]) }";
    compare(src, 0, None);
    assert_eq!(
        optimize_program(&lowered(src), &OptConfig::all())
            .unwrap()
            .1
            .bounds
            .eliminated_bounds_checks,
        1
    );
}
#[test]
#[ignore = "release measurement; run alone"]
fn measure() {
    let items = (0..1024)
        .map(|n| n.to_string())
        .collect::<Vec<_>>()
        .join(",");
    for (name, body, want) in [
        (
            "pipeline",
            "a.iter().map(fn(x:Int){x}).collect().iter().filter(fn(x:Int){x>0}).collect().len()",
            1023,
        ),
        (
            "sum",
            "let mut s=0; for i in 0..<a.len() { s=s+a[i] }; s",
            523776,
        ),
    ] {
        let p = lowered(&format!(
            "fn work(a:Array[Int])->Int {{ {body} }} fn bench()->Int {{work([{items}])}}"
        ));
        for disabled in ["fusion,bce", "bce", "fusion", ""] {
            let cfg = OptConfig::from_disable_list(disabled).unwrap();
            let (q, r) = optimize_program(&p, &cfg).unwrap();
            let v = verify(&q).unwrap();
            let exe = compile_with_config(&v, &cfg).unwrap();
            let id = exe.function("bench").unwrap();
            let recording = allocations::start();
            let before = allocations::totals();
            let answer = exe.call(id, &[]).unwrap();
            let count = allocations::totals().0 - before.0;
            drop(recording);
            assert_eq!(answer, Literal::Int(want));
            let mut times = vec![];
            for _ in 0..11 {
                let t = std::time::Instant::now();
                let exe = compile_with_config(&v, &cfg).unwrap();
                for _ in 0..20 {
                    assert_eq!(exe.call(id, &[]).unwrap(), answer);
                }
                times.push(t.elapsed().as_nanos());
            }
            times.sort();
            println!(
                "{name} disabled={disabled:?} push={} bce={} alloc={count} sites={} bytes={} ns={}",
                pushes(&q),
                r.bounds.eliminated_bounds_checks,
                r.after.resource_alloc_ops,
                r.after.dump_byte_len,
                times[5]
            );
        }
    }
}

#[test]
fn changing_element_type_and_captured_threshold() {
    compare(
        "fn main() effects { Console } { let limit=1; let a=[2,1,3].iter().map(fn(x:Int){x>limit}).collect().iter().filter(fn(x:Bool){x}).collect(); println(a.len()); println(a[0]) }",
        1,
        None,
    );
}

#[test]
fn counted_loop_proof_and_disable() {
    let src = "fn sum(a:Array[Int])->Int { let mut s=0; for i in 0..<a.len() { s=s+a[i] }; s } fn main() effects { Console } { println(sum([1,2,3])) }";
    compare(src, 0, None);
    let p = lowered(src);
    for enabled in [true, false] {
        let cfg = OptConfig::all().set(OptPass::BoundsCheckElim, enabled);
        let (_, report) = optimize_program(&p, &cfg).unwrap();
        assert_eq!(report.bounds.eliminated_bounds_checks, usize::from(enabled));
    }
}

#[test]
fn console_stages_remain_ordered() {
    // Effectful callbacks can be expressed as explicit eager loops.
    compare(
        "fn first(x:Int)->Int effects { Console } { println(x); x } fn second(x:Int)->Int effects { Console } { println(x+10); x } fn main() effects { Console } { let a=[1,2]; let mut mid:Array[Int]=[]; for i in 0..<a.len() { mid=mid.push(first(a[i])) }; let mut result:Array[Int]=[]; for j in 0..<mid.len() { result=result.push(second(mid[j])) }; println(result.len()) }",
        2,
        None,
    );
}

fn synthetic_span() -> Span {
    Span {
        file: 0,
        start: 0,
        end: 1,
    }
}

fn synthetic_sig(name: &str, params: &[(&str, IrTy)], result: IrTy) -> Signature {
    let s = synthetic_span();
    Signature {
        module: ModuleId(0),
        item: Named {
            name: name.into(),
            span: s,
        },
        params: params
            .iter()
            .map(|(n, ty)| Param {
                item: Named {
                    name: (*n).into(),
                    span: s,
                },
                ty: ty.clone(),
                local: false,
            })
            .collect(),
        result,
        effects: Effects::default(),
    }
}

fn single_module_program(functions: Vec<core::Function>) -> Program<core::Function> {
    Program {
        source_file_count: 1,
        modules: vec![Named {
            name: "@".into(),
            span: synthetic_span(),
        }],
        traits: vec![],
        operations: vec![],
        adts: vec![],
        functions,
        groups: vec![],
    }
}

#[test]
fn unreachable_degenerate_cycle_does_not_panic_and_surgical_removal_keeps_unrelated_dead_blocks() {
    let s = synthetic_span();
    let lifted_id = FnId(0);
    let env_ty = IrTy::Environment(lifted_id);
    let arr_ty = IrTy::Array(Box::new(IrTy::Int));
    let fn_ty = IrTy::Function(vec![IrTy::Int], Box::new(IrTy::Int), Effects::default());

    let mut lifted = core::Function::new(synthetic_sig(
        "id_lambda",
        &[("env", env_ty.clone()), ("x", IrTy::Int)],
        IrTy::Int,
    ));
    lifted.lifted = Some(core::LiftedKind::Lambda);
    let lb = lifted.block(s, [(s, env_ty.clone()), (s, IrTy::Int)]);
    let lx = lifted.param(lb, 1);
    lifted.finish(lb, s, Exit::Return(lx));

    // Unreachable degenerate cycle where `pre == bridge` (b1),
    // `h == second_header` (b2), and `body == consumer` (b3).
    // `ir::verify` treats uses in unreachable blocks as vacuously dominating.
    let mut main_fn = core::Function::new(synthetic_sig("main", &[], IrTy::Int));
    let b0 = main_fn.block(s, []);
    let b1 = main_fn.block(s, []);
    let b2 = main_fn.block(s, [(s, IrTy::Int), (s, arr_ty.clone())]);
    let b3 = main_fn.block(s, []);

    let ans = main_fn.emit(b0, s, IrTy::Int, Op::Literal(Literal::Int(42)));
    main_fn.finish(b0, s, Exit::Return(ans));

    let i = main_fn.param(b2, 0);
    let acc = main_fn.param(b2, 1);

    let env = main_fn.emit(b1, s, env_ty, Op::Environment(lifted_id, vec![]));
    let closure = main_fn.emit(b1, s, fn_ty, Op::Closure(lifted_id, env));
    let len = main_fn.emit(b1, s, IrTy::Int, Op::Length(acc));
    let zero = main_fn.emit(b1, s, IrTy::Int, Op::Literal(Literal::Int(0)));
    let empty = main_fn.emit(b1, s, arr_ty.clone(), Op::Array(vec![]));
    main_fn.finish(
        b1,
        s,
        Exit::Jump(Edge {
            target: b2,
            args: vec![zero, empty],
        }),
    );

    let cmp = main_fn.emit(b2, s, IrTy::Bool, Op::Compare(Compare::Lt, i, len));
    main_fn.finish(
        b2,
        s,
        Exit::Branch {
            condition: cmp,
            then_: Edge {
                target: b3,
                args: vec![],
            },
            else_: Edge {
                target: b1,
                args: vec![],
            },
        },
    );

    let index = main_fn.emit(b3, s, IrTy::Int, Op::Index(acc, i));
    let mapped = main_fn.emit(
        b3,
        s,
        IrTy::Int,
        Op::Call {
            target: Callee::Closure(closure),
            args: vec![index],
            effects: Effects::default(),
        },
    );
    let one = main_fn.emit(b3, s, IrTy::Int, Op::Literal(Literal::Int(1)));
    let next = main_fn.emit(b3, s, IrTy::Int, Op::CheckedAdd(i, one));
    let pushed = main_fn.emit(b3, s, arr_ty, Op::Push(acc, mapped));
    main_fn.finish(
        b3,
        s,
        Exit::Jump(Edge {
            target: b2,
            args: vec![next, pushed],
        }),
    );

    let program = single_module_program(vec![lifted, main_fn]);
    let verified = verify(&program).expect("unreachable cycle is valid Core IR");

    let fusion_only = OptConfig::none().enable(OptPass::IteratorFusion);
    let (after_fusion, fusion_report) = optimize(&verified, &fusion_only).unwrap();
    assert!(!fusion_report.passes[0].changed);
    assert_eq!(after_fusion.functions[1].blocks.len(), 4);

    let no_unreachable = OptConfig::all().disable(OptPass::UnreachableBlocks);
    let (after_no_unreach, _) = optimize(&verified, &no_unreachable).unwrap();
    assert_eq!(after_no_unreach.functions[1].blocks.len(), 4);

    let (after_all, _) = optimize(&verified, &OptConfig::all()).unwrap();
    assert_eq!(after_all.functions[1].blocks.len(), 1);
    let exe = compile(&verify(&after_all).unwrap()).unwrap();
    assert_eq!(exe.call(FnId(1), &[]).unwrap(), Literal::Int(42));

    // Also verify surgical `[h, body]` removal preserves unrelated unreachable
    // blocks when `unreachable-blocks` is disabled.
    let mut fusible = lowered(
        "fn work() -> Int { [1,0,2].iter().map(fn(x:Int){x}).collect().iter().filter(fn(x:Int){x>0}).collect().len() }",
    );
    let work_idx = fusible
        .functions
        .iter()
        .position(|f| f.signature.item.name == "work")
        .unwrap();
    let before_blocks = fusible.functions[work_idx].blocks.len();
    let dead = fusible.functions[work_idx].block(s, []);
    let dead_val =
        fusible.functions[work_idx].emit(dead, s, IrTy::Int, Op::Literal(Literal::Int(9)));
    fusible.functions[work_idx].finish(dead, s, Exit::Return(dead_val));
    assert!(verify(&fusible).is_ok());

    let (fused_keep_dead, _) = optimize_program(&fusible, &no_unreachable).unwrap();
    assert_eq!(pushes(&fused_keep_dead), 1);
    // Only `[h, body]` (2 blocks) were removed; the unrelated `dead` block remains.
    assert_eq!(
        fused_keep_dead.functions[work_idx].blocks.len(),
        before_blocks + 1 - 2
    );
}

#[test]
fn user_defined_iter_map_filter_collect_lowers_and_executes_on_core() {
    let src = "
struct MySeq { a: Int, b: Int }
struct MyTraitSeq { a: Int, b: Int }
struct MyIter { a: Int, b: Int }

trait CustomSeq {
  fn iter(self: Self) -> MyIter
}

impl MySeq {
  fn iter(self: MySeq) -> MyIter {
    MyIter { a: self.a, b: self.b }
  }
}

impl CustomSeq for MyTraitSeq {
  fn iter(self: MyTraitSeq) -> MyIter {
    MyIter { a: self.a, b: self.b }
  }
}

impl MyIter {
  fn map(self: MyIter, f: fn(Int) -> Int) -> MyIter {
    MyIter { a: f(self.a), b: f(self.b) }
  }
  fn filter(self: MyIter, p: fn(Int) -> Bool) -> MyIter {
    MyIter {
      a: if p(self.a) { self.a } else { 0 },
      b: if p(self.b) { self.b } else { 0 },
    }
  }
  fn collect(self: MyIter) -> Array[Int] {
    [self.a, self.b]
  }
}

fn make_seq(seed: Int) -> MySeq {
  let xs = [0, seed, seed + 3].iter().map(fn(v: Int) { v }).collect().iter().filter(fn(v: Int) { v > 0 }).collect()
  MySeq { a: xs[0], b: xs[1] }
}

fn run_generic[S: CustomSeq](s: S, add: Int) -> Array[Int] {
  s.iter().map(fn(x: Int) { x + add }).collect()
}

fn main() effects { Console } {
  let offset = 10
  let mapped = make_seq(2).iter().map(fn(x: Int) { x + offset }).collect()
  let filtered = make_seq(2).iter().filter(fn(x: Int) { x > 3 }).collect()
  let ts = MyTraitSeq { a: 4, b: 7 }
  let via_trait = ts.iter().map(fn(x: Int) { x + 1 }).collect()
  let via_generic = run_generic(ts, 100)
  println(mapped)
  println(filtered)
  println(via_trait)
  println(via_generic)
}
";
    let ast = parse(src).unwrap();
    let checked = check(&ast).unwrap();
    let main = prepare_main(&checked).expect("user-defined iter/map/collect must lower to Core IR");
    let mut core_out = vec![];
    main.run_with(&mut |_, text| {
        core_out.extend_from_slice(text.as_bytes());
        Ok(())
    })
    .unwrap();
    assert_eq!(
        String::from_utf8(core_out).unwrap(),
        "[12, 15]\n[0, 5]\n[5, 8]\n[104, 107]\n"
    );
    // `make_seq` uses one built-in `.iter().map(...).collect()` push; user-defined
    // `iter().map/filter(...).collect()` uses array literals, not `Push`.
    compare(src, 1, None);
}

#[test]
fn adversarial_proven_in_bounds_rejects_negative_predecessor_and_critical_edges() {
    let s = synthetic_span();
    let arr_ty = IrTy::Array(Box::new(IrTy::Int));

    let assert_rejected_and_traps_r007 = |f: core::Function, args: &[Literal]| {
        let p = single_module_program(vec![f]);
        let v = verify(&p).expect("adversarial Core IR fixture must verify");
        assert!(proven_in_bounds(&p.functions[0]).is_empty());
        let (opt_p, report) = optimize(&v, &OptConfig::all()).unwrap();
        assert_eq!(report.bounds.eliminated_bounds_checks, 0);
        assert!(proven_in_bounds(&opt_p.functions[0]).is_empty());
        let opt_v = verify(&opt_p).unwrap();
        let exe = compile_with_config(&opt_v, &OptConfig::all()).unwrap();
        let err = exe.call(FnId(0), args).expect_err("must raise SHK-R007");
        assert_eq!(err.code, "SHK-R007");
    };

    // 1. Loop header with two entry predecessors where one passes `0` and the
    //    other passes `-1` (`-1 < len` holds for non-empty arrays, so unsound
    //    certification would cast `-1` to `usize::MAX` and panic).
    {
        let mut f = core::Function::new(synthetic_sig(
            "neg_pred",
            &[("use_zero", IrTy::Bool)],
            IrTy::Int,
        ));
        let b0 = f.block(s, [(s, IrTy::Bool)]);
        let b_pos = f.block(s, []);
        let b_neg = f.block(s, []);
        let h = f.block(s, [(s, IrTy::Int)]);
        let body = f.block(s, []);
        let done = f.block(s, []);

        let cond = f.param(b0, 0);
        let ten = f.emit(b0, s, IrTy::Int, Op::Literal(Literal::Int(10)));
        let twenty = f.emit(b0, s, IrTy::Int, Op::Literal(Literal::Int(20)));
        let xs = f.emit(b0, s, arr_ty.clone(), Op::Array(vec![ten, twenty]));
        f.finish(
            b0,
            s,
            Exit::Branch {
                condition: cond,
                then_: Edge {
                    target: b_pos,
                    args: vec![],
                },
                else_: Edge {
                    target: b_neg,
                    args: vec![],
                },
            },
        );

        let zero = f.emit(b_pos, s, IrTy::Int, Op::Literal(Literal::Int(0)));
        f.finish(
            b_pos,
            s,
            Exit::Jump(Edge {
                target: h,
                args: vec![zero],
            }),
        );

        let neg_one = f.emit(b_neg, s, IrTy::Int, Op::Literal(Literal::Int(-1)));
        f.finish(
            b_neg,
            s,
            Exit::Jump(Edge {
                target: h,
                args: vec![neg_one],
            }),
        );

        let i = f.param(h, 0);
        let len = f.emit(h, s, IrTy::Int, Op::Length(xs));
        let lt = f.emit(h, s, IrTy::Bool, Op::Compare(Compare::Lt, i, len));
        f.finish(
            h,
            s,
            Exit::Branch {
                condition: lt,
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

        let _elem = f.emit(body, s, IrTy::Int, Op::Index(xs, i));
        let one = f.emit(body, s, IrTy::Int, Op::Literal(Literal::Int(1)));
        let next = f.emit(body, s, IrTy::Int, Op::CheckedAdd(i, one));
        f.finish(
            body,
            s,
            Exit::Jump(Edge {
                target: h,
                args: vec![next],
            }),
        );

        f.finish(done, s, Exit::Return(ten));
        assert_rejected_and_traps_r007(f, &[Literal::Bool(false)]);
    }

    // 2. Loop header `Branch` with `then_.target == else_.target == body`
    //    (degenerate branch entering `body` even when `i < len` is false).
    {
        let mut f = core::Function::new(synthetic_sig("same_target_branch", &[], IrTy::Int));
        let b0 = f.block(s, []);
        let h = f.block(s, [(s, IrTy::Int)]);
        let body = f.block(s, []);

        let xs = f.emit(b0, s, arr_ty.clone(), Op::Array(vec![]));
        let zero = f.emit(b0, s, IrTy::Int, Op::Literal(Literal::Int(0)));
        f.finish(
            b0,
            s,
            Exit::Jump(Edge {
                target: h,
                args: vec![zero],
            }),
        );

        let i = f.param(h, 0);
        let len = f.emit(h, s, IrTy::Int, Op::Length(xs));
        let lt = f.emit(h, s, IrTy::Bool, Op::Compare(Compare::Lt, i, len));
        f.finish(
            h,
            s,
            Exit::Branch {
                condition: lt,
                then_: Edge {
                    target: body,
                    args: vec![],
                },
                else_: Edge {
                    target: body,
                    args: vec![],
                },
            },
        );

        let _elem = f.emit(body, s, IrTy::Int, Op::Index(xs, i));
        let one = f.emit(body, s, IrTy::Int, Op::Literal(Literal::Int(1)));
        let next = f.emit(body, s, IrTy::Int, Op::CheckedAdd(i, one));
        f.finish(
            body,
            s,
            Exit::Jump(Edge {
                target: h,
                args: vec![next],
            }),
        );

        assert_rejected_and_traps_r007(f, &[]);
    }

    // 3. Critical/diamond edge into `body` (`else_` branches to `bypass`, which
    //    jumps into `body`; `h` still dominates `body`, so SSA uses of `i` verify).
    {
        let mut f = core::Function::new(synthetic_sig("diamond_into_body", &[], IrTy::Int));
        let b0 = f.block(s, []);
        let h = f.block(s, [(s, IrTy::Int)]);
        let body = f.block(s, []);
        let bypass = f.block(s, []);

        let xs = f.emit(b0, s, arr_ty.clone(), Op::Array(vec![]));
        let zero = f.emit(b0, s, IrTy::Int, Op::Literal(Literal::Int(0)));
        f.finish(
            b0,
            s,
            Exit::Jump(Edge {
                target: h,
                args: vec![zero],
            }),
        );

        let i = f.param(h, 0);
        let len = f.emit(h, s, IrTy::Int, Op::Length(xs));
        let lt = f.emit(h, s, IrTy::Bool, Op::Compare(Compare::Lt, i, len));
        f.finish(
            h,
            s,
            Exit::Branch {
                condition: lt,
                then_: Edge {
                    target: body,
                    args: vec![],
                },
                else_: Edge {
                    target: bypass,
                    args: vec![],
                },
            },
        );

        f.finish(
            bypass,
            s,
            Exit::Jump(Edge {
                target: body,
                args: vec![],
            }),
        );

        let _elem = f.emit(body, s, IrTy::Int, Op::Index(xs, i));
        let one = f.emit(body, s, IrTy::Int, Op::Literal(Literal::Int(1)));
        let next = f.emit(body, s, IrTy::Int, Op::CheckedAdd(i, one));
        f.finish(
            body,
            s,
            Exit::Jump(Edge {
                target: h,
                args: vec![next],
            }),
        );

        assert_rejected_and_traps_r007(f, &[]);
    }

    // 4. Critical edge into the `for`-binding block (`body` jumps to `binding`
    //    passing `i`, and `h`'s `else_` edge also branches directly to `binding`
    //    passing `i` when `i >= len`).
    {
        let mut f = core::Function::new(synthetic_sig("critical_into_binding", &[], IrTy::Int));
        let b0 = f.block(s, []);
        let h = f.block(s, [(s, IrTy::Int)]);
        let body = f.block(s, []);
        let binding = f.block(s, [(s, IrTy::Int)]);

        let xs = f.emit(b0, s, arr_ty, Op::Array(vec![]));
        let zero = f.emit(b0, s, IrTy::Int, Op::Literal(Literal::Int(0)));
        f.finish(
            b0,
            s,
            Exit::Jump(Edge {
                target: h,
                args: vec![zero],
            }),
        );

        let i = f.param(h, 0);
        let len = f.emit(h, s, IrTy::Int, Op::Length(xs));
        let lt = f.emit(h, s, IrTy::Bool, Op::Compare(Compare::Lt, i, len));
        f.finish(
            h,
            s,
            Exit::Branch {
                condition: lt,
                then_: Edge {
                    target: body,
                    args: vec![],
                },
                else_: Edge {
                    target: binding,
                    args: vec![i],
                },
            },
        );

        f.finish(
            body,
            s,
            Exit::Jump(Edge {
                target: binding,
                args: vec![i],
            }),
        );

        let k = f.param(binding, 0);
        let _elem = f.emit(binding, s, IrTy::Int, Op::Index(xs, k));
        let one = f.emit(binding, s, IrTy::Int, Op::Literal(Literal::Int(1)));
        let next = f.emit(binding, s, IrTy::Int, Op::CheckedAdd(k, one));
        f.finish(
            binding,
            s,
            Exit::Jump(Edge {
                target: h,
                args: vec![next],
            }),
        );

        assert_rejected_and_traps_r007(f, &[]);
    }
}

#[test]
fn defer_reading_mid_overflow_precedence_and_slice_view_fusion() {
    // `defer` reading `mid` suppresses fusion (both normal exit and unwind on trap).
    compare(
        "fn main() effects { Console } { let mid=[1,0,2].iter().map(fn(x:Int){x}).collect(); defer { println(mid.len()) }; let out=mid.iter().filter(fn(x:Int){x>0}).collect(); println(out.len()) }",
        2,
        None,
    );
    compare(
        "fn main() effects { Console } { let mid=[1,0,2].iter().map(fn(x:Int){x}).collect(); defer { println(mid.len()) }; let out=mid.iter().filter(fn(x:Int){1/(x-1)>0}).collect(); println(out.len()) }",
        2,
        Some("SHK-R002"),
    );

    // `CheckedAdd` overflow (`SHK-R001`) in stage-1 `map` takes precedence over
    // stage-2 `filter` division-by-zero (`SHK-R002`) on element 0.
    compare(
        "fn main() effects { Console } { let a=[1,Int.MAX].iter().map(fn(x:Int){x+1}).collect().iter().filter(fn(y:Int){1/(y-2)>0}).collect(); println(a.len()) }",
        2,
        Some("SHK-R001"),
    );

    // `raw.view(1, 3)` slice fusion + OOB `SHK-R007` parity (both on view creation and slice index).
    compare(
        "fn main() effects { Console } { let raw=[10,0,20,30]; let a=raw.view(1,3).iter().map(fn(x:Int){x>0}).collect().iter().filter(fn(b:Bool){b}).collect(); println(a) }",
        1,
        None,
    );
    compare(
        "fn main() effects { Console } { let raw=[10,0,20,30]; let a=raw.view(1,9).iter().map(fn(x:Int){x>0}).collect().iter().filter(fn(b:Bool){b}).collect(); println(a) }",
        1,
        Some("SHK-R007"),
    );
    compare(
        "fn main() effects { Console } { let raw=[10,0,20,30]; let local s=raw.view(1,3); println(s[2]) }",
        0,
        Some("SHK-R007"),
    );

    // 3-stage `map -> map -> filter` chain fuses one adjacent canonical pair (3 pushes -> 2 pushes).
    let three_stage = "fn main() effects { Console } { let a=[1,0,2].iter().map(fn(x:Int){x}).collect().iter().map(fn(x:Int){x>0}).collect().iter().filter(fn(b:Bool){b}).collect(); println(a) }";
    let ast = parse(three_stage).unwrap();
    let checked = check(&ast).unwrap();
    let mut legacy = vec![];
    checked.run(&mut legacy).unwrap();
    for (disabled, want_pushes) in [("", 2), ("fusion", 3)] {
        let cfg = OptConfig::from_disable_list(disabled).unwrap();
        let main = prepare_main_with_config(&checked, &cfg).unwrap();
        let mut out = vec![];
        main.run_with(&mut |_, text| {
            out.extend_from_slice(text.as_bytes());
            Ok(())
        })
        .unwrap();
        assert_eq!(out, legacy);
        assert_eq!(pushes(main.program()), want_pushes);
    }
}

#[test]
fn native_counts_only_removed_indices() {
    let literal = "fn main() effects { Console } { println([2,3][1]) }";
    let loop_index =
        "fn sum(a:Array[Int])->Int { let mut s=0; for i in 0..<a.len() { s=s+a[i] }; s }";
    for (src, expected) in [(literal, 1), (loop_index, 0)] {
        for disabled in ["", "bce"] {
            let mut program = lowered(src);
            let cfg = OptConfig::from_disable_list(disabled).unwrap();
            let (_, removed) = opt::verify_native_counted(&mut program, &cfg).unwrap();
            assert_eq!(removed, if disabled.is_empty() { expected } else { 0 });
        }
    }
}
