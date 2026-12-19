//! ADR 0267. Always run verified Core directly, with no evaluator fallback.
use shiki_interpreter::{
    check,
    ir::{
        core::{Callee, Op},
        *,
    },
};
use shiki_syntax::{Diagnostic, Span, parse};

const ADD: &str = "fn make_adder(a: Int) -> fn(Int) -> Int { fn(b: Int) -> Int { a + b } }";

fn lower(src: &str) -> Program<core::Function> {
    let ast = parse(src).unwrap();
    let checked = check(&ast).unwrap();
    let p = lower_checked_to_core(&checked).unwrap();
    verify(&p).unwrap();
    p
}

fn run(src: &str) -> Result<Literal, Diagnostic> {
    let p = lower(src);
    let exe = compile(&verify(&p).unwrap()).unwrap();
    let f = exe.function("answer").unwrap();
    exe.call(f, &[])
}

fn answer(body: &str) -> String {
    format!("{ADD}\nfn answer() -> Int {{ {body} }}")
}

#[test]
fn independent_instances() {
    let src = answer("let f = make_adder(10); let g = make_adder(20); f(1) + g(2) + f(3)");
    assert_eq!(run(&src).unwrap(), Literal::Int(46));
}

#[test]
fn transitive_captures_and_stable_layout() {
    let src = "fn outer(a: Int) -> fn(Int) -> fn(Int) -> Int {
        let unused = 90; let b = 2
        fn(c: Int) { fn(d: Int) { b + a + c + d + a } }
    }
    fn answer() -> Int { let f = outer(10); let g = f(3); g(4) }";
    assert_eq!(run(src).unwrap(), Literal::Int(29));
    let p = lower(src);
    let dump = dump_core(&p);
    assert!(dump.contains("environment f2(v2, v0)"), "{dump}");
    assert_eq!(p.functions[3].captures.len(), 3);
    for _ in 0..8 {
        assert_eq!(dump, dump_core(&lower(src)));
    }
}

#[test]
fn shadowed_bindings() {
    let src = answer(
        "let x = 1; let f = fn(y: Int) { x + y }; let x = 100;
    let y = 4; let g = fn(x: Int) { x + y };
    let h = { let x = 9; fn() { x } }; f(2) + g(3) + h() + x",
    );
    assert_eq!(run(&src).unwrap(), Literal::Int(119));
}

#[test]
fn uniform_higher_order_arguments() {
    let src = format!(
        "{ADD}
    fn inc(x: Int) -> Int {{ x + 1 }}
    fn apply(f: fn(Int) -> Int, x: Int) -> Int {{ f(x) }}
    fn answer() -> Int {{
        let f = make_adder(4)
        let g = fn(x: Int) {{ f(x) }}
        apply(g, 5) + apply(fn(x: Int) {{ x + 2 }}, 6) + apply(inc, 7)
    }}"
    );
    assert_eq!(run(&src).unwrap(), Literal::Int(25));
}

#[test]
fn traps_and_order() {
    for (body, site) in [
        ("make_adder(Int.MAX)(1)", "a + b"),
        ("make_adder(Int.MAX + 1)(Int.MAX + 2)", "Int.MAX + 1"),
        (
            "let f = fn(x: Int, y: Int) { x + y }; f(Int.MAX + 2, Int.MAX + 3)",
            "Int.MAX + 2",
        ),
    ] {
        let src = answer(body);
        let d = run(&src).unwrap_err();
        assert_eq!(d.code, "SHK-R001");
        assert_eq!(&src[d.span.start..d.span.end], site);
        assert!(d.backtrace.is_some());
    }
}

#[test]
fn indirect_recursion_has_a_depth_limit() {
    let src = "fn answer() -> Int { let f = fn() -> Int { answer() }; f() }";
    let d = run(src).unwrap_err();
    assert_eq!(d.code, "SHK-R005");
    assert!(d.backtrace.is_some());
}

fn invalid(edit: impl FnOnce(&mut Program<core::Function>)) -> Vec<ViolationKind> {
    let mut p = lower(&answer("make_adder(1)(2)"));
    edit(&mut p);
    verify(&p)
        .unwrap_err()
        .into_iter()
        .map(|v| v.kind)
        .collect()
}

#[test]
fn verifier_rejects_bad_layout_projection_and_signature() {
    invalid(|p| {
        let Op::Environment(_, args) = &mut p.functions[0].blocks[0].instructions[0].op else {
            panic!()
        };
        args.clear();
    });
    invalid(|p| p.functions[2].captures[0] = IrTy::Bool);
    invalid(|p| p.functions[2].captures.clear());
    invalid(|p| p.functions[2].blocks[0].instructions[0].result.ty = IrTy::Bool);
    assert!(
        invalid(|p| {
            let Op::Capture(_, field) = &mut p.functions[2].blocks[0].instructions[0].op else {
                panic!()
            };
            *field = FieldId(1);
        })
        .contains(&ViolationKind::UnknownField(FieldId(1)))
    );
    invalid(|p| p.functions[2].signature.params[0].ty = IrTy::Int);
    invalid(|p| {
        let inst = p.functions[0].blocks[0].instructions.last_mut().unwrap();
        assert!(matches!(inst.op, Op::Closure(..)));
        inst.result.ty = IrTy::Function(vec![IrTy::Bool], Box::new(IrTy::Int), Effects::default());
    });
}

#[test]
fn verifier_rejects_bad_indirect_calls() {
    invalid(|p| {
        let i = p.functions[1].blocks[0].instructions.last_mut().unwrap();
        let Op::Call {
            target: Callee::Closure(f),
            args,
            ..
        } = &mut i.op
        else {
            panic!()
        };
        args[0] = *f;
    });
    invalid(|p| {
        p.functions[1].blocks[0]
            .instructions
            .last_mut()
            .unwrap()
            .result
            .ty = IrTy::Bool
    });
    let op = EffectOpId(0);
    assert!(
        invalid(|p| {
            p.operations.push(Operation {
                item: Named {
                    name: "log".into(),
                    span: Span::default(),
                },
                signature: None,
            });
            let i = p.functions[1].blocks[0].instructions.last_mut().unwrap();
            let Op::Call { effects, .. } = &mut i.op else {
                panic!()
            };
            effects.operations.insert(op);
        })
        .contains(&ViolationKind::UndeclaredEffect(op))
    );
}

#[test]
fn source_frames_match_legacy() {
    for src in [
        "fn spin() { let f = spin; f() } fn main() { spin() }".to_owned(),
        format!("{ADD}\nfn main() {{ let x = make_adder(Int.MAX)(1) }}"),
        "fn inc(x: Int) -> Int { x + 1 }
         fn main() { let f = inc; let x = f(Int.MAX) }"
            .to_owned(),
        "fn spin() { let next = fn() { spin() }; next() }
         fn main() { spin() }"
            .to_owned(),
    ] {
        let ast = parse(&src).unwrap();
        let checked = check(&ast).unwrap();
        let legacy = checked.run(&mut vec![]).unwrap_err();
        let core = prepare_main(&checked).unwrap().run().unwrap_err();
        if src.contains("spin") {
            assert_eq!(core.code, "SHK-R005");
        }
        assert_eq!(
            (core.code, core.span, core.backtrace),
            (legacy.code, legacy.span, legacy.backtrace)
        );
    }
}

#[test]
fn indirect_site_must_include_the_function_row() {
    let mut p = lower("fn apply(f: fn(Int) -> Int) -> Int { f(1) }");
    let op = EffectOpId(0);
    p.operations.push(Operation {
        item: Named {
            name: "log".into(),
            span: Span::default(),
        },
        signature: None,
    });
    let f = &mut p.functions[0];
    f.signature.effects.operations.insert(op);
    for t in [&mut f.signature.params[0].ty, &mut f.blocks[0].params[0].ty] {
        let IrTy::Function(_, _, row) = t else {
            panic!()
        };
        row.operations.insert(op);
    }
    let errors = verify(&p).unwrap_err();
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].kind, ViolationKind::UndeclaredEffect(op));
}

#[test]
fn intermediate_shadow_is_captured_by_the_innermost_function() {
    let src = answer(
        "let x = 1; let make = fn(y: Int) { let x = x + y; fn(z: Int) { x + z } }; let x = 100; make(2)(3)",
    );
    assert_eq!(run(&src).unwrap(), Literal::Int(6));
}

#[test]
fn deterministic_environment_dump() {
    let src = "fn make(a: Int) -> Int { let f = fn() { 1 }; let g = fn() { a }; f() + g() }";
    let dump = dump_core(&lower(src));
    assert_eq!(dump, dump_core(&lower(src)));
    assert_eq!(
        dump,
        r#"shiki-core v1 sources 1
module m0 "main" @0:3..7
fn f0 m0 "make" @0:3..7 -> Int !{}
  param 0 "a" @0:8..9: Int
  b0 @0:23..76
    v0: Int = param @0:8..9
    v1: env f1 = environment f1() [resource] @0:33..43
    v2: fn() -> Int !{} = closure f1, v1 [resource] @0:33..43
    v3: env f2 = environment f2(v0) [resource] @0:53..63
    v4: fn() -> Int !{} = closure f2, v3 [resource] @0:53..63
    v5: Int = call closure v2() !{} [trap] @0:65..68
    v6: Int = call closure v4() !{} [trap] @0:71..74
    v7: Int = checked_add v5, v6 [trap] @0:65..74
    return v7 @0:23..76
end f0
fn f1 m0 "<closure>" @0:33..43 -> Int !{}
  lifted lambda
  param 0 "$env" @0:33..43: env f1
  b0 @0:38..43
    v0: env f1 = param @0:33..43
    v1: Int = const 1 [total] @0:40..41
    return v1 @0:38..43
end f1
fn f2 m0 "<closure>" @0:53..63 -> Int !{}
  lifted lambda
  param 0 "$env" @0:53..63: env f2
  capture 0: Int
  b0 @0:58..63
    v0: env f2 = param @0:53..63
    v1: Int = capture v0.0 [total] @0:8..9
    return v1 @0:58..63
end f2
"#
    );
}

#[test]
fn only_nonempty_environments_consume_the_arena() {
    // A shallow tree constructs 2^17 closures in a single outer call.
    let mut src = String::from("fn tree0(n: Int) -> Int { let f = fn() { 0 }; f() }\n");
    for i in 1..=17 {
        let prev = i - 1;
        src.push_str(&format!(
            "fn tree{i}(n: Int) -> Int {{ tree{prev}(n) + tree{prev}(n) }}\n"
        ));
    }
    src.push_str("fn answer() -> Int { tree17(0) }");
    assert_eq!(run(&src).unwrap(), Literal::Int(0));
    let captured = src.replace("fn() { 0 }", "fn() { n }");
    let d = run(&captured).unwrap_err();
    assert_eq!(d.code, "SHK-R005");
    assert_eq!(&captured[d.span.start..d.span.end], "fn() { n }");
    assert!(d.backtrace.is_some());
}

#[test]
fn shares_thunks_per_target() {
    let src = "fn id(x: Int) -> Int { x } fn answer() -> Int { let f = id; let g = id; f(g(3)) }";
    assert_eq!(lower(src).functions.len(), 3);
    assert_eq!(run(src).unwrap(), Literal::Int(3));
}
