//! Core verifier and canonical dump (ADR 0261), driven only through the
//! public construction surface. Invalid IR is made by editing pub fields.
use IrTy::{Bool, Int};
use shiki_interpreter::ir::{
    core::{self, Callee, Edge, Exit, Op, SwitchCase},
    *,
};
use shiki_syntax::Span;

mod ir_console;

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

const ID: FnId = FnId(0);
const PRINT: EffectOpId = EffectOpId(0);
/// enum E { Some(Int), None }
const E: AdtId = AdtId(0);
/// enum Opt[T] { Has(T), Empty }
const OPT: AdtId = AdtId(1);
/// struct Point { x: Int, y: Bool }
const POINT: AdtId = AdtId(2);

/// id(x: Int) -> Int { x }
fn id() -> core::Function {
    let mut f = core::Function::new(signature("id", &[("x", Int)], Int));
    let entry = f.block(at(0, 20), [(at(7, 8), Int)]);
    f.finish(entry, at(15, 16), Exit::Return(f.param(entry, 0)));
    f
}

fn program(rest: Vec<core::Function>) -> Program<core::Function> {
    let enum_ = |name: &str, params: Vec<Named>, variants: Vec<(&str, Vec<Field>)>| Adt {
        named_variants: Vec::new(),
        module: ModuleId(0),
        item: named(name, at(0, 1)),
        params,
        shape: Shape::Enum(
            variants
                .into_iter()
                .map(|(n, fs)| (named(n, at(0, 1)), fs))
                .collect(),
        ),
        affine: false,
    };
    let mut functions = vec![id()];
    functions.extend(rest);
    Program {
        source_file_count: 3,
        modules: vec![named("main", at(0, 0))],
        traits: vec![],
        operations: vec![Operation {
            item: named("Console.print", at(0, 0)),
            signature: None,
        }],
        adts: vec![
            enum_(
                "E",
                vec![],
                vec![("Some", vec![field("0", Int)]), ("None", vec![])],
            ),
            enum_(
                "Opt",
                vec![named("T", at(0, 1))],
                vec![
                    ("Has", vec![field("0", IrTy::Param(TypeParamId(0)))]),
                    ("Empty", vec![]),
                ],
            ),
            Adt {
                named_variants: Vec::new(),
                module: ModuleId(0),
                item: named("Point", at(0, 1)),
                params: vec![],
                shape: Shape::Record(vec![field("x", Int), field("y", Bool)]),
                affine: false,
            },
        ],
        functions,
        groups: vec![],
    }
}

/// return id(if cond { let a = a + b; a } else { a })
fn choose() -> core::Function {
    let mut f = core::Function::new(signature(
        "choose",
        &[("cond", Bool), ("a", Int), ("b", Int)],
        Int,
    ));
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
    let result = f.emit(
        join,
        at(39, 82),
        Int,
        Op::Call {
            target: Callee::Direct(ID),
            args: vec![f.param(join, 0)],
            effects: Effects::default(),
        },
    );
    f.finish(join, at(32, 82), Exit::Return(result));
    f
}

/// match e { Some(n) => if flag { n } else { n }, None => 0 } on E or Opt[Int].
fn matcher(adt: AdtId) -> core::Function {
    let span = at(0, 20);
    let ty = if adt == OPT {
        IrTy::Adt(OPT, vec![Int])
    } else {
        IrTy::Adt(adt, vec![])
    };
    let mut f = core::Function::new(signature("m", &[("e", ty.clone())], Int));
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
    f
}

fn violations(p: &Program<core::Function>) -> Vec<Violation> {
    verify(p).expect_err("must be rejected")
}

/// (block, instruction_index, value, kind) of each violation in order.
type Brief = (Option<usize>, Option<usize>, Option<usize>, ViolationKind);
fn brief(p: &Program<core::Function>) -> Vec<Brief> {
    violations(p)
        .into_iter()
        .inspect(|v| assert_eq!((v.function, v.declaration), (Some(FnId(1)), None)))
        .map(|v| {
            (
                v.block.map(|b| b.0),
                v.instruction_index,
                v.value.map(|v| v.0),
                v.kind,
            )
        })
        .collect()
}

fn mismatch(expected: IrTy, found: IrTy) -> ViolationKind {
    ViolationKind::TypeMismatch { expected, found }
}

fn exit_mut(f: &mut core::Function, b: usize) -> &mut Exit {
    &mut f.blocks[b].terminator.as_mut().unwrap().kind
}

// ---- accepted programs --------------------------------------------------

#[test]
fn accepts_diamond_switch_and_generic_payload() {
    for p in [
        program(vec![choose()]),
        program(vec![matcher(E)]),
        program(vec![matcher(OPT)]),
    ] {
        let verified = verify(&p).unwrap_or_else(|v| panic!("{v:#?}"));
        assert!(std::ptr::eq(verified.program(), &p));
    }
}

#[test]
fn accepts_records_loops_effects_and_unreachable_blocks() {
    let span = at(0, 9);
    let point = IrTy::Adt(POINT, vec![]);
    let mut sig = signature("loop", &[("n", Int)], Int);
    sig.effects.operations.insert(PRINT);
    let mut f = core::Function::new(sig);
    let entry = f.block(span, [(span, Int)]);
    let header = f.block(span, [(span, Int)]);
    let body = f.block(span, []);
    let exit = f.block(span, []);
    let dead = f.block(span, []);
    let n = f.param(entry, 0);
    let yes = f.emit(entry, span, Bool, Op::Literal(Literal::Bool(true)));
    let rec = f.emit(
        entry,
        span,
        point.clone(),
        Op::Record(vec![(FieldId(1), yes), (FieldId(0), n)]),
    );
    f.finish(
        entry,
        span,
        Exit::Jump(Edge {
            target: header,
            args: vec![n],
        }),
    );
    let i = f.param(header, 0);
    let flag = f.emit(header, span, Bool, Op::Field(rec, FieldId(1)));
    f.finish(
        header,
        span,
        Exit::Branch {
            condition: flag,
            then_: Edge {
                target: body,
                args: vec![],
            },
            else_: Edge {
                target: exit,
                args: vec![],
            },
        },
    );
    f.emit(body, span, IrTy::Unit, Op::Perform(PRINT, vec![i]));
    let next = f.emit(body, span, Int, Op::CheckedAdd(i, n));
    f.finish(
        body,
        span,
        Exit::Jump(Edge {
            target: header,
            args: vec![next],
        }),
    );
    f.finish(exit, span, Exit::Return(i));
    // Unreachable, yet structurally sound: uses a value from entry.
    f.finish(dead, span, Exit::Return(n));
    verify(&program(vec![f])).unwrap_or_else(|v| panic!("{v:#?}"));
}

// ---- dump ---------------------------------------------------------------

const GOLDEN: &str = r#"shiki-core v1 sources 3
module m0 "main" @2:0..0
effect e0 "Console.print" @2:0..0
enum a0 m0 "E" @2:0..1
  variant #0 "Some" @2:0..1
    field .0 "0" @2:0..1: Int
  variant #1 "None" @2:0..1
enum a1 m0 [T0 "T" @2:0..1] "Opt" @2:0..1
  variant #0 "Has" @2:0..1
    field .0 "0" @2:0..1: T0
  variant #1 "Empty" @2:0..1
record a2 m0 "Point" @2:0..1
  field .0 "x" @2:0..1: Int
  field .1 "y" @2:0..1: Bool
fn f0 m0 "id" @2:0..6 -> Int !{}
  param 0 "x" @2:7..8: Int
  b0 @2:0..20
    v0: Int = param @2:7..8
    return v0 @2:15..16
end f0
fn f1 m0 "choose" @2:0..6 -> Int !{}
  param 0 "cond" @2:7..8: Bool
  param 1 "a" @2:8..9: Int
  param 2 "b" @2:9..10: Int
  b0 @2:0..90
    v0: Bool = param @2:7..11
    v1: Int = param @2:13..14
    v2: Int = param @2:16..17
    branch v0 b1() b2() @2:42..81
  b1 @2:50..70
    v4: Int = checked_add v1, v2 [trap] @2:59..64
    jump b3(v4) @2:66..67
  b2 @2:76..81
    jump b3(v1) @2:78..79
  b3 @2:42..81
    v3: Int = param @2:42..81
    v5: Int = call f0(v3) !{} [trap] @2:39..82
    return v5 @2:32..82
end f1
fn f2 m0 "m" @2:0..6 -> Int !{}
  param 0 "e" @2:7..8: a1[Int]
  b0 @2:0..20
    v0: a1[Int] = param @2:0..20
    v3: Bool = const true [total] @2:0..20
    switch v0 @2:0..20
      case #0 b1(v3)
      case #1 b2()
  b1 @2:0..20
    v1: Int = param @2:0..20
    v2: Bool = param @2:0..20
    return v1 @2:0..20
  b2 @2:0..20
    v4: Int = const 0 [total] @2:0..20
    return v4 @2:0..20
end f2
"#;

#[test]
fn dump_is_canonical_and_deterministic() {
    let p = program(vec![choose(), matcher(OPT)]);
    let first = dump_core(&p);
    assert_eq!(first, GOLDEN, "\n{first}");
    // Byte-identical across calls and across independently built programs.
    assert_eq!(dump_core(&p), first);
    assert_eq!(dump_core(&program(vec![choose(), matcher(OPT)])), first);
    assert!(first.starts_with(CORE_DUMP_HEADER));
}

#[test]
fn dump_prints_unverified_and_every_op() {
    let span = Span {
        file: 0,
        start: Span::SYNTHETIC,
        end: Span::SYNTHETIC,
    };
    let mut f = core::Function::new(signature("all", &[], IrTy::Unit));
    let b = f.block(span, []);
    let x = f.emit(b, span, Int, Op::Literal(Literal::Int(-3)));
    let u = f.emit(b, span, IrTy::Unit, Op::Literal(Literal::Unit));
    let arr = f.emit(b, span, IrTy::Array(Box::new(Int)), Op::Array(vec![x, x]));
    let row = Effects {
        operations: [PRINT].into(),
        tail: Some(RowParamId(1)),
    };
    for op in [
        Op::CheckedDiv(x, x),
        Op::Call {
            target: Callee::Closure(u),
            args: vec![x],
            effects: row.clone(),
        },
        Op::Call {
            target: Callee::Dyn {
                receiver: u,
                method: ID,
            },
            args: vec![],
            effects: Effects::default(),
        },
        Op::Perform(PRINT, vec![x]),
        Op::Record(vec![(FieldId(0), x)]),
        Op::Field(u, FieldId(1)),
        Op::Variant(VariantId(0), vec![x]),
        Op::IsVariant(u, VariantId(1)),
        Op::Length(arr),
        Op::Index(arr, x),
        Op::View {
            source: arr,
            start: x,
            end: x,
        },
        Op::Environment(ID, vec![x]),
        Op::Capture(u, FieldId(0)),
        Op::Closure(ID, u),
    ] {
        f.emit(
            b,
            span,
            IrTy::Function(vec![Int], Box::new(IrTy::Never), row.clone()),
            op,
        );
    }
    let text = dump_core(&program(vec![f]));
    let body: Vec<_> = text
        .lines()
        .skip_while(|l| !l.contains("\"all\""))
        .collect();
    let expected = [
        r#"fn f1 m0 "all" @2:0..6 -> Unit !{}"#,
        "  b0 @synthetic",
        "    v0: Int = const -3 [total] @synthetic",
        "    v1: Unit = const () [total] @synthetic",
        "    v2: Array[Int] = array [v0, v0] [resource] @synthetic",
        "    v3: fn(Int) -> Never !{e0 | R1} = checked_div v0, v0 [trap] @synthetic",
        "    v4: fn(Int) -> Never !{e0 | R1} = call closure v1(v0) !{e0 | R1} [effect] @synthetic",
        "    v5: fn(Int) -> Never !{e0 | R1} = call dyn v1.f0() !{} [trap] @synthetic",
        "    v6: fn(Int) -> Never !{e0 | R1} = perform e0(v0) [effect] @synthetic",
        "    v7: fn(Int) -> Never !{e0 | R1} = record {.0 v0} [resource] @synthetic",
        "    v8: fn(Int) -> Never !{e0 | R1} = field v1.1 [total] @synthetic",
        "    v9: fn(Int) -> Never !{e0 | R1} = variant #0(v0) [resource] @synthetic",
        "    v10: fn(Int) -> Never !{e0 | R1} = is_variant v1 #1 [total] @synthetic",
        "    v11: fn(Int) -> Never !{e0 | R1} = length v2 [total] @synthetic",
        "    v12: fn(Int) -> Never !{e0 | R1} = index v2, v0 [trap] @synthetic",
        "    v13: fn(Int) -> Never !{e0 | R1} = view v2, v0, v0 [trap] @synthetic",
        "    v14: fn(Int) -> Never !{e0 | R1} = environment f0(v0) [resource] @synthetic",
        "    v15: fn(Int) -> Never !{e0 | R1} = capture v1.0 [total] @synthetic",
        "    v16: fn(Int) -> Never !{e0 | R1} = closure f0, v1 [resource] @synthetic",
        "    open",
        "end f1",
    ];
    assert_eq!(body, expected, "\n{text}");
}

#[test]
fn dump_quotes_names_and_trap_text() {
    let mut f = core::Function::new(signature("q\"\\\n\u{1}é", &[], Never()));
    let b = f.block(at(0, 1), []);
    f.finish(
        b,
        at(0, 1),
        Exit::Trap {
            code: "SHK-R001".into(),
            message: "tab\there".into(),
        },
    );
    let text = dump_core(&program(vec![f]));
    assert!(
        text.contains(r#"fn f1 m0 "q\"\\\n\u{1}é" @2:0..6 -> Never !{}"#),
        "{text}"
    );
    assert!(
        text.contains(r#"    trap "SHK-R001" "tab\there" @2:0..1"#),
        "{text}"
    );
}

#[allow(non_snake_case)]
fn Never() -> IrTy {
    IrTy::Never
}

#[test]
fn dump_source_avoids_unordered_or_physical_state() {
    for line in include_str!("../src/ir/dump.rs")
        .lines()
        .chain(include_str!("../src/ir/verify.rs").lines())
        .filter(|line| !line.trim_start().starts_with("//"))
    {
        for forbidden in ["HashMap", "HashSet", "*const", "*mut", "as_ptr", "Pointer"] {
            assert!(!line.contains(forbidden), "{line}");
        }
    }
}

// ---- rejected programs --------------------------------------------------

#[test]
fn undefined_values_in_instruction_and_edge() {
    let mut f = choose();
    let Op::CheckedAdd(_, rhs) = &mut f.blocks[1].instructions[0].op else {
        panic!()
    };
    *rhs = ValueId(99);
    let Exit::Jump(edge) = exit_mut(&mut f, 2) else {
        panic!()
    };
    edge.args = vec![ValueId(77)];
    let v = violations(&program(vec![f]));
    assert_eq!(
        v.iter()
            .map(|v| (v.block, v.instruction_index, v.value, &v.kind))
            .collect::<Vec<_>>(),
        [
            (
                Some(BlockId(1)),
                Some(0),
                Some(ValueId(99)),
                &ViolationKind::UndefinedValue
            ),
            (
                Some(BlockId(2)),
                Some(0),
                Some(ValueId(77)),
                &ViolationKind::UndefinedValue
            ),
        ]
    );
    assert_eq!(v[0].span, at(59, 64));
    assert_eq!(v[1].span, at(78, 79));
}

#[test]
fn use_before_definition_in_same_block() {
    let span = at(0, 5);
    let mut f = core::Function::new(signature("f", &[], Int));
    let b = f.block(span, []);
    let one = f.emit(b, span, Int, Op::Literal(Literal::Int(1)));
    let two = f.emit(b, span, Int, Op::CheckedAdd(one, one));
    f.finish(b, span, Exit::Return(two));
    // v1 = checked_add v0, v0 ; v0 = const 1
    f.blocks[b.0].instructions.swap(0, 1);
    // v1 = checked_add v0, v0 ; v0 = checked_add v0, v1: an instruction
    // may not read its own result, while v1 from instruction 0 is fine.
    f.blocks[b.0].instructions[1].op = Op::CheckedAdd(one, two);
    assert_eq!(
        brief(&program(vec![f])),
        [
            (Some(0), Some(0), Some(0), ViolationKind::DominanceViolation),
            (Some(0), Some(0), Some(0), ViolationKind::DominanceViolation),
            (Some(0), Some(1), Some(0), ViolationKind::DominanceViolation),
        ]
    );
}

#[test]
fn sibling_branch_value_leaks_into_join() {
    let mut f = choose();
    let shadow = f.blocks[1].instructions[0].result.id;
    f.blocks[3].instructions[0].op = Op::Call {
        target: Callee::Direct(ID),
        args: vec![shadow],
        effects: Effects::default(),
    };
    assert_eq!(
        brief(&program(vec![f])),
        [(
            Some(3),
            Some(0),
            Some(shadow.0),
            ViolationKind::DominanceViolation
        )]
    );
}

#[test]
fn loop_body_value_used_after_exit() {
    // b0 -> b1 (header) -> b2 (body) -> b1, b1 -> b3 (exit) uses body value.
    let span = at(0, 5);
    let mut f = core::Function::new(signature("f", &[("c", Bool)], Int));
    let entry = f.block(span, [(span, Bool)]);
    let header = f.block(span, []);
    let body = f.block(span, []);
    let exit = f.block(span, []);
    let c = f.param(entry, 0);
    f.finish(
        entry,
        span,
        Exit::Jump(Edge {
            target: header,
            args: vec![],
        }),
    );
    f.finish(
        header,
        span,
        Exit::Branch {
            condition: c,
            then_: Edge {
                target: body,
                args: vec![],
            },
            else_: Edge {
                target: exit,
                args: vec![],
            },
        },
    );
    let inner = f.emit(body, span, Int, Op::Literal(Literal::Int(1)));
    f.finish(
        body,
        span,
        Exit::Jump(Edge {
            target: header,
            args: vec![],
        }),
    );
    f.finish(exit, span, Exit::Return(inner));
    assert_eq!(
        brief(&program(vec![f])),
        [(
            Some(3),
            Some(0),
            Some(inner.0),
            ViolationKind::DominanceViolation
        )]
    );
}

#[test]
fn branch_condition_must_be_bool() {
    let mut f = choose();
    let Exit::Branch { condition, .. } = exit_mut(&mut f, 0) else {
        panic!()
    };
    *condition = ValueId(1);
    assert_eq!(
        brief(&program(vec![f])),
        [(Some(0), Some(0), Some(1), mismatch(Bool, Int))]
    );
}

#[test]
fn edge_arity_and_type_against_target_params() {
    let mut f = choose();
    let Exit::Jump(edge) = exit_mut(&mut f, 1) else {
        panic!()
    };
    edge.args.push(ValueId(1));
    let Exit::Jump(edge) = exit_mut(&mut f, 2) else {
        panic!()
    };
    edge.args = vec![ValueId(0)];
    assert_eq!(
        brief(&program(vec![f])),
        [
            (
                Some(1),
                Some(1),
                None,
                ViolationKind::ArityMismatch {
                    expected: 1,
                    found: 2
                }
            ),
            (Some(2), Some(0), Some(0), mismatch(Int, Bool)),
        ]
    );
}

#[test]
fn switch_payload_duplicates_and_exhaustiveness() {
    // Payload Int lands on a Bool parameter.
    let mut f = matcher(E);
    f.blocks[1].params.swap(0, 1);
    let ids: Vec<_> = f.blocks[1].params.iter().map(|d| d.id).collect();
    let (a, b) = (ids[0], ids[1]);
    f.blocks[1].params[0].id = b;
    f.blocks[1].params[1].id = a;
    f.blocks[1].terminator.as_mut().unwrap().kind = Exit::Return(a);
    assert_eq!(
        brief(&program(vec![f])),
        [
            (Some(0), Some(1), None, mismatch(Bool, Int)),
            (Some(0), Some(1), Some(3), mismatch(Int, Bool)),
        ]
    );
    // Payload arity: the case target lacks the implicit payload parameter.
    let mut f = matcher(E);
    let Exit::Switch { cases, .. } = exit_mut(&mut f, 0) else {
        panic!()
    };
    cases[1].variant = VariantId(0);
    assert_eq!(
        brief(&program(vec![f])),
        [
            (
                Some(0),
                Some(1),
                Some(0),
                ViolationKind::DuplicateCase(VariantId(0))
            ),
            (
                Some(0),
                Some(1),
                None,
                ViolationKind::ArityMismatch {
                    expected: 0,
                    found: 1
                }
            ),
            (
                Some(0),
                Some(1),
                Some(0),
                ViolationKind::NonExhaustiveSwitch(VariantId(1))
            ),
        ]
    );
    // A default makes partial coverage acceptable but passes no payload.
    let mut f = matcher(E);
    let Exit::Switch { cases, default, .. } = exit_mut(&mut f, 0) else {
        panic!()
    };
    let none = cases.pop().unwrap();
    *default = Some(none.edge);
    verify(&program(vec![f])).unwrap();
    // Switching on a non-enum.
    let mut f = matcher(E);
    let Exit::Switch { value, .. } = exit_mut(&mut f, 0) else {
        panic!()
    };
    *value = ValueId(3);
    assert_eq!(
        brief(&program(vec![f])),
        [(
            Some(0),
            Some(1),
            Some(3),
            ViolationKind::ShapeMismatch {
                expected: "enum",
                found: Bool
            }
        )]
    );
}

#[test]
fn operand_call_and_return_types() {
    let mut f = choose();
    let Op::CheckedAdd(lhs, _) = &mut f.blocks[1].instructions[0].op else {
        panic!()
    };
    *lhs = ValueId(0); // cond: Bool
    let Op::Call { args, .. } = &mut f.blocks[3].instructions[0].op else {
        panic!()
    };
    args.push(ValueId(3));
    f.blocks[3].instructions[0].result.ty = Bool;
    *exit_mut(&mut f, 3) = Exit::Return(ValueId(0));
    assert_eq!(
        brief(&program(vec![f])),
        [
            (Some(1), Some(0), Some(0), mismatch(Int, Bool)),
            (
                Some(3),
                Some(0),
                Some(5),
                ViolationKind::ArityMismatch {
                    expected: 1,
                    found: 2
                }
            ),
            (Some(3), Some(0), Some(5), mismatch(Int, Bool)),
            (Some(3), Some(1), Some(0), mismatch(Int, Bool)),
        ]
    );
    // Argument type alone.
    let mut f = choose();
    let Op::Call { args, .. } = &mut f.blocks[3].instructions[0].op else {
        panic!()
    };
    args[0] = ValueId(0);
    assert_eq!(
        brief(&program(vec![f])),
        [(Some(3), Some(0), Some(0), mismatch(Int, Bool))]
    );
}

#[test]
fn effects_must_be_declared() {
    let span = at(0, 5);
    let mut f = core::Function::new(signature("f", &[], IrTy::Unit));
    let b = f.block(span, []);
    let unit = f.emit(b, span, IrTy::Unit, Op::Perform(PRINT, vec![]));
    f.finish(b, span, Exit::Return(unit));
    assert_eq!(
        brief(&program(vec![f])),
        [(
            Some(0),
            Some(0),
            None,
            ViolationKind::UndeclaredEffect(PRINT)
        )]
    );
}

/// The handlers of `Console.capture` and `Console.handle` take the console,
/// and a capture reads its own buffer. Nothing else is exempt.
#[test]
fn console_handlers_have_narrow_exemptions() {
    for (name, p, expected) in ir_console::cases() {
        let found: Vec<_> = match verify(&p) {
            Ok(_) => vec![],
            Err(found) => found.into_iter().map(|v| v.kind).collect(),
        };
        assert_eq!(found, expected, "{name}");
    }
}

#[test]
fn entry_signature_and_edges_to_entry() {
    let mut f = choose();
    f.blocks[0].params[2].ty = Bool;
    let Exit::Jump(edge) = exit_mut(&mut f, 2) else {
        panic!()
    };
    edge.target = BlockId(0);
    let v = brief(&program(vec![f]));
    assert_eq!(
        v,
        [
            (Some(0), None, None, ViolationKind::EntrySignatureMismatch),
            // v2 is now Bool, so the add operand mismatches too.
            (Some(1), Some(0), Some(2), mismatch(Int, Bool)),
            (Some(2), Some(0), None, ViolationKind::EdgeToEntry),
        ]
    );
}

#[test]
fn missing_terminator_and_duplicate_definition() {
    let mut f = choose();
    f.blocks[2].terminator = None;
    f.blocks[3].instructions[0].result.id = ValueId(4);
    *exit_mut(&mut f, 3) = Exit::Return(ValueId(4));
    assert_eq!(
        brief(&program(vec![f])),
        [
            (Some(2), Some(0), None, ViolationKind::MissingTerminator),
            (
                Some(3),
                Some(0),
                Some(4),
                ViolationKind::DuplicateDefinition
            ),
        ]
    );
    // The first definition (b1) wins. With b2 open, b1 is the only path
    // into b3 and dominates it, so `return v4` there is available.
}

#[test]
fn ids_spans_and_open_types() {
    let mut f = choose();
    f.blocks[1].instructions[0].result.id = ValueId(40);
    f.blocks[1].instructions[0].result.span.file = 3;
    let Exit::Jump(edge) = exit_mut(&mut f, 1) else {
        panic!()
    };
    edge.args = vec![ValueId(40)];
    edge.target = BlockId(9);
    f.blocks[3].params[0].ty = IrTy::Param(TypeParamId(0));
    let v = brief(&program(vec![f]));
    assert_eq!(
        v,
        [
            (Some(1), Some(0), Some(40), ViolationKind::ValueOutOfRange),
            (Some(1), Some(0), None, ViolationKind::SpanOutOfRange),
            (
                Some(1),
                Some(1),
                None,
                ViolationKind::UnknownBlock(BlockId(9))
            ),
            (
                Some(2),
                Some(0),
                Some(1),
                mismatch(IrTy::Param(TypeParamId(0)), Int)
            ),
            (Some(3), None, None, ViolationKind::OpenType),
            (
                Some(3),
                Some(0),
                Some(3),
                mismatch(Int, IrTy::Param(TypeParamId(0)))
            ),
        ]
    );
    // An empty body has no entry.
    let f = core::Function::new(signature("f", &[], Int));
    assert_eq!(
        brief(&program(vec![f])),
        [(None, None, None, ViolationKind::MissingEntry)]
    );
}

#[test]
fn violations_are_sorted_across_functions() {
    let mut bad0 = id();
    bad0.blocks[0].terminator = None;
    let mut bad1 = choose();
    bad1.blocks[0].terminator = None;
    let mut p = program(vec![bad1]);
    p.functions[0] = bad0;
    let keys: Vec<_> = violations(&p).iter().map(Violation::sort_key).collect();
    let mut sorted = keys.clone();
    sorted.sort();
    assert_eq!(keys, sorted);
    assert_eq!(keys[0].0, Some(FnId(0)));
    assert!(keys.iter().any(|k| k.0 == Some(FnId(1))));
}

/// (function, declaration, span.file, kind) of each violation in order.
fn decl_brief(
    p: &Program<core::Function>,
) -> Vec<(Option<FnId>, Option<Declaration>, usize, ViolationKind)> {
    violations(p)
        .into_iter()
        .map(|v| (v.function, v.declaration, v.span.file, v.kind))
        .collect()
}

#[test]
fn declarations_name_known_modules() {
    let mut p = program(vec![]);
    p.adts[POINT.0].module = ModuleId(99);
    p.functions[0].signature.module = ModuleId(7);
    assert_eq!(
        decl_brief(&p),
        [
            (
                None,
                Some(Declaration::Adt(POINT)),
                2,
                ViolationKind::UnknownModule(ModuleId(99))
            ),
            (Some(ID), None, 2, ViolationKind::UnknownModule(ModuleId(7))),
        ]
    );
    // With no modules at all, every declaration's module is unknown.
    let mut p = program(vec![]);
    p.modules.clear();
    let kinds: Vec<_> = decl_brief(&p).into_iter().map(|v| v.3).collect();
    assert_eq!(kinds, vec![ViolationKind::UnknownModule(ModuleId(0)); 4]);
}

#[test]
fn adt_fields_are_scoped_and_closed() {
    let mut p = program(vec![]);
    let Shape::Enum(variants) = &mut p.adts[OPT.0].shape else {
        panic!()
    };
    variants[1].1 = vec![
        field("1", IrTy::Param(TypeParamId(1))),
        field(
            "2",
            IrTy::Function(
                vec![IrTy::Dyn(TraitId(0), vec![])],
                Box::new(IrTy::Adt(AdtId(9), vec![])),
                Effects {
                    operations: [EffectOpId(5)].into(),
                    tail: Some(RowParamId(0)),
                },
            ),
        ),
        field("3", IrTy::Adt(OPT, vec![])),
        field("4", IrTy::Environment(FnId(3))),
    ];
    let opt = Some(Declaration::Adt(OPT));
    assert_eq!(
        decl_brief(&p),
        [
            (
                None,
                opt,
                2,
                ViolationKind::UnknownTypeParam(TypeParamId(1))
            ),
            (None, opt, 2, ViolationKind::UnknownTrait(TraitId(0))),
            (None, opt, 2, ViolationKind::UnknownAdt(AdtId(9))),
            (None, opt, 2, ViolationKind::UnknownEffect(EffectOpId(5))),
            (None, opt, 2, ViolationKind::OpenEffectRow),
            (
                None,
                opt,
                2,
                ViolationKind::ArityMismatch {
                    expected: 1,
                    found: 0
                }
            ),
            (None, opt, 2, ViolationKind::UnknownFunction(FnId(3))),
        ]
    );
}

#[test]
fn declaration_spans_are_in_range() {
    let mut p = program(vec![]);
    p.modules[0].span.file = 3;
    p.traits.push(named("Show", at(0, 1)));
    p.traits[0].span.file = 4;
    p.operations[0].item.span.file = 5;
    let opt = &mut p.adts[OPT.0];
    opt.item.span.file = 6;
    opt.params[0].span.file = 7;
    let Shape::Enum(variants) = &mut opt.shape else {
        panic!()
    };
    variants[0].0.span.file = 8;
    variants[0].1[0].item.span.file = 9;
    let Shape::Record(fields) = &mut p.adts[POINT.0].shape else {
        panic!()
    };
    fields[1].item.span.file = 10;
    let sig = &mut p.functions[0].signature;
    sig.item.span.file = 11;
    sig.params[0].item.span.file = 12;
    let out = ViolationKind::SpanOutOfRange;
    let opt = Some(Declaration::Adt(OPT));
    assert_eq!(
        decl_brief(&p),
        [
            (None, Some(Declaration::Module(ModuleId(0))), 3, out.clone()),
            (None, Some(Declaration::Trait(TraitId(0))), 4, out.clone()),
            (
                None,
                Some(Declaration::Operation(EffectOpId(0))),
                5,
                out.clone()
            ),
            (None, opt, 6, out.clone()),
            (None, opt, 7, out.clone()),
            (None, opt, 8, out.clone()),
            (None, opt, 9, out.clone()),
            (None, Some(Declaration::Adt(POINT)), 10, out.clone()),
            (Some(ID), None, 11, out.clone()),
            (Some(ID), None, 12, out),
        ]
    );
}

#[test]
fn unknown_switch_variant_still_checks_its_target() {
    let mut f = matcher(E);
    let Exit::Switch { cases, .. } = exit_mut(&mut f, 0) else {
        panic!()
    };
    cases[0].variant = VariantId(5);
    cases[0].edge.target = BlockId(0);
    cases[1].variant = VariantId(6);
    cases[1].edge.target = BlockId(9);
    let kinds: Vec<_> = brief(&program(vec![f])).into_iter().map(|v| v.3).collect();
    assert_eq!(
        kinds,
        [
            ViolationKind::UnknownVariant(VariantId(5)),
            ViolationKind::EdgeToEntry,
            ViolationKind::UnknownVariant(VariantId(6)),
            ViolationKind::UnknownBlock(BlockId(9)),
            ViolationKind::NonExhaustiveSwitch(VariantId(0)),
            ViolationKind::NonExhaustiveSwitch(VariantId(1)),
        ]
    );
}
