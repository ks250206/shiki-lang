//! Core of `Console.capture` and `Console.handle` (ADR 0280), and near misses
//! that a verifier must refuse. `compiler/verify.shiki` and `ir::verify` take
//! the same programs: this crate checks the Rust side, `selfhost_ir` compares
//! both reports line for line and `selfhost_core_verify` runs a compiled stage.
use shiki_interpreter::ir::{
    core::{Callee, Exit, Function, LiftedKind, Op},
    *,
};
use shiki_syntax::Span;

const PRINT: EffectOpId = EffectOpId(0);
const WRITE: EffectOpId = EffectOpId(1);
const COLLECT: EffectOpId = EffectOpId(2);
const ROUTE: EffectOpId = EffectOpId(3);
const GET: EffectOpId = EffectOpId(4);
const SET: EffectOpId = EffectOpId(5);
const TAKE: EffectOpId = EffectOpId(6);
const ASK: EffectOpId = EffectOpId(7);
const CELL: AdtId = AdtId(0);
const LAMBDA: FnId = FnId(0);
const BUFFER: FnId = FnId(1);

/// The kinds that a verifier reports in order, none for valid Core.
pub type Case = (&'static str, Program<Function>, Vec<ViolationKind>);

const AT: Span = Span {
    file: 0,
    start: 0,
    end: 5,
};

fn named(name: &str) -> Named {
    Named {
        name: name.into(),
        span: AT,
    }
}
fn row(operations: &[EffectOpId]) -> Effects {
    Effects {
        operations: operations.iter().copied().collect(),
        tail: None,
    }
}
fn closure(params: Vec<IrTy>, result: IrTy, operations: &[EffectOpId]) -> IrTy {
    IrTy::Function(params, Box::new(result), row(operations))
}
fn cell() -> IrTy {
    IrTy::Adt(CELL, vec![IrTy::String])
}
/// The clause of a capture. Its row is the whole label State.
fn collector() -> IrTy {
    closure(vec![IrTy::String], IrTy::Bool, &[GET, SET, TAKE])
}

/// A function `name` with the row `effects`. `fill` returns the result.
fn function(
    name: &str,
    params: &[IrTy],
    result: IrTy,
    effects: &[EffectOpId],
    fill: impl FnOnce(&mut Function, BlockId, &[ValueId]) -> ValueId,
) -> Function {
    let mut f = Function::new(Signature {
        module: ModuleId(0),
        item: named(name),
        params: params
            .iter()
            .map(|ty| Param {
                item: named("p"),
                ty: ty.clone(),
                local: false,
            })
            .collect(),
        result,
        effects: row(effects),
    });
    let b = f.block(AT, params.iter().map(|ty| (AT, ty.clone())));
    let values: Vec<_> = (0..params.len()).map(|i| f.param(b, i)).collect();
    let v = fill(&mut f, b, &values);
    f.finish(b, AT, Exit::Return(v));
    f
}

fn close(f: &mut Function, b: BlockId, cell: ValueId) -> ValueId {
    let op = Op::Environment(LAMBDA, vec![cell]);
    let env = f.emit(b, AT, IrTy::Environment(LAMBDA), op);
    f.emit(b, AT, collector(), Op::Closure(LAMBDA, env))
}

/// The two functions of the clause of a capture, then `f`.
fn program(f: Function) -> Program<Function> {
    let mut lambda = function(
        "lambda",
        &[IrTy::Environment(LAMBDA), IrTy::String],
        IrTy::Bool,
        &[GET, SET, TAKE],
        |f, b, vs| {
            let all = f.emit(b, AT, cell(), Op::Capture(vs[0], FieldId(0)));
            f.emit(b, AT, IrTy::Unit, Op::Perform(SET, vec![all, vs[1]]));
            f.emit(b, AT, IrTy::Bool, Op::Literal(Literal::Bool(true)))
        },
    );
    lambda.lifted = Some(LiftedKind::Lambda);
    lambda.captures.push(cell());
    let buffer = function("buffer", &[cell()], collector(), &[], |f, b, vs| {
        close(f, b, vs[0])
    });
    let operation = |name: &str, signature| Operation {
        item: named(name),
        signature,
    };
    Program {
        source_file_count: 1,
        modules: vec![named("main")],
        traits: vec![],
        operations: vec![
            operation("Console.print", None),
            operation("Console.write", Some((vec![IrTy::String], IrTy::Unit))),
            operation("Console.collect", Some((vec![IrTy::String], IrTy::Bool))),
            operation("Console.route", Some((vec![], IrTy::Int))),
            operation("$cell.get", None),
            operation("$cell.set", None),
            operation("$cell.take", None),
            operation("Ask", Some((vec![], IrTy::Int))),
        ],
        adts: vec![Adt {
            named_variants: Vec::new(),
            module: ModuleId(0),
            item: named("$Cell"),
            params: vec![named("T")],
            shape: Shape::Record(vec![Field {
                item: named("value"),
                ty: IrTy::Param(TypeParamId(0)),
            }]),
            affine: false,
        }],
        functions: vec![lambda, buffer, f],
        groups: vec![],
    }
}

fn new_cell(f: &mut Function, b: BlockId) -> ValueId {
    let empty = f.emit(b, AT, IrTy::String, Op::Text(String::new()));
    f.emit(b, AT, cell(), Op::Record(vec![(FieldId(0), empty)]))
}
fn call_buffer(f: &mut Function, b: BlockId, cell: ValueId) -> ValueId {
    let op = Op::Call {
        target: Callee::Direct(BUFFER),
        args: vec![cell],
        effects: Effects::default(),
    };
    f.emit(b, AT, collector(), op)
}

/// `Console.capture(body).1` as `lower.captured` makes it. `clause` makes the
/// clause for the new cell, and `read` selects the cell to read. Both also get
/// the parameters: the body, some clause and some cell.
fn capture(
    declared: &[EffectOpId],
    clause: impl FnOnce(&mut Function, BlockId, ValueId, &[ValueId]) -> ValueId,
    read: impl FnOnce(&mut Function, BlockId, ValueId, &[ValueId]) -> ValueId,
) -> Program<Function> {
    let body = closure(vec![], IrTy::Unit, &[PRINT, WRITE, COLLECT, ROUTE]);
    let params = [body, collector(), cell()];
    program(function(
        "f",
        &params,
        IrTy::String,
        declared,
        |f, b, vs| {
            let buffer = new_cell(f, b);
            let clause = clause(f, b, buffer, vs);
            f.emit(b, AT, IrTy::Unit, Op::Handle(COLLECT, vs[0], clause));
            let from = read(f, b, buffer, vs);
            f.emit(b, AT, IrTy::String, Op::Perform(GET, vec![from]))
        },
    ))
}

/// A handler of `op` whose body and clause have these rows, in a pure function.
fn handle(op: EffectOpId, body: &[EffectOpId], clause: &[EffectOpId]) -> Program<Function> {
    let (params, result) = match op {
        WRITE => (vec![IrTy::String], IrTy::Unit),
        COLLECT => (vec![IrTy::String], IrTy::Bool),
        _ => (vec![], IrTy::Int),
    };
    let params = [
        closure(vec![], IrTy::Unit, body),
        closure(params, result, clause),
    ];
    program(function("f", &params, IrTy::Unit, &[], |f, b, vs| {
        f.emit(b, AT, IrTy::Unit, Op::Handle(op, vs[0], vs[1]))
    }))
}

/// One handler of the operations `first..first + count` as a group.
fn grouped(first: EffectOpId, count: usize, body: &[EffectOpId]) -> Program<Function> {
    let clauses = [
        closure(vec![IrTy::String], IrTy::Unit, &[]),
        collector(),
        closure(vec![], IrTy::Int, &[]),
    ];
    let members: Vec<_> = (first.0..first.0 + count).map(EffectOpId).collect();
    let mut params = vec![closure(vec![], IrTy::Unit, body)];
    params.extend(members.iter().map(|op| clauses[op.0 - 1].clone()));
    let mut p = program(function("f", &params, IrTy::Unit, &[], |f, b, vs| {
        let clauses = members.iter().copied().zip(vs[1..].to_vec()).collect();
        let op = Op::HandleGroup(GroupId(0), vs[0], clauses);
        f.emit(b, AT, IrTy::Unit, op)
    }));
    p.groups.push(Group {
        item: named("Console"),
        first,
        count,
    });
    p
}

pub fn cases() -> Vec<Case> {
    use ViolationKind::{
        HostOperationHandled as Host, InvalidGroup, InvalidRoute, UndeclaredEffect as Undeclared,
    };
    let console = [PRINT, WRITE, COLLECT, ROUTE];
    let by_call = |f: &mut Function, b, cell, _: &[ValueId]| call_buffer(f, b, cell);
    let own = |_: &mut Function, _, cell, _: &[ValueId]| cell;
    let mut out: Vec<Case> = vec![
        ("console_capture", capture(&[], by_call, own), vec![]),
        // The same after the optimizer inlines the call.
        (
            "console_capture_inlined",
            capture(&[], |f, b, cell, _| close(f, b, cell), own),
            vec![],
        ),
        // Every other use of a cell needs State.
        (
            "console_capture_reads_another_cell",
            capture(&[], by_call, |_, _, _, vs| vs[2]),
            vec![Undeclared(GET)],
        ),
        (
            "console_capture_reads_an_unrelated_new_cell",
            capture(&[], by_call, |f, b, _, _| new_cell(f, b)),
            vec![Undeclared(GET)],
        ),
        (
            "console_capture_writes_another_cell",
            capture(&[], |f, b, _, vs| call_buffer(f, b, vs[2]), own),
            vec![
                Undeclared(GET),
                Undeclared(SET),
                Undeclared(TAKE),
                Undeclared(GET),
            ],
        ),
        (
            "console_capture_takes_any_clause",
            capture(&[], |_, _, _, vs| vs[1], own),
            vec![
                Undeclared(GET),
                Undeclared(SET),
                Undeclared(TAKE),
                Undeclared(GET),
            ],
        ),
        (
            "console_capture_with_state",
            capture(&[GET, SET, TAKE], |_, _, _, vs| vs[1], |_, _, _, vs| vs[2]),
            vec![],
        ),
        (
            "pure_cell_read",
            program(function("f", &[cell()], IrTy::String, &[], |f, b, vs| {
                f.emit(b, AT, IrTy::String, Op::Perform(GET, vec![vs[0]]))
            })),
            vec![Undeclared(GET)],
        ),
        (
            "pure_new_cell_read",
            program(function("f", &[], IrTy::String, &[], |f, b, _| {
                let cell = new_cell(f, b);
                f.emit(b, AT, IrTy::String, Op::Perform(GET, vec![cell]))
            })),
            vec![Undeclared(GET)],
        ),
        // `Console.write` and `Console.collect` take the console and no more.
        ("console_handle", handle(WRITE, &console, &[]), vec![]),
        ("console_collect", handle(COLLECT, &console, &[]), vec![]),
        (
            "console_handle_keeps_other_effects",
            handle(WRITE, &[PRINT, ASK], &[]),
            vec![Undeclared(ASK)],
        ),
        (
            "console_handle_clause_prints_outside",
            handle(WRITE, &console, &[PRINT]),
            vec![Undeclared(PRINT)],
        ),
        (
            "console_handle_clause_uses_a_cell",
            handle(WRITE, &console, &[GET, SET]),
            vec![Undeclared(GET), Undeclared(SET)],
        ),
        (
            "console_collect_clause_uses_a_cell",
            handle(COLLECT, &console, &[GET, SET, TAKE]),
            vec![Undeclared(GET), Undeclared(SET), Undeclared(TAKE)],
        ),
        (
            "other_handler_keeps_the_console",
            handle(ASK, &[PRINT, WRITE, ROUTE, ASK], &[]),
            vec![Undeclared(PRINT), Undeclared(WRITE), Undeclared(ROUTE)],
        ),
        // The query is no operation for a handler.
        (
            "console_route_handled",
            handle(ROUTE, &[ROUTE], &[]),
            vec![Host(ROUTE)],
        ),
        (
            "console_route_handler_takes_no_console",
            handle(ROUTE, &console, &[]),
            vec![
                Host(ROUTE),
                Undeclared(PRINT),
                Undeclared(WRITE),
                Undeclared(COLLECT),
            ],
        ),
        (
            "console_route_in_a_group",
            grouped(WRITE, 3, &[WRITE, COLLECT, ROUTE]),
            vec![
                InvalidGroup(GroupId(0)),
                Undeclared(GET),
                Undeclared(SET),
                Undeclared(TAKE),
            ],
        ),
        // A group has none of the exemptions of the two handlers.
        (
            "console_group",
            grouped(WRITE, 2, &[WRITE, COLLECT, PRINT, ROUTE]),
            vec![
                Undeclared(PRINT),
                Undeclared(ROUTE),
                Undeclared(GET),
                Undeclared(SET),
                Undeclared(TAKE),
            ],
        ),
        (
            "console_group_of_one",
            grouped(COLLECT, 1, &[COLLECT, PRINT]),
            vec![
                Undeclared(PRINT),
                Undeclared(GET),
                Undeclared(SET),
                Undeclared(TAKE),
            ],
        ),
    ];
    // `Console.route` reads the numbers of the two operations before it.
    type Edit = fn(&mut Vec<Operation>);
    let edits: [(&str, Edit, usize); 5] = [
        ("console_route_first", |ops| ops.swap(0, 3), 0),
        ("console_route_second", |ops| ops.swap(1, 3), 1),
        ("console_route_after_others", |ops| ops.swap(1, 2), 3),
        (
            "console_route_after_a_host_operation",
            |ops| ops[1].signature = None,
            3,
        ),
        (
            "console_route_of_another_type",
            |ops| ops[3].signature = Some((vec![IrTy::Int], IrTy::Int)),
            3,
        ),
    ];
    for (name, edit, at) in edits {
        let mut p = program(function("f", &[IrTy::Int], IrTy::Int, &[], |_, _, vs| {
            vs[0]
        }));
        // The functions of a clause name operations by number.
        p.functions = p.functions.split_off(2);
        edit(&mut p.operations);
        out.push((name, p, vec![InvalidRoute(EffectOpId(at))]));
    }
    out
}
