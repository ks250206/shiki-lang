//! The shared Core IR corpus (ADR 0264). Every program of
//! `crates/shiki-interpreter/tests/ir_verify_dump.rs`, built the same way,
//! plus cases for the operations and declarations that file does not
//! reject. Invalid IR is made by editing pub fields.
use IrTy::{Bool, Int};
use shiki_interpreter::ir::{
    core::{self, Callee, Edge, Exit, Op, SwitchCase},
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
fn edge(target: BlockId, args: Vec<ValueId>) -> Edge {
    Edge { target, args }
}

const ID: FnId = FnId(0);
const PRINT: EffectOpId = EffectOpId(0);
/// enum E { Some(Int), None }
const E: AdtId = AdtId(0);
/// enum Opt[T] { Has(T), Empty }
const OPT: AdtId = AdtId(1);
/// struct Point { x: Int, y: Bool }
const POINT: AdtId = AdtId(2);
/// struct Unit {}, added by the cases that need it.
const UNIT_RECORD: AdtId = AdtId(3);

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
            then_: edge(yes, vec![]),
            else_: edge(no, vec![]),
        },
    );
    let shadow = f.emit(yes, at(59, 64), Int, Op::CheckedAdd(a, f.param(entry, 2)));
    for (block, value, span) in [(yes, shadow, at(66, 67)), (no, a, at(78, 79))] {
        f.finish(block, span, Exit::Jump(edge(join, vec![value])));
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
                    edge: edge(some, vec![flag]),
                },
                SwitchCase {
                    variant: VariantId(1),
                    edge: edge(none, vec![]),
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

fn exit_mut(f: &mut core::Function, b: usize) -> &mut Exit {
    &mut f.blocks[b].terminator.as_mut().unwrap().kind
}

fn loop_record_effect() -> core::Function {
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
        point,
        Op::Record(vec![(FieldId(1), yes), (FieldId(0), n)]),
    );
    f.finish(entry, span, Exit::Jump(edge(header, vec![n])));
    let i = f.param(header, 0);
    let flag = f.emit(header, span, Bool, Op::Field(rec, FieldId(1)));
    f.finish(
        header,
        span,
        Exit::Branch {
            condition: flag,
            then_: edge(body, vec![]),
            else_: edge(exit, vec![]),
        },
    );
    f.emit(body, span, IrTy::Unit, Op::Perform(PRINT, vec![i]));
    let next = f.emit(body, span, Int, Op::CheckedAdd(i, n));
    f.finish(body, span, Exit::Jump(edge(header, vec![next])));
    f.finish(exit, span, Exit::Return(i));
    // Unreachable, yet structurally sound: uses a value from entry.
    f.finish(dead, span, Exit::Return(n));
    f
}

/// Every op once, with a function type everywhere: printable, not valid.
fn every_op() -> core::Function {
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
        Op::Text("式\u{301}🍎\"\t".into()),
        Op::ByteLength(u),
        Op::Update {
            source: arr,
            index: x,
            value: x,
        },
        Op::Push(arr, x),
        Op::Concat(u, u),
        Op::Own(u),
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
    f
}

/// Names and trap text that need escaping, including a control character.
fn quoting() -> core::Function {
    let mut f = core::Function::new(signature("q\"\\\n\u{1}é\u{7f}\u{9f}式", &[], IrTy::Never));
    let b = f.block(at(0, 1), []);
    f.finish(
        b,
        at(0, 1),
        Exit::Trap {
            code: "SHK-R001".into(),
            message: "tab\there\r\u{0}\u{1b}🍎".into(),
        },
    );
    f
}

/// Records, fields, variants, arrays, views and closures used correctly.
fn aggregates() -> core::Function {
    let span = at(3, 4);
    let point = IrTy::Adt(POINT, vec![]);
    let opt = IrTy::Adt(OPT, vec![IrTy::String]);
    let mut f = core::Function::new(signature(
        "agg",
        &[("s", IrTy::String), ("xs", IrTy::Array(Box::new(Int)))],
        IrTy::StrView,
    ));
    let b = f.block(
        span,
        [(span, IrTy::String), (span, IrTy::Array(Box::new(Int)))],
    );
    let (s, xs) = (f.param(b, 0), f.param(b, 1));
    let zero = f.emit(b, span, Int, Op::Literal(Literal::Int(0)));
    let yes = f.emit(b, span, Bool, Op::Literal(Literal::Bool(false)));
    let p = f.emit(
        b,
        span,
        point,
        Op::Record(vec![(FieldId(0), zero), (FieldId(1), yes)]),
    );
    f.emit(b, span, Int, Op::Field(p, FieldId(0)));
    let has = f.emit(b, span, opt, Op::Variant(VariantId(0), vec![s]));
    f.emit(b, span, Bool, Op::IsVariant(has, VariantId(1)));
    f.emit(b, span, Int, Op::Length(xs));
    f.emit(b, span, Int, Op::Index(xs, zero));
    f.emit(
        b,
        span,
        IrTy::Slice(Box::new(Int)),
        Op::View {
            source: xs,
            start: zero,
            end: zero,
        },
    );
    let env = f.emit(
        b,
        span,
        IrTy::Environment(FnId(2)),
        Op::Environment(FnId(2), vec![zero]),
    );
    f.emit(b, span, Int, Op::Capture(env, FieldId(0)));
    let closure = f.emit(
        b,
        span,
        IrTy::Function(vec![Int], Box::new(Int), Effects::default()),
        Op::Closure(FnId(2), env),
    );
    f.emit(
        b,
        span,
        Int,
        Op::Call {
            target: Callee::Closure(closure),
            args: vec![zero],
            effects: Effects::default(),
        },
    );
    let view = f.emit(
        b,
        span,
        IrTy::StrView,
        Op::View {
            source: s,
            start: zero,
            end: zero,
        },
    );
    f.finish(b, span, Exit::Return(view));
    f
}

/// Arrays, strings and views lowered from source (ADR 0268): updates of
/// `let mut` bindings joined after an `if`, views, `local` parameters.
fn lowered_sequences() -> Program<core::Function> {
    let source = "fn head(local xs: Slice[Int]) -> Int { let local p = xs.view(0, 2); p[0] + p[1] }
fn rows(c: Bool) -> Array[Array[Int]] {
  let mut m = [[1, 2], [3, 4]];
  let r = m;
  if c { m[1][0] = 7 } else { m = m.push([5]) };
  m[0] = m[0].push(head(r[1].as_slice()));
  m
}
fn text(local v: StrView) -> String {
  let mut s = \"式🍎\";
  s += v.view(1, 2).to_string();
  s + \"e\\u{301}\"
}
fn main() {
  let r = text(\"abc\".as_view()).byte_len() + rows(true).len()
}
";
    let ast = shiki_syntax::parse(source).unwrap();
    let checked = shiki_interpreter::check(&ast).unwrap();
    lower_checked_to_core(&checked).unwrap()
}

/// `f(local xs: Slice[Int])` returning a view of `xs` through a join,
/// passing one to `keep(v: Slice[Int])` and to a function value, and
/// returning a copy, which is allowed.
fn escaping() -> Program<core::Function> {
    let span = at(2, 3);
    let slice = IrTy::Slice(Box::new(Int));
    let mut keep = core::Function::new(signature("keep", &[("v", slice.clone())], Int));
    let b = keep.block(span, [(span, slice.clone())]);
    let n = keep.emit(b, span, Int, Op::Length(keep.param(b, 0)));
    keep.finish(b, span, Exit::Return(n));
    let mut sig = signature(
        "f",
        &[
            ("xs", slice.clone()),
            (
                "g",
                IrTy::Function(vec![slice.clone()], Box::new(Int), Effects::default()),
            ),
        ],
        slice.clone(),
    );
    sig.params[0].local = true;
    let mut f = core::Function::new(sig);
    let fn_ty = IrTy::Function(vec![slice.clone()], Box::new(Int), Effects::default());
    let b = f.block(span, [(span, slice.clone()), (span, fn_ty)]);
    let (xs, g) = (f.param(b, 0), f.param(b, 1));
    let zero = f.emit(b, span, Int, Op::Literal(Literal::Int(0)));
    let view = f.emit(
        b,
        span,
        slice.clone(),
        Op::View {
            source: xs,
            start: zero,
            end: zero,
        },
    );
    f.emit(
        b,
        span,
        Int,
        Op::Call {
            target: Callee::Direct(FnId(1)),
            args: vec![view],
            effects: Effects::default(),
        },
    );
    f.emit(
        b,
        span,
        Int,
        Op::Call {
            target: Callee::Closure(g),
            args: vec![xs],
            effects: Effects::default(),
        },
    );
    f.emit(b, span, IrTy::Array(Box::new(Int)), Op::Own(view));
    let join = f.block(span, [(span, slice.clone())]);
    f.finish(b, span, Exit::Jump(edge(join, vec![view])));
    let w = f.param(join, 0);
    f.finish(join, at(4, 5), Exit::Return(w));
    program(vec![keep, f])
}

fn record(name: &str, fields: Vec<Field>) -> Adt {
    Adt {
        named_variants: Vec::new(),
        module: ModuleId(0),
        item: named(name, at(0, 1)),
        params: vec![],
        shape: Shape::Record(fields),
        affine: false,
    }
}

/// After the base ADTs, `A0 { x: leaf }` and `An { l: A(n-1), r: A(n-1) }`
/// up to `A32`, with `f(local p: A32) -> A32 { p }`: a type DAG with `2^32`
/// paths that the per-ADT borrow summary visits once per field (ADR 0268).
fn borrow_dag(leaf: IrTy) -> Program<core::Function> {
    let mut p = program(vec![]);
    let base = p.adts.len();
    for n in 0..=32 {
        let name = format!("A{n}");
        p.adts.push(if n == 0 {
            record(&name, vec![field("x", leaf.clone())])
        } else {
            let prev = IrTy::Adt(AdtId(base + n - 1), vec![]);
            record(&name, vec![field("l", prev.clone()), field("r", prev)])
        });
    }
    let top = IrTy::Adt(AdtId(base + 32), vec![]);
    let mut sig = signature("f", &[("p", top.clone())], top.clone());
    sig.params[0].local = true;
    let mut f = core::Function::new(sig);
    let b = f.block(at(0, 20), [(at(7, 8), top)]);
    f.finish(b, at(15, 16), Exit::Return(f.param(b, 0)));
    p.functions.push(f);
    p
}

/// Builds an aggregate of the `local` parameter in the entry block.
type Build = Box<dyn Fn(&mut core::Function, BlockId, ValueId) -> ValueId>;

/// A `local` view escaping inside `[xs]`, a record, a variant, a closure's
/// environment, and through a join with a view that is not `local`.
fn escaping_aggregates() -> Program<core::Function> {
    let span = at(2, 3);
    let slice = IrTy::Slice(Box::new(Int));
    let mut p = program(vec![]);
    let holder = AdtId(p.adts.len());
    p.adts
        .push(record("Holder", vec![field("v", slice.clone())]));
    let maybe = AdtId(p.adts.len());
    p.adts.push(Adt {
        named_variants: Vec::new(),
        module: ModuleId(0),
        item: named("Maybe", at(0, 1)),
        params: vec![],
        shape: Shape::Enum(vec![
            (named("Some", at(0, 1)), vec![field("0", slice.clone())]),
            (named("None", at(0, 1)), vec![]),
        ]),
        affine: false,
    });
    let first = p.functions.len();
    let lambda = FnId(first + 3);
    let closure = IrTy::Function(vec![], Box::new(Int), Effects::default());
    let array = IrTy::Array(Box::new(slice.clone()));
    let builds: Vec<(&str, IrTy, Build)> = vec![
        (
            "in_array",
            array.clone(),
            Box::new(move |f, b, xs| f.emit(b, span, array.clone(), Op::Array(vec![xs]))),
        ),
        (
            "in_record",
            IrTy::Adt(holder, vec![]),
            Box::new(move |f, b, xs| {
                f.emit(
                    b,
                    span,
                    IrTy::Adt(holder, vec![]),
                    Op::Record(vec![(FieldId(0), xs)]),
                )
            }),
        ),
        (
            "in_variant",
            IrTy::Adt(maybe, vec![]),
            Box::new(move |f, b, xs| {
                f.emit(
                    b,
                    span,
                    IrTy::Adt(maybe, vec![]),
                    Op::Variant(VariantId(0), vec![xs]),
                )
            }),
        ),
    ];
    for (name, result, build) in builds {
        let mut sig = signature(name, &[("xs", slice.clone())], result);
        sig.params[0].local = true;
        let mut f = core::Function::new(sig);
        let b = f.block(span, [(span, slice.clone())]);
        let xs = f.param(b, 0);
        let v = build(&mut f, b, xs);
        f.finish(b, at(4, 5), Exit::Return(v));
        p.functions.push(f);
    }
    // The lifted `fn() { xs.len() }` and `in_closure` returning it.
    let mut g = core::Function::new(signature(
        "<closure>",
        &[("$env", IrTy::Environment(lambda))],
        Int,
    ));
    g.lifted = Some(core::LiftedKind::Lambda);
    g.captures = vec![slice.clone()];
    let b = g.block(span, [(span, IrTy::Environment(lambda))]);
    let env = g.param(b, 0);
    let v = g.emit(b, span, slice.clone(), Op::Capture(env, FieldId(0)));
    let n = g.emit(b, span, Int, Op::Length(v));
    g.finish(b, span, Exit::Return(n));
    p.functions.push(g);
    let mut sig = signature("in_closure", &[("xs", slice.clone())], closure.clone());
    sig.params[0].local = true;
    let mut f = core::Function::new(sig);
    let b = f.block(span, [(span, slice.clone())]);
    let xs = f.param(b, 0);
    let env = f.emit(
        b,
        span,
        IrTy::Environment(lambda),
        Op::Environment(lambda, vec![xs]),
    );
    let c = f.emit(b, span, closure, Op::Closure(lambda, env));
    f.finish(b, at(4, 5), Exit::Return(c));
    p.functions.push(f);
    // `if c { xs } else { ys }`.
    let mut sig = signature(
        "joined",
        &[("c", Bool), ("xs", slice.clone()), ("ys", slice.clone())],
        slice.clone(),
    );
    sig.params[1].local = true;
    let mut f = core::Function::new(sig);
    let b = f.block(
        span,
        [(span, Bool), (span, slice.clone()), (span, slice.clone())],
    );
    let join = f.block(span, [(span, slice.clone())]);
    let (c, xs, ys) = (f.param(b, 0), f.param(b, 1), f.param(b, 2));
    f.finish(
        b,
        span,
        Exit::Branch {
            condition: c,
            then_: edge(join, vec![xs]),
            else_: edge(join, vec![ys]),
        },
    );
    let w = f.param(join, 0);
    f.finish(join, at(4, 5), Exit::Return(w));
    p.functions.push(f);
    p
}

/// Operand shapes and types of the sequence operations.
fn bad_sequences() -> core::Function {
    let span = at(1, 2);
    let slice = IrTy::Slice(Box::new(Int));
    let mut f = core::Function::new(signature("bad", &[("xs", slice.clone()), ("n", Int)], Int));
    let b = f.block(span, [(span, slice.clone()), (span, Int)]);
    let (xs, n) = (f.param(b, 0), f.param(b, 1));
    let text = f.emit(b, span, Int, Op::Text("x".into()));
    f.emit(b, span, Int, Op::ByteLength(n));
    f.emit(
        b,
        span,
        slice.clone(),
        Op::Update {
            source: xs,
            index: n,
            value: n,
        },
    );
    let arr = f.emit(b, span, IrTy::Array(Box::new(Int)), Op::Array(vec![n]));
    f.emit(b, span, IrTy::Array(Box::new(Int)), Op::Push(arr, xs));
    f.emit(b, span, IrTy::Array(Box::new(Bool)), Op::Push(arr, n));
    f.emit(b, span, IrTy::String, Op::Concat(text, n));
    f.emit(b, span, IrTy::String, Op::Own(xs));
    f.emit(b, span, Int, Op::Own(arr));
    f.finish(b, span, Exit::Return(n));
    f
}

/// The lifted body of the closure in `aggregates`: (env f2, Int) -> Int.
fn lifted() -> core::Function {
    let span = at(5, 6);
    let mut f = core::Function::new(signature(
        "lifted",
        &[("env", IrTy::Environment(FnId(2))), ("y", Int)],
        Int,
    ));
    f.lifted = Some(core::LiftedKind::Lambda);
    f.captures.push(Int);
    let b = f.block(span, [(span, IrTy::Environment(FnId(2))), (span, Int)]);
    let y = f.param(b, 1);
    f.finish(b, span, Exit::Return(y));
    f
}

/// Shape, field and declaration errors in instructions.
fn bad_aggregates() -> core::Function {
    let span = at(1, 2);
    let point = IrTy::Adt(POINT, vec![]);
    let mut sig = signature("bad", &[("x", Int)], Int);
    sig.params[0].local = true;
    let mut f = core::Function::new(sig);
    let b = f.block(span, [(span, Int)]);
    let x = f.param(b, 0);
    let p = f.emit(
        b,
        span,
        point.clone(),
        Op::Record(vec![(FieldId(0), x), (FieldId(0), x), (FieldId(4), x)]),
    );
    f.emit(b, span, Int, Op::Record(vec![(FieldId(0), x)]));
    f.emit(b, span, Bool, Op::Field(p, FieldId(0)));
    f.emit(b, span, Int, Op::Field(p, FieldId(7)));
    f.emit(b, span, Int, Op::Field(x, FieldId(0)));
    f.emit(b, span, Int, Op::Field(ValueId(60), FieldId(0)));
    f.emit(
        b,
        span,
        IrTy::Adt(E, vec![]),
        Op::Variant(VariantId(0), vec![x, x]),
    );
    f.emit(
        b,
        span,
        IrTy::Adt(E, vec![]),
        Op::Variant(VariantId(3), vec![x]),
    );
    f.emit(b, span, Int, Op::Variant(VariantId(0), vec![x]));
    f.emit(b, span, Int, Op::IsVariant(p, VariantId(0)));
    f.emit(b, span, Int, Op::Array(vec![x]));
    f.emit(b, span, IrTy::Array(Box::new(Bool)), Op::Array(vec![x]));
    f.emit(b, span, Bool, Op::Length(x));
    f.emit(b, span, Int, Op::Index(x, p));
    f.emit(
        b,
        span,
        IrTy::Slice(Box::new(Int)),
        Op::View {
            source: x,
            start: x,
            end: x,
        },
    );
    f.emit(
        b,
        span,
        IrTy::Slice(Box::new(Int)),
        Op::View {
            source: p,
            start: x,
            end: x,
        },
    );
    f.emit(b, span, Int, Op::Environment(FnId(9), vec![x]));
    f.emit(b, span, Int, Op::Environment(ID, vec![x]));
    f.emit(b, span, Int, Op::Capture(x, FieldId(0)));
    f.emit(b, span, Int, Op::Closure(FnId(8), x));
    f.emit(b, span, Int, Op::Closure(ID, x));
    f.emit(
        b,
        span,
        Int,
        Op::Call {
            target: Callee::Closure(x),
            args: vec![x],
            effects: Effects::default(),
        },
    );
    f.emit(
        b,
        span,
        Int,
        Op::Call {
            target: Callee::Dyn {
                receiver: x,
                method: ID,
            },
            args: vec![x],
            effects: Effects::default(),
        },
    );
    f.emit(
        b,
        span,
        Int,
        Op::Call {
            target: Callee::Direct(FnId(5)),
            args: vec![x],
            effects: Effects {
                operations: [PRINT, EffectOpId(4)].into(),
                tail: Some(RowParamId(0)),
            },
        },
    );
    f.emit(b, span, IrTy::Unit, Op::Handle(EffectOpId(3), x, x));
    f.emit(b, span, IrTy::Unit, Op::Perform(EffectOpId(3), vec![x]));
    f.emit(
        b,
        span,
        IrTy::Adt(AdtId(7), vec![IrTy::Dyn(TraitId(2), vec![Int])]),
        Op::Literal(Literal::Unit),
    );
    f.emit(
        b,
        span,
        IrTy::Adt(OPT, vec![]),
        Op::Literal(Literal::Int(i64::MIN)),
    );
    f.finish(b, span, Exit::Unreachable);
    f
}

/// A callee with a printing row called without listing it.
fn bad_call_row() -> core::Function {
    let span = at(2, 3);
    let mut f = core::Function::new(signature("caller", &[], Int));
    let b = f.block(span, []);
    let one = f.emit(b, span, Int, Op::Literal(Literal::Int(1)));
    let r = f.emit(
        b,
        span,
        Int,
        Op::Call {
            target: Callee::Direct(FnId(2)),
            args: vec![one],
            effects: Effects::default(),
        },
    );
    f.finish(b, span, Exit::Return(r));
    f
}

/// 0 -> {1, 2}, 1 <-> 2: neither loop entry dominates the other.
fn irreducible() -> core::Function {
    let span = at(0, 5);
    let mut f = core::Function::new(signature("f", &[("c", Bool)], Int));
    let entry = f.block(span, [(span, Bool)]);
    let left = f.block(span, []);
    let right = f.block(span, []);
    let c = f.param(entry, 0);
    f.finish(
        entry,
        span,
        Exit::Branch {
            condition: c,
            then_: edge(left, vec![]),
            else_: edge(right, vec![]),
        },
    );
    let one = f.emit(left, span, Int, Op::Literal(Literal::Int(1)));
    f.finish(
        left,
        span,
        Exit::Branch {
            condition: c,
            then_: edge(right, vec![]),
            else_: edge(left, vec![]),
        },
    );
    let two = f.emit(right, span, Int, Op::CheckedAdd(one, one));
    f.finish(
        right,
        span,
        Exit::Branch {
            condition: c,
            then_: edge(left, vec![]),
            else_: edge(BlockId(1), vec![two]),
        },
    );
    f
}

fn loop_exit() -> core::Function {
    // b0 -> b1 (header) -> b2 (body) -> b1, b1 -> b3 (exit) uses body value.
    let span = at(0, 5);
    let mut f = core::Function::new(signature("f", &[("c", Bool)], Int));
    let entry = f.block(span, [(span, Bool)]);
    let header = f.block(span, []);
    let body = f.block(span, []);
    let exit = f.block(span, []);
    let c = f.param(entry, 0);
    f.finish(entry, span, Exit::Jump(edge(header, vec![])));
    f.finish(
        header,
        span,
        Exit::Branch {
            condition: c,
            then_: edge(body, vec![]),
            else_: edge(exit, vec![]),
        },
    );
    let inner = f.emit(body, span, Int, Op::Literal(Literal::Int(1)));
    f.finish(body, span, Exit::Jump(edge(header, vec![])));
    f.finish(exit, span, Exit::Return(inner));
    f
}

/// Every program of the corpus, by name, in a fixed order.
/// `[]`, an empty record and the payload-less variants of `E` and `Opt`.
fn empty_aggregates() -> core::Function {
    let span = at(0, 3);
    let mut f = core::Function::new(signature("empty", &[], IrTy::Unit));
    let b = f.block(span, []);
    f.emit(b, span, IrTy::Array(Box::new(Int)), Op::Array(vec![]));
    f.emit(b, span, IrTy::Adt(UNIT_RECORD, vec![]), Op::Record(vec![]));
    f.emit(
        b,
        span,
        IrTy::Adt(E, vec![]),
        Op::Variant(VariantId(1), vec![]),
    );
    f.emit(
        b,
        span,
        IrTy::Adt(OPT, vec![Int]),
        Op::Variant(VariantId(1), vec![]),
    );
    let unit = f.emit(b, span, IrTy::Unit, Op::Literal(Literal::Unit));
    f.finish(b, span, Exit::Return(unit));
    f
}

/// Entry returns; b1 and b2 jump to each other, unreachable from entry, and
/// b2 uses a value of b1 (vacuously dominated, ADR 0261).
fn unreachable_cycle() -> core::Function {
    let span = at(0, 4);
    let mut f = core::Function::new(signature("cycle", &[("n", Int)], Int));
    let entry = f.block(span, [(span, Int)]);
    let first = f.block(span, [(span, Int)]);
    let second = f.block(span, [(span, Int)]);
    f.finish(entry, span, Exit::Return(f.param(entry, 0)));
    let p = f.param(first, 0);
    let x = f.emit(first, span, Int, Op::CheckedAdd(p, p));
    f.finish(first, span, Exit::Jump(edge(second, vec![x])));
    let q = f.param(second, 0);
    let y = f.emit(second, span, Int, Op::CheckedAdd(x, q));
    f.finish(second, span, Exit::Jump(edge(first, vec![y])));
    f
}

/// The Phase 1b program, lowered from source by `ir::lower_checked_to_core`.
fn lowered_choose() -> Program<core::Function> {
    let source = "fn choose(flag: Bool, a: Int, b: Int) -> Int {\n  if flag { a + b } else { a }\n}\nfn main() {\n  let r = choose(true, Int.MAX, 1)\n}\n";
    let ast = shiki_syntax::parse(source).unwrap();
    let checked = shiki_interpreter::check(&ast).unwrap();
    lower_checked_to_core(&checked).unwrap()
}

/// Specializations, a generic closure and trait objects (ADR 0265, ADR
/// 0267), lowered from source by `ir::lower_checked_to_core`.
const OBJECTS: &str = "trait Score {
  fn score(self: Self) -> Int
  fn twice(self: Self) -> Int { self.score() + self.score() }
}
impl Score for Int { fn score(self: Self) -> Int { self + 1 } }
impl Score for Bool { fn score(self: Self) -> Int { if self { 10 } else { 20 } } }
fn id[T](x: T) -> T { x }
fn make_fn[T](x: T) -> fn() -> T { fn() { x } }
fn via(s: dyn Score) -> Int { s.twice() + s.score() }
fn main() {
  let s: dyn Score = id(true)
  let f = make_fn(3)
  let r = via(s) + via(f()) + id(1)
}
";

fn lowered_objects() -> Program<core::Function> {
    let ast = shiki_syntax::parse(OBJECTS).unwrap();
    let checked = shiki_interpreter::check(&ast).unwrap();
    lower_checked_to_core(&checked).unwrap()
}

fn position(p: &Program<core::Function>, test: impl Fn(&core::Function) -> bool) -> usize {
    p.functions.iter().position(test).unwrap()
}

fn named_fn(p: &Program<core::Function>, name: &str) -> usize {
    position(p, |f| f.signature.item.name == name)
}

fn ops(p: &mut Program<core::Function>) -> impl Iterator<Item = &mut Op> {
    p.functions
        .iter_mut()
        .flat_map(|f| &mut f.blocks)
        .flat_map(|b| &mut b.instructions)
        .map(|i| &mut i.op)
}

/// The `make_dyn` instructions of `main`, in order: of `true`, then `f()`.
fn make_dyns(p: &mut Program<core::Function>) -> Vec<&mut core::Instruction> {
    let main = named_fn(p, "main");
    p.functions[main]
        .blocks
        .iter_mut()
        .flat_map(|b| &mut b.instructions)
        .filter(|i| matches!(i.op, Op::MakeDyn { .. }))
        .collect()
}

fn object_cases(add: &mut impl FnMut(&'static str, Program<core::Function>)) {
    add("specialization_closure_and_dyn_dispatch", lowered_objects());

    let mut p = lowered_objects();
    let mut made = make_dyns(&mut p);
    let object = made[0].result.id;
    let Op::MakeDyn { value, .. } = &mut made[1].op else {
        panic!()
    };
    *value = object;
    add("make_dyn_of_a_trait_object", p);

    let mut p = lowered_objects();
    for i in make_dyns(&mut p) {
        let Op::MakeDyn { methods, .. } = &mut i.op else {
            panic!()
        };
        methods.pop();
    }
    add("make_dyn_table_length", p);

    let mut p = lowered_objects();
    let wrong = position(&p, |f| {
        f.signature.item.name == "make_fn" && f.instance.as_ref().is_some_and(|i| i.types == [Int])
    });
    let decl = position(&p, |f| f.declaration.is_some());
    let mut made = make_dyns(&mut p);
    let Op::MakeDyn { methods, .. } = &mut made[1].op else {
        panic!()
    };
    methods[1] = FnId(wrong);
    let Op::MakeDyn { methods, .. } = &mut made[0].op else {
        panic!()
    };
    methods[0] = FnId(decl);
    add("make_dyn_method_signature_and_declaration_row", p);

    let mut p = lowered_objects();
    let decl = position(&p, |f| f.declaration.is_some());
    let via = named_fn(&p, "via");
    for op in ops(&mut p) {
        match op {
            Op::Call {
                target: Callee::Direct(f),
                ..
            } if *f == FnId(via) => *f = FnId(decl),
            Op::Closure(f, _) | Op::Environment(f, _) => *f = FnId(decl),
            _ => {}
        }
    }
    add("direct_call_closure_and_environment_of_a_declaration", p);

    let mut p = lowered_objects();
    let score = named_fn(&p, "Int.score");
    for op in ops(&mut p) {
        if let Op::Call {
            target: Callee::Dyn { method, .. },
            ..
        } = op
        {
            *method = FnId(score);
        }
    }
    add("dyn_call_to_an_implementation", p);

    let mut p = lowered_objects();
    let f = position(&p, |f| f.instance.is_some());
    p.functions[f].instance.as_mut().unwrap().types[0] = IrTy::Param(TypeParamId(0));
    add("open_instance_types", p);

    let mut p = lowered_objects();
    let decls: Vec<usize> = (0..p.functions.len())
        .filter(|&i| p.functions[i].declaration.is_some())
        .collect();
    p.functions[decls[0]].declaration = None;
    p.functions[decls[1]].declaration = Some((TraitId(0), 5));
    p.functions[0].declaration = Some((TraitId(0), 0));
    add("declaration_markers", p);

    let mut p = lowered_objects();
    let decl = position(&p, |f| f.declaration.is_some());
    p.functions[decl].declaration = Some((TraitId(7), 0));
    p.functions[decl].signature.params[0].ty = Int;
    add("declaration_of_an_unknown_trait", p);
}

fn lowered(source: &str) -> Program<core::Function> {
    let ast = shiki_syntax::parse(source).unwrap();
    let checked = shiki_interpreter::check(&ast).unwrap();
    lower_checked_to_core(&checked).unwrap()
}

/// The Int and Bool operators and a guarded `match` (#465).
const OPERATORS: &str = "enum Shape {\n  Dot,\n  Box(Int, Int),\n}\nfn area(s: Shape, k: Int) -> Int {\n  match s {\n    Shape.Dot => 0,\n    Shape.Box(w, h) if w > h && !(w == k) => (w - h) * k % 7,\n    Shape.Box(w, _) => -w / k,\n  }\n}\nfn main() {\n  let r = area(Shape.Box(3, 2), 1)\n}\n";

/// Cleanups at every kind of exit, loops, `?` and contracts (#468).
const CLEANUP: &str = "fn scan(limit: Int) -> Result[Int, Int] effects { Console }\n  requires limit >= 0\n  ensures match result { Ok(v) => v <= limit, Err(_) => true }\n{\n  defer { println(1) }\n  errdefer { println(2) }\n  let mut total = 0\n  for col in 0..=3 {\n    defer { println(col) }\n    if col == 1 { continue }\n    if col == 3 { break }\n    total = total + col\n    if total > limit { return Err(total) }\n  }\n  let r: Result[Int, Int] = Ok(total)\n  let t = r?\n  Ok(t)\n}\nfn main() effects { Console } {\n  let mut i = 0\n  while i < 2 {\n    i = i + 1\n  }\n  let r = scan(i)\n}\n";

/// The first protected block of `f`, its handler, and a returning block.
fn handled(f: &core::Function) -> (usize, usize, usize) {
    let (b, h) = f
        .blocks
        .iter()
        .enumerate()
        .find_map(|(b, blk)| blk.unwind.map(|h| (b, h.0)))
        .unwrap();
    let ret = f
        .blocks
        .iter()
        .position(|blk| matches!(blk.terminator.as_ref().unwrap().kind, Exit::Return(_)))
        .unwrap();
    (b, h, ret)
}

/// `f(n: Int) -> Int` with an entry block taking `n`, the rest by `build`.
fn handled_by(build: impl FnOnce(&mut core::Function, BlockId, Span)) -> core::Function {
    let span = at(0, 4);
    let mut f = core::Function::new(signature("f", &[("n", Int)], Int));
    let entry = f.block(span, [(span, Int)]);
    build(&mut f, entry, span);
    f
}

fn trap() -> Exit {
    Exit::Trap {
        code: "SHK-R004".into(),
        message: "postcondition failed".into(),
    }
}

/// Unwind cycles (ADR 0269): a self-handler, two handlers handing each
/// other their traps, a handler whose region jumps back into the block it
/// protects, and a handler looping back to its own start.
fn unwind_cycles() -> Vec<core::Function> {
    vec![
        handled_by(|f, b0, span| {
            let b1 = f.block(span, []);
            f.finish(b0, span, trap());
            f.set_unwind(b0, Some(b1));
            f.finish(b1, span, trap());
            f.set_unwind(b1, Some(b1));
        }),
        handled_by(|f, b0, span| {
            let b1 = f.block(span, []);
            let b2 = f.block(span, []);
            f.finish(b0, span, trap());
            f.set_unwind(b0, Some(b1));
            f.finish(b1, span, trap());
            f.set_unwind(b1, Some(b2));
            f.finish(b2, span, trap());
            f.set_unwind(b2, Some(b1));
        }),
        handled_by(|f, b0, span| {
            let b1 = f.block(span, []);
            let b2 = f.block(span, []);
            f.finish(b0, span, trap());
            f.set_unwind(b0, Some(b1));
            f.finish(b1, span, trap());
            f.set_unwind(b1, Some(b2));
            f.finish(b2, span, Exit::Jump(edge(b1, vec![])));
        }),
        handled_by(|f, b0, span| {
            let b1 = f.block(span, []);
            f.finish(b0, span, trap());
            f.set_unwind(b0, Some(b1));
            f.finish(b1, span, Exit::Jump(edge(b1, vec![])));
        }),
    ]
}

/// b0 unwind b1 defines v and jumps to b2 unwind b3, which traps; b1 jumps
/// to b3, which uses v. b0 dominates b3, but the path through b1 never
/// defines v.
fn split_dominance() -> core::Function {
    handled_by(|f, b0, span| {
        let b1 = f.block(span, []);
        let b2 = f.block(span, []);
        let b3 = f.block(span, []);
        let n = f.param(b0, 0);
        let v = f.emit(b0, span, Int, Op::CheckedAdd(n, n));
        f.finish(b0, span, Exit::Jump(edge(b2, vec![])));
        f.set_unwind(b0, Some(b1));
        f.finish(b1, span, Exit::Jump(edge(b3, vec![])));
        f.finish(b2, span, trap());
        f.set_unwind(b2, Some(b3));
        f.emit(b3, span, Int, Op::CheckedAdd(v, v));
        f.finish(b3, span, Exit::Resume);
    })
}

/// A block nothing reaches ends in `resume`.
fn orphan_resume() -> core::Function {
    handled_by(|f, b0, span| {
        let orphan = f.block(span, []);
        f.finish(b0, span, Exit::Return(f.param(b0, 0)));
        f.finish(orphan, span, Exit::Resume);
    })
}

/// Countdown tail loop lowered and optimized to `tail_jump` (ADR 0281).
fn optimized_tail_jump() -> Program<core::Function> {
    let base = lowered(
        "fn sum(n: Int, acc: Int) -> Int { if n <= 0 { acc } else { sum(n - 1, acc + n) } }\n\
         fn main() { let r = sum(400, 0) }\n",
    );
    let (opt, _) = opt::optimize_program(&base, &opt::OptConfig::default()).unwrap();
    assert!(opt.functions[0].blocks.iter().any(|b| {
        matches!(
            b.terminator.as_ref().map(|t| &t.kind),
            Some(Exit::TailJump(_))
        )
    }));
    opt
}

/// Every `InvalidTailLoop` condition (ADR 0281): two `tail_jump` exits, a
/// cleanup handler (`unwind`), a nested `call`, and an effect `perform`.
fn invalid_tail_loops() -> Vec<core::Function> {
    let span = at(0, 4);
    let mut two = core::Function::new(signature("two_tails", &[("c", Bool)], Int));
    let b0 = two.block(span, [(span, Bool)]);
    let b1 = two.block(span, []);
    let b2 = two.block(span, []);
    two.finish(
        b0,
        span,
        Exit::Branch {
            condition: two.param(b0, 0),
            then_: edge(b1, vec![]),
            else_: edge(b2, vec![]),
        },
    );
    two.finish(b1, span, Exit::TailJump(edge(b1, vec![])));
    two.finish(b2, span, Exit::TailJump(edge(b1, vec![])));

    let unwind = handled_by(|f, b0, span| {
        let b1 = f.block(span, [(span, Int)]);
        let b2 = f.block(span, []);
        f.finish(b0, span, Exit::Jump(edge(b1, vec![f.param(b0, 0)])));
        f.set_unwind(b0, Some(b2));
        let v = f.param(b1, 0);
        f.finish(b1, span, Exit::TailJump(edge(b1, vec![v])));
        f.finish(b2, span, Exit::Resume);
    });

    let call = handled_by(|f, b0, span| {
        let b1 = f.block(span, [(span, Int)]);
        f.finish(b0, span, Exit::Jump(edge(b1, vec![f.param(b0, 0)])));
        let v = f.param(b1, 0);
        let next = f.emit(
            b1,
            span,
            Int,
            Op::Call {
                target: Callee::Direct(ID),
                args: vec![v],
                effects: Effects::default(),
            },
        );
        f.finish(b1, span, Exit::TailJump(edge(b1, vec![next])));
    });

    let mut sig = signature("with_perform", &[("n", Int)], Int);
    sig.effects.operations.insert(PRINT);
    let mut perform = core::Function::new(sig);
    let b0 = perform.block(span, [(span, Int)]);
    let b1 = perform.block(span, [(span, Int)]);
    perform.finish(b0, span, Exit::Jump(edge(b1, vec![perform.param(b0, 0)])));
    let v = perform.param(b1, 0);
    perform.emit(b1, span, IrTy::Unit, Op::Perform(PRINT, vec![v]));
    perform.finish(b1, span, Exit::TailJump(edge(b1, vec![v])));

    vec![two, unwind, call, perform]
}

/// `tail_jump` edge argument type checking and borrow flow across `tail_jump`.
fn tail_jump_edge_and_local_escape() -> Program<core::Function> {
    let span = at(0, 4);
    let mut bad_edge = core::Function::new(signature("bad_tail_edge", &[("c", Bool)], Int));
    let b0 = bad_edge.block(span, [(span, Bool)]);
    let b1 = bad_edge.block(span, [(span, Int)]);
    let zero = bad_edge.emit(b0, span, Int, Op::Literal(Literal::Int(0)));
    bad_edge.finish(b0, span, Exit::Jump(edge(b1, vec![zero])));
    bad_edge.finish(
        b1,
        span,
        Exit::TailJump(edge(b1, vec![bad_edge.param(b0, 0)])),
    );

    let slice = IrTy::Slice(Box::new(Int));
    let mut sig = signature(
        "tail_escape",
        &[("c", Bool), ("xs", slice.clone()), ("ys", slice.clone())],
        slice.clone(),
    );
    sig.params[1].local = true;
    let mut escape = core::Function::new(sig);
    let b0 = escape.block(
        span,
        [(span, Bool), (span, slice.clone()), (span, slice.clone())],
    );
    let b1 = escape.block(span, [(span, slice.clone())]);
    let b2 = escape.block(span, []);
    let b3 = escape.block(span, []);
    let (c, xs, ys) = (
        escape.param(b0, 0),
        escape.param(b0, 1),
        escape.param(b0, 2),
    );
    escape.finish(b0, span, Exit::Jump(edge(b1, vec![ys])));
    let cur = escape.param(b1, 0);
    escape.finish(
        b1,
        span,
        Exit::Branch {
            condition: c,
            then_: edge(b2, vec![]),
            else_: edge(b3, vec![]),
        },
    );
    escape.finish(b2, span, Exit::Return(cur));
    escape.finish(b3, span, Exit::TailJump(edge(b1, vec![xs])));

    program(vec![bad_edge, escape])
}

/// F64 and Char literals, their orderings and the intrinsics, fixed and
/// generic (ADR 0288). `bad` breaks every rule once: operand and result
/// types, arity, orderings, and a function inside a generic operand.
fn primitives(bad: bool) -> core::Function {
    use IrTy::{Char, F64};
    use core::Compare::{Eq, Ge, Lt};
    use intrinsic::Intrinsic as N;
    let span = at(0, 30);
    let func = IrTy::Function(vec![Int], Box::new(Int), Effects::default());
    let boxed = IrTy::Adt(OPT, vec![func.clone()]);
    let mut f = core::Function::new(signature(
        "prims",
        &[
            ("x", F64),
            ("c", Char),
            ("g", func.clone()),
            ("o", boxed.clone()),
        ],
        IrTy::String,
    ));
    let b = f.block(
        span,
        [
            (at(7, 8), F64),
            (at(8, 9), Char),
            (at(9, 10), func),
            (at(10, 11), boxed),
        ],
    );
    let (x, c, g, o) = (f.param(b, 0), f.param(b, 1), f.param(b, 2), f.param(b, 3));
    let nan = f.emit(b, span, F64, Op::Literal(Literal::F64(f64::NAN.to_bits())));
    let half = f.emit(b, span, F64, Op::Literal(Literal::F64((-0.5f64).to_bits())));
    let ch = f.emit(b, span, Char, Op::Literal(Literal::Char('式')));
    let sum = f.emit(b, span, F64, Op::Intrinsic(N::F64Add, vec![x, half]));
    f.emit(b, span, Bool, Op::Compare(Lt, sum, nan));
    f.emit(b, span, Bool, Op::Compare(Ge, c, ch));
    f.emit(b, span, Bool, Op::Compare(Eq, x, nan));
    let code = f.emit(b, span, Int, Op::Intrinsic(N::CharCode, vec![ch]));
    let bytes = f.emit(b, span, IrTy::Array(Box::new(Int)), Op::Array(vec![code]));
    f.emit(b, span, Bool, Op::Intrinsic(N::ValueEq, vec![bytes, bytes]));
    f.emit(b, span, Int, Op::Intrinsic(N::ValueCmp, vec![bytes, bytes]));
    let s = f.emit(
        b,
        span,
        IrTy::String,
        Op::Intrinsic(N::StrFromBytes, vec![bytes]),
    );
    let t = f.emit(b, span, IrTy::String, Op::Intrinsic(N::F64Text, vec![sum]));
    f.emit(b, span, IrTy::Unit, Op::Intrinsic(N::TrapText, vec![s]));
    // `value.nests` takes any type, a function inside included.
    f.emit(b, span, Bool, Op::Intrinsic(N::ValueNests, vec![o]));
    if bad {
        f.emit(b, span, F64, Op::Intrinsic(N::F64Add, vec![x, code]));
        f.emit(b, span, F64, Op::Intrinsic(N::F64Sqrt, vec![x, x]));
        f.emit(b, span, Int, Op::Intrinsic(N::F64Text, vec![x]));
        f.emit(b, span, Bool, Op::Intrinsic(N::ValueEq, vec![g, g]));
        f.emit(b, span, IrTy::String, Op::Intrinsic(N::ValueText, vec![o]));
        f.emit(b, span, Bool, Op::Intrinsic(N::ValueEq, vec![bytes, code]));
        f.emit(b, span, Bool, Op::Compare(Lt, x, code));
        let yes = f.emit(b, span, Bool, Op::Literal(Literal::Bool(true)));
        f.emit(b, span, Bool, Op::Compare(Lt, yes, yes));
        f.emit(b, span, Int, Op::Literal(Literal::Char('a')));
    }
    f.finish(b, span, Exit::Return(t));
    f
}

/// Bitwise `Int` and browser/edge host-boundary intrinsics (ADR 0290).
fn host_intrinsics() -> core::Function {
    use intrinsic::Intrinsic as N;
    let span = at(0, 30);
    let bytes_ty = IrTy::Array(Box::new(Int));
    let mut f = core::Function::new(signature(
        "host_ops",
        &[("n", Int), ("s", IrTy::String), ("bs", bytes_ty.clone())],
        IrTy::String,
    ));
    let b = f.block(
        span,
        [
            (at(7, 8), Int),
            (at(8, 9), IrTy::String),
            (at(9, 10), bytes_ty.clone()),
        ],
    );
    let (n, s, bs) = (f.param(b, 0), f.param(b, 1), f.param(b, 2));
    let m = f.emit(b, span, Int, Op::Intrinsic(N::IntBitAnd, vec![n, n]));
    let m = f.emit(b, span, Int, Op::Intrinsic(N::IntBitOr, vec![m, n]));
    let m = f.emit(b, span, Int, Op::Intrinsic(N::IntBitXor, vec![m, n]));
    let m = f.emit(b, span, Int, Op::Intrinsic(N::IntShl, vec![m, n]));
    let m = f.emit(b, span, Int, Op::Intrinsic(N::IntShr, vec![m, n]));
    f.emit(b, span, Int, Op::Intrinsic(N::JsonParse, vec![s]));
    f.emit(b, span, IrTy::String, Op::Intrinsic(N::JsonError, vec![]));
    f.emit(b, span, Int, Op::Intrinsic(N::JsonNextTag, vec![]));
    f.emit(b, span, Int, Op::Intrinsic(N::JsonNextInt, vec![]));
    f.emit(b, span, IrTy::F64, Op::Intrinsic(N::JsonNextF64, vec![]));
    f.emit(b, span, IrTy::String, Op::Intrinsic(N::JsonNextStr, vec![]));
    let q = f.emit(
        b,
        span,
        IrTy::String,
        Op::Intrinsic(N::JsonQuoteString, vec![s]),
    );
    f.emit(
        b,
        span,
        Int,
        Op::Intrinsic(N::RegexExec, vec![m, s, q, s, m]),
    );
    f.emit(b, span, Int, Op::Intrinsic(N::RegexInt, vec![]));
    f.emit(b, span, IrTy::String, Op::Intrinsic(N::RegexStr, vec![]));
    f.emit(
        b,
        span,
        Int,
        Op::Intrinsic(N::CryptoExec, vec![m, bs, bs, bs, bs, m]),
    );
    f.emit(b, span, bytes_ty, Op::Intrinsic(N::CryptoBytes, vec![]));
    let err = f.emit(b, span, IrTy::String, Op::Intrinsic(N::CryptoError, vec![]));
    f.finish(b, span, Exit::Return(err));
    f
}

/// F64 and Char from source: arithmetic, comparisons and literals.
const PRIMITIVES: &str = "fn near(x: F64, y: F64) -> Bool {\n  (x - y).abs() < 0.5 * y\n}\nfn main() {\n  let c = 'z'\n  let n = near(1.25, -2.0)\n  let k = c >= 'a'\n}\n";

/// `effect Ask { fn ask() -> Int }` is the operation 1. The operations 2 and
/// 3 are `effect Store { fn get() -> Int; fn put(v: Int) }` (ADR 0398).
const ASK: EffectOpId = EffectOpId(1);
const GET: EffectOpId = EffectOpId(2);
const PUT: EffectOpId = EffectOpId(3);

fn grouped(rest: Vec<core::Function>) -> Program<core::Function> {
    let mut p = program(rest);
    for (name, params, result) in [
        ("Ask.ask", vec![], Int),
        ("Store.get", vec![], Int),
        ("Store.put", vec![Int], IrTy::Unit),
    ] {
        p.operations.push(Operation {
            item: named(name, at(0, 5)),
            signature: Some((params, result)),
        });
    }
    p.groups.push(Group {
        item: named("Store", at(0, 5)),
        first: GET,
        count: 2,
    });
    p
}

/// A function of a body with the row `body`, the two clauses of `Store`, and
/// a third function for the errors. `op` handles the body with them.
fn group_handler(
    name: &str,
    body: &[EffectOpId],
    declared: &[EffectOpId],
    op: impl FnOnce([ValueId; 4]) -> Op,
) -> core::Function {
    let function = |params: Vec<IrTy>, result: IrTy, row: &[EffectOpId]| {
        IrTy::Function(
            params,
            Box::new(result),
            Effects {
                operations: row.iter().copied().collect(),
                tail: None,
            },
        )
    };
    let types = [
        function(vec![], Int, body),
        function(vec![], Int, &[]),
        function(vec![Int], IrTy::Unit, &[ASK]),
        function(vec![Bool], IrTy::Unit, &[GET]),
    ];
    let names = ["body", "get", "put", "wrong"];
    let params: Vec<_> = names.into_iter().zip(types.clone()).collect();
    let mut sig = signature(name, &params, Int);
    sig.effects.operations = declared.iter().copied().collect();
    let mut f = core::Function::new(sig);
    let span = at(0, 4);
    let b = f.block(span, types.map(|t| (span, t)));
    let vs = [0, 1, 2, 3].map(|i| f.param(b, i));
    let v = f.emit(b, span, Int, op(vs));
    f.finish(b, span, Exit::Return(v));
    f
}

fn group_rejections() -> Program<core::Function> {
    const STORE: GroupId = GroupId(0);
    let row = [GET, PUT];
    let handle = |clauses: Vec<(EffectOpId, ValueId)>, body| Op::HandleGroup(STORE, body, clauses);
    grouped(vec![
        group_handler("partial", &row, &[ASK, PUT], |[b, g, ..]| {
            Op::Handle(GET, b, g)
        }),
        group_handler("missing", &row, &[ASK], |[b, g, ..]| {
            handle(vec![(GET, g)], b)
        }),
        group_handler("none", &row, &[ASK], |[b, ..]| handle(vec![], b)),
        group_handler("twice", &row, &[ASK], |[b, g, p, _]| {
            handle(vec![(GET, g), (GET, g), (PUT, p)], b)
        }),
        group_handler("reversed", &row, &[ASK], |[b, g, p, _]| {
            handle(vec![(PUT, p), (GET, g)], b)
        }),
        group_handler("foreign", &row, &[ASK], |[b, g, p, _]| {
            handle(vec![(ASK, g), (GET, g), (PUT, p), (EffectOpId(9), p)], b)
        }),
        // The clause has another signature and performs its own group.
        group_handler("wrong_clause", &row, &[ASK], |[b, g, _, w]| {
            handle(vec![(GET, g), (PUT, w)], b)
        }),
        group_handler("swapped", &row, &[ASK], |[b, g, p, _]| {
            handle(vec![(GET, p), (PUT, g)], b)
        }),
        // The residual row has PRINT of the body and ASK of a clause.
        group_handler("residual", &[PRINT, GET, PUT], &[], |[b, g, p, _]| {
            handle(vec![(GET, g), (PUT, p)], b)
        }),
        group_handler("no_function", &row, &[ASK], |[b, g, p, _]| {
            handle(vec![(GET, g), (PUT, p)], ValueId(b.0 + 40))
        }),
        group_handler("body_parameters", &row, &[ASK], |[_, g, p, _]| {
            handle(vec![(GET, g), (PUT, p)], p)
        }),
        group_handler("unknown_group", &row, &[ASK], |[b, g, p, _]| {
            Op::HandleGroup(GroupId(7), b, vec![(GET, g), (PUT, p)])
        }),
    ])
}

/// No operations, an overlap, a host operation, and a range past the end.
fn group_declarations() -> Program<core::Function> {
    let mut p = grouped(vec![]);
    for (first, count) in [(4, 0), (3, 1), (1, 1), (3, 2), (usize::MAX >> 1, 2)] {
        p.groups.push(Group {
            item: named("Bad", at(1, 4)),
            first: EffectOpId(first),
            count,
        });
    }
    p.groups.push(Group {
        item: named(
            "Far",
            Span {
                file: 9,
                start: 0,
                end: 1,
            },
        ),
        first: PRINT,
        count: 1,
    });
    let mut host = grouped(vec![]);
    host.groups[0].first = PRINT;
    p.groups.extend(host.groups);
    p
}

/// The first operation of the group is a host operation.
fn group_of_host_operation() -> Program<core::Function> {
    let mut p = grouped(vec![]);
    p.groups[0].first = PRINT;
    p
}

/// The second operation of the group is a C import, which has a signature. It
/// always calls the C function, so neither kind of handler can take it.
fn group_of_c_import() -> Program<core::Function> {
    let mut p = grouped(vec![group_handler(
        "handled",
        &[ASK, GET, PUT],
        &[ASK],
        |[b, g, p, _]| Op::HandleGroup(GroupId(0), b, vec![(GET, g), (PUT, p)]),
    )]);
    p.operations[PUT.0].item.name = "$c.put".into();
    p
}

fn handled_c_import() -> Program<core::Function> {
    let mut p = grouped(vec![group_handler("handled", &[ASK], &[], |[b, g, ..]| {
        Op::Handle(ASK, b, g)
    })]);
    p.operations[ASK.0].item.name = "$c.ask".into();
    p
}

pub fn cases() -> Vec<(&'static str, Program<core::Function>)> {
    let mut out = Vec::new();
    let mut add = |name, p| out.push((name, p));

    // ---- accepted -------------------------------------------------------
    add("diamond_checked_add_and_call", program(vec![choose()]));
    add(
        "effect_group",
        grouped(vec![group_handler(
            "handled",
            &[ASK, GET, PUT],
            &[ASK],
            |[b, g, p, _]| Op::HandleGroup(GroupId(0), b, vec![(GET, g), (PUT, p)]),
        )]),
    );
    add("switch_on_enum", program(vec![matcher(E)]));
    add("switch_on_generic_payload", program(vec![matcher(OPT)]));
    add("golden", program(vec![choose(), matcher(OPT)]));
    add(
        "loop_record_effect_and_unreachable_block",
        program(vec![loop_record_effect()]),
    );
    let mut f = matcher(E);
    let Exit::Switch { cases, default, .. } = exit_mut(&mut f, 0) else {
        panic!()
    };
    let none = cases.pop().unwrap();
    *default = Some(none.edge);
    add("switch_default", program(vec![f]));
    add(
        "aggregates_views_and_closures",
        program(vec![aggregates(), lifted()]),
    );
    let mut zero = lifted();
    zero.captures.clear();
    zero.lifted = Some(core::LiftedKind::FunctionItem);
    add("empty_environment", program(vec![choose(), zero]));
    let mut p = program(vec![empty_aggregates()]);
    p.adts.push(Adt {
        named_variants: Vec::new(),
        module: ModuleId(0),
        item: named("Unit", at(0, 1)),
        params: vec![],
        shape: Shape::Record(vec![]),
        affine: false,
    });
    add("empty_array_record_and_payloadless_variants", p);
    add(
        "unreachable_cycle_is_checked_without_dominance",
        program(vec![unreachable_cycle()]),
    );
    let scoped = || {
        lowered(
            "effect Ask(x: Int) -> Int
fn body() -> Int effects { Ask } { Ask(3) }
fn main() effects { Console } { println(Ask.handle(body, fn(x: Int) { x + 1 })) }",
        )
    };
    add("scoped_effect", scoped());
    for (name, signature) in [
        ("host_operation_handled", None),
        ("operation_arity", Some((vec![], Int))),
        ("operation_types", Some((vec![Bool], Bool))),
        (
            "operation_open",
            Some((
                vec![IrTy::Param(TypeParamId(0))],
                IrTy::Function(
                    vec![],
                    Box::new(Int),
                    Effects {
                        tail: Some(RowParamId(0)),
                        ..Effects::default()
                    },
                ),
            )),
        ),
    ] {
        let mut p = scoped();
        p.operations[3].signature = signature;
        add(name, p);
    }
    add("lowered_from_source", lowered_choose());
    add("sequences_lowered_from_source", lowered_sequences());
    add("lowered_operators_and_guarded_match", lowered(OPERATORS));
    add("lowered_cleanup_loops_try_and_contracts", lowered(CLEANUP));
    add("optimized_tail_jump", optimized_tail_jump());
    let mut p = program(vec![choose()]);
    p.source_file_count = 0;
    p.functions[1].blocks[1].instructions[0].result.span.file = 40;
    add("no_source_table_accepts_every_file", p);
    add("f64_char_and_intrinsics", program(vec![primitives(false)]));
    add("f64_char_lowered_from_source", lowered(PRIMITIVES));
    add("host_boundary_intrinsics", program(vec![host_intrinsics()]));

    // ---- printable, rejected ---------------------------------------------
    add("every_op_open_block", program(vec![every_op()]));
    add("quoted_names_and_trap_text", program(vec![quoting()]));

    // ---- rejected ---------------------------------------------------------
    let mut zero = choose();
    zero.lifted = Some(core::LiftedKind::Lambda);
    add("missing_environment_parameter", program(vec![zero]));
    for (name, fields) in [
        ("capture_arity", vec![Int, Int]),
        ("capture_type_and_projection", vec![Bool]),
        ("capture_out_of_bounds", vec![]),
    ] {
        let mut f = lifted();
        f.captures = fields;
        add(name, program(vec![aggregates(), f]));
    }
    // Cleanup handlers (ADR 0269): resume without a trap in flight, return
    // from a handler, a handler with parameters or at entry, and a handler
    // reading what its protected block defines.
    let mut p = lowered(CLEANUP);
    let f = &mut p.functions[0];
    let (b, h, ret) = handled(f);
    let arg = f.blocks[0].params[0].id;
    f.blocks[ret].terminator.as_mut().unwrap().kind = Exit::Resume;
    f.blocks[h].terminator.as_mut().unwrap().kind = Exit::Return(arg);
    let span = f.blocks[b].span;
    let fresh = f.block(span, [(span, Int)]);
    f.finish(fresh, span, Exit::Resume);
    let protected: Vec<usize> = (0..f.blocks.len())
        .filter(|i| f.blocks[*i].unwind.is_some())
        .collect();
    f.blocks[protected[1]].unwind = Some(BlockId(0));
    f.blocks[*protected.last().unwrap()].unwind = Some(fresh);
    add("misused_cleanup_handlers", p);

    let mut p = lowered(CLEANUP);
    let f = &mut p.functions[0];
    let (b, h) = (0..f.blocks.len())
        .find_map(|b| {
            let h = f.blocks[b].unwind?.0;
            let printing = f.blocks[h]
                .instructions
                .iter()
                .any(|i| matches!(i.op, Op::Perform(..)));
            (printing && !f.blocks[b].instructions.is_empty()).then_some((b, h))
        })
        .unwrap();
    let def = f.blocks[b].instructions[0].result.id;
    for inst in &mut f.blocks[h].instructions {
        if let Op::Perform(_, args) = &mut inst.op {
            args[0] = def;
        }
    }
    add("handler_reads_a_protected_definition", p);
    add("unwind_cycles", program(unwind_cycles()));
    add(
        "split_dominance_across_unwind_edges",
        program(vec![split_dominance()]),
    );
    add("orphan_resume", program(vec![orphan_resume()]));
    add(
        "bad_intrinsics_and_orderings",
        program(vec![primitives(true)]),
    );

    // An ordering of a Bool, and equality of an ADT with an Int.
    let mut p = lowered(OPERATORS);
    let f = &mut p.functions[0];
    let shape = f.blocks[0].params[0].id;
    let mut boolean = None;
    for blk in &mut f.blocks {
        for inst in &mut blk.instructions {
            match &mut inst.op {
                Op::Not(_) => boolean = Some(inst.result.id),
                Op::Compare(c, a, _) if c.ordering() => *a = boolean.unwrap_or(shape),
                Op::Compare(_, a, _) => *a = shape,
                _ => {}
            }
        }
    }
    add("comparisons_of_the_wrong_types", p);

    let mut f = choose();
    let Op::CheckedAdd(_, rhs) = &mut f.blocks[1].instructions[0].op else {
        panic!()
    };
    *rhs = ValueId(99);
    let Exit::Jump(e) = exit_mut(&mut f, 2) else {
        panic!()
    };
    e.args = vec![ValueId(77)];
    add("undefined_values_in_instruction_and_edge", program(vec![f]));

    let span = at(0, 5);
    let mut f = core::Function::new(signature("f", &[], Int));
    let b = f.block(span, []);
    let one = f.emit(b, span, Int, Op::Literal(Literal::Int(1)));
    let two = f.emit(b, span, Int, Op::CheckedAdd(one, one));
    f.finish(b, span, Exit::Return(two));
    f.blocks[b.0].instructions.swap(0, 1);
    f.blocks[b.0].instructions[1].op = Op::CheckedAdd(one, two);
    add("use_before_definition_in_same_block", program(vec![f]));

    let mut f = choose();
    let shadow = f.blocks[1].instructions[0].result.id;
    f.blocks[3].instructions[0].op = Op::Call {
        target: Callee::Direct(ID),
        args: vec![shadow],
        effects: Effects::default(),
    };
    add("sibling_branch_value_leaks_into_join", program(vec![f]));
    add(
        "loop_body_value_used_after_exit",
        program(vec![loop_exit()]),
    );
    add("irreducible_loop_entries", program(vec![irreducible()]));

    let mut f = choose();
    let Exit::Branch { condition, .. } = exit_mut(&mut f, 0) else {
        panic!()
    };
    *condition = ValueId(1);
    add("branch_condition_must_be_bool", program(vec![f]));

    let mut f = choose();
    let Exit::Jump(e) = exit_mut(&mut f, 1) else {
        panic!()
    };
    e.args.push(ValueId(1));
    let Exit::Jump(e) = exit_mut(&mut f, 2) else {
        panic!()
    };
    e.args = vec![ValueId(0)];
    add(
        "edge_arity_and_type_against_target_params",
        program(vec![f]),
    );

    let mut f = matcher(E);
    f.blocks[1].params.swap(0, 1);
    let ids: Vec<_> = f.blocks[1].params.iter().map(|d| d.id).collect();
    let (a, b) = (ids[0], ids[1]);
    f.blocks[1].params[0].id = b;
    f.blocks[1].params[1].id = a;
    f.blocks[1].terminator.as_mut().unwrap().kind = Exit::Return(a);
    add("switch_payload_type", program(vec![f]));

    let mut f = matcher(E);
    let Exit::Switch { cases, .. } = exit_mut(&mut f, 0) else {
        panic!()
    };
    cases[1].variant = VariantId(0);
    add("switch_duplicate_case_and_exhaustiveness", program(vec![f]));

    let mut f = matcher(E);
    let Exit::Switch { value, .. } = exit_mut(&mut f, 0) else {
        panic!()
    };
    *value = ValueId(3);
    add("switch_on_non_enum", program(vec![f]));

    let mut f = matcher(E);
    let Exit::Switch { cases, .. } = exit_mut(&mut f, 0) else {
        panic!()
    };
    cases[0].variant = VariantId(5);
    cases[0].edge.target = BlockId(0);
    cases[1].variant = VariantId(6);
    cases[1].edge.target = BlockId(9);
    add(
        "unknown_switch_variant_still_checks_its_target",
        program(vec![f]),
    );

    let mut f = choose();
    let Op::CheckedAdd(lhs, _) = &mut f.blocks[1].instructions[0].op else {
        panic!()
    };
    *lhs = ValueId(0);
    let Op::Call { args, .. } = &mut f.blocks[3].instructions[0].op else {
        panic!()
    };
    args.push(ValueId(3));
    f.blocks[3].instructions[0].result.ty = Bool;
    *exit_mut(&mut f, 3) = Exit::Return(ValueId(0));
    add("operand_call_and_return_types", program(vec![f]));

    let mut f = choose();
    let Op::Call { args, .. } = &mut f.blocks[3].instructions[0].op else {
        panic!()
    };
    args[0] = ValueId(0);
    add("call_argument_type", program(vec![f]));

    let span = at(0, 5);
    let mut f = core::Function::new(signature("f", &[], IrTy::Unit));
    let b = f.block(span, []);
    let unit = f.emit(b, span, IrTy::Unit, Op::Perform(PRINT, vec![]));
    f.finish(b, span, Exit::Return(unit));
    add("effects_must_be_declared", program(vec![f]));
    add(
        "callee_row_must_be_listed",
        program(vec![bad_call_row(), loop_record_effect()]),
    );

    let mut f = choose();
    f.blocks[0].params[2].ty = Bool;
    let Exit::Jump(e) = exit_mut(&mut f, 2) else {
        panic!()
    };
    e.target = BlockId(0);
    add("entry_signature_and_edges_to_entry", program(vec![f]));

    let mut f = choose();
    f.blocks[2].terminator = None;
    f.blocks[3].instructions[0].result.id = ValueId(4);
    *exit_mut(&mut f, 3) = Exit::Return(ValueId(4));
    add(
        "missing_terminator_and_duplicate_definition",
        program(vec![f]),
    );

    let mut f = choose();
    f.blocks[1].instructions[0].result.id = ValueId(40);
    f.blocks[1].instructions[0].result.span.file = 3;
    let Exit::Jump(e) = exit_mut(&mut f, 1) else {
        panic!()
    };
    e.args = vec![ValueId(40)];
    e.target = BlockId(9);
    f.blocks[3].params[0].ty = IrTy::Param(TypeParamId(0));
    add("ids_spans_and_open_types", program(vec![f]));

    // Indices past i64::MAX (a 64-bit `usize`): the Shiki port must read,
    // print, compare and order them as unsigned.
    let huge = u64::MAX as usize;
    let half = i64::MAX as usize + 1;
    let mut f = choose();
    f.signature.effects.operations = [PRINT, EffectOpId(huge), EffectOpId(half)].into();
    f.blocks[1].instructions[0].result.id = ValueId(huge);
    f.blocks[1].instructions[0].result.span.file = huge - 1;
    let Exit::Jump(e) = exit_mut(&mut f, 1) else {
        panic!()
    };
    e.args = vec![ValueId(huge)];
    let Exit::Jump(e) = exit_mut(&mut f, 2) else {
        panic!()
    };
    e.target = BlockId(half);
    let Op::Call { target, .. } = &mut f.blocks[3].instructions[0].op else {
        panic!()
    };
    *target = Callee::Direct(FnId(huge));
    let mut p = program(vec![f]);
    let Shape::Record(fields) = &mut p.adts[POINT.0].shape else {
        panic!()
    };
    fields[0].ty = IrTy::Param(TypeParamId(huge));
    add("u64_indices_past_i64_max", p);

    add(
        "missing_entry",
        program(vec![core::Function::new(signature("f", &[], Int))]),
    );
    add(
        "instruction_shapes_fields_and_declarations",
        program(vec![bad_aggregates()]),
    );

    let mut bad0 = id();
    bad0.blocks[0].terminator = None;
    let mut bad1 = choose();
    bad1.blocks[0].terminator = None;
    let mut p = program(vec![bad1, loop_exit()]);
    p.functions[0] = bad0;
    add("violations_are_sorted_across_functions", p);

    let mut p = program(vec![]);
    p.adts[POINT.0].module = ModuleId(99);
    p.functions[0].signature.module = ModuleId(7);
    add("declarations_name_known_modules", p);

    let mut p = program(vec![]);
    p.modules.clear();
    add("no_modules", p);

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
    add("adt_fields_are_scoped_and_closed", p);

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
    add("declaration_spans_are_in_range", p);

    let mut p = program(vec![]);
    p.traits.push(named("Show", at(0, 1)));
    p.adts[E.0].params.push(named("U", at(0, 1)));
    p.functions[0].signature.result = IrTy::Dyn(TraitId(0), vec![IrTy::Slice(Box::new(Int))]);
    p.functions[0].signature.effects = Effects {
        operations: [PRINT, EffectOpId(2)].into(),
        tail: Some(RowParamId(3)),
    };
    add("signature_types_and_rows", p);
    object_cases(&mut add);
    add("local_views_must_not_escape", escaping());
    add("sequence_operand_types", program(vec![bad_sequences()]));
    add("borrow_summary_dag_of_ints", borrow_dag(Int));
    add(
        "borrow_summary_dag_of_views",
        borrow_dag(IrTy::Slice(Box::new(Int))),
    );
    add(
        "local_views_escape_through_aggregates",
        escaping_aggregates(),
    );
    add("invalid_tail_loops", program(invalid_tail_loops()));
    add(
        "tail_jump_edge_and_local_escape",
        tail_jump_edge_and_local_escape(),
    );
    add("effect_group_rejections", group_rejections());
    add("effect_group_declarations", group_declarations());
    add("effect_group_of_host_operation", group_of_host_operation());
    add("group_of_c_import", group_of_c_import());
    add("handled_c_import", handled_c_import());
    for (name, p, _) in super::ir_console::cases() {
        add(name, p);
    }
    out
}
