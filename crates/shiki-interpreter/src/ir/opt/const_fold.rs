//! Sparse conditional constant propagation and constant-branch simplification
//! over Core IR (ADR 0276, #476).
//!
//! Safety rules (ADR 0258, ADR 0269):
//! - Checked integer arithmetic (`CheckedAdd`, `CheckedSub`, `CheckedMul`,
//!   `CheckedDiv`, `CheckedRem`, `CheckedNeg`) folds **only** when the concrete
//!   evaluation succeeds without overflow or division/remainder by zero.
//! - Any overflowing or trapping operation evaluates to `Bottom` in the
//!   lattice and remains intact in its original basic block with its exact
//!   original `Span`, so untaken branch exceptions are never pre-empted and
//!   taken branch traps report the original source site.
//! - When a block becomes reachable and carries `unwind: Some(handler)`, the
//!   zero-parameter cleanup `handler` block is marked reachable as well so
//!   cleanup bodies are analyzed and folded soundly.
//! - `Exit::Branch` with a known `Literal::Bool(b)` condition simplifies
//!   in-place to `Exit::Jump` on the selected edge while preserving the
//!   terminator's `Span`.
use crate::ir::{
    FieldId, IrTy, Literal, Program, ValueId, VariantId,
    core::{self, BasicBlock, Compare, Edge, Exit, Op},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Lattice {
    /// No reachable path has defined this value yet.
    Top,
    /// Every reachable path yields the exact same literal value.
    Const(Literal),
    /// Runtime-varying, aggregate, effectful, or trapping value.
    Bottom,
}

fn meet(a: Lattice, b: Lattice) -> Lattice {
    match (a, b) {
        (Lattice::Top, x) | (x, Lattice::Top) => x,
        (Lattice::Const(lhs), Lattice::Const(rhs)) if lhs == rhs => Lattice::Const(lhs),
        _ => Lattice::Bottom,
    }
}

#[derive(Clone, Debug)]
enum DefShape {
    None,
    Record(Vec<(FieldId, ValueId)>),
    Variant(VariantId),
    ArrayLen(usize),
    Text { char_len: usize, byte_len: usize },
    Environment(Vec<ValueId>),
}

/// Run constant folding and constant-branch simplification across all
/// functions in `program`. Returns `true` if any instruction or terminator
/// changed.
pub fn fold_constants(program: &mut Program<core::Function>) -> bool {
    let mut changed = false;
    for function in &mut program.functions {
        if fold_function_constants(function) {
            changed = true;
        }
    }
    changed
}

/// Run Sparse Conditional Constant Propagation (SCCP) on a single Core
/// function. Deletes no definitions or blocks, preserving dense `ValueId` and
/// `BlockId` numbering directly, unless it cuts off the end of a cleanup.
pub fn fold_function_constants(function: &mut core::Function) -> bool {
    fold(function, false)
}

pub(super) fn fold(function: &mut core::Function, preserve_assertions: bool) -> bool {
    fold_with_args(function, preserve_assertions, &[])
}

/// Specialize a private copy for a Native call with known integer arguments.
pub(super) fn fold_with_args(
    function: &mut core::Function,
    preserve_assertions: bool,
    args: &[Option<i64>],
) -> bool {
    if function.declaration.is_some() || function.blocks.is_empty() {
        return false;
    }

    let max_val = max_value_slot(&function.blocks);
    let mut state = vec![Lattice::Top; max_val];
    let mut shapes = vec![DefShape::None; max_val];

    for block in &function.blocks {
        for inst in &block.instructions {
            let slot = inst.result.id.0;
            shapes[slot] = match &inst.op {
                Op::Record(fields) => DefShape::Record(fields.clone()),
                Op::Variant(variant, _) => DefShape::Variant(*variant),
                Op::Array(elems) => DefShape::ArrayLen(elems.len()),
                Op::Text(text) => DefShape::Text {
                    char_len: text.chars().count(),
                    byte_len: text.len(),
                },
                Op::Environment(_, captures) => DefShape::Environment(captures.clone()),
                _ => DefShape::None,
            };
        }
    }

    let mut reachable = vec![false; function.blocks.len()];
    reachable[0] = true;
    for (k, param) in function.blocks[0].params.iter().enumerate() {
        state[param.id.0] = match args.get(k) {
            Some(Some(n)) => Lattice::Const(Literal::Int(*n)),
            _ => Lattice::Bottom,
        };
    }

    // Phase 1: Monotone fixed-point analysis over reachable blocks and SSA defs.
    loop {
        let mut progress = false;
        for (bi, block) in function.blocks.iter().enumerate() {
            if !reachable[bi] {
                continue;
            }
            if let Some(handler) = block.unwind
                && handler.0 > 0
                && handler.0 < function.blocks.len()
                && !reachable[handler.0]
            {
                reachable[handler.0] = true;
                progress = true;
            }
            for inst in &block.instructions {
                // Source shift guards test (count & -64) == 0. Only the
                // call-site specializer needs this extra transfer function.
                let next = match &inst.op {
                    Op::Intrinsic(crate::ir::intrinsic::Intrinsic::IntBitAnd, xs)
                        if !args.is_empty() =>
                    {
                        eval_int_binop(&state, xs[0], xs[1], |x, y| Some(x & y))
                    }
                    op => eval_op(op, &state, &shapes),
                };
                let slot = inst.result.id.0;
                let merged = meet(state[slot], next);
                if merged != state[slot] {
                    state[slot] = merged;
                    progress = true;
                }
            }
            let Some(term) = &block.terminator else {
                continue;
            };
            match &term.kind {
                Exit::Jump(edge) | Exit::TailJump(edge) => {
                    propagate_edge(
                        edge,
                        false,
                        &function.blocks,
                        &mut reachable,
                        &mut state,
                        &mut progress,
                    );
                }
                Exit::Branch {
                    condition,
                    then_,
                    else_,
                } => match value_state(&state, *condition) {
                    Lattice::Top => {}
                    Lattice::Const(Literal::Bool(true)) => {
                        propagate_edge(
                            then_,
                            false,
                            &function.blocks,
                            &mut reachable,
                            &mut state,
                            &mut progress,
                        );
                    }
                    Lattice::Const(Literal::Bool(false)) => {
                        propagate_edge(
                            else_,
                            false,
                            &function.blocks,
                            &mut reachable,
                            &mut state,
                            &mut progress,
                        );
                    }
                    Lattice::Const(_) | Lattice::Bottom => {
                        propagate_edge(
                            then_,
                            false,
                            &function.blocks,
                            &mut reachable,
                            &mut state,
                            &mut progress,
                        );
                        propagate_edge(
                            else_,
                            false,
                            &function.blocks,
                            &mut reachable,
                            &mut state,
                            &mut progress,
                        );
                    }
                },
                Exit::Switch {
                    value: _,
                    cases,
                    default,
                } => {
                    for case in cases {
                        propagate_edge(
                            &case.edge,
                            true,
                            &function.blocks,
                            &mut reachable,
                            &mut state,
                            &mut progress,
                        );
                    }
                    if let Some(edge) = default {
                        propagate_edge(
                            edge,
                            false,
                            &function.blocks,
                            &mut reachable,
                            &mut state,
                            &mut progress,
                        );
                    }
                }
                Exit::Return(_) | Exit::Trap { .. } | Exit::Unreachable | Exit::Resume => {}
            }
        }
        if !progress {
            break;
        }
    }

    // Phase 2: Apply converged constant rewrites and branch simplifications.
    let mut changed = false;
    // Native comparison diagnostics read the branch and both operands.
    // Keep the comparison even if its result is known to be false.
    let mut assertions = std::collections::BTreeSet::new();
    if preserve_assertions {
        for block in &function.blocks {
            if let Some(Exit::Branch {
                condition, else_, ..
            }) = block.terminator.as_ref().map(|t| &t.kind)
                && matches!(function.blocks[else_.target.0].terminator.as_ref().map(|t|&t.kind),Some(Exit::Trap{code,..}) if code=="SHK-R003")
            {
                assertions.insert(*condition);
            }
        }
    }
    for (bi, block) in function.blocks.iter_mut().enumerate() {
        if !reachable[bi] {
            continue;
        }
        for inst in &mut block.instructions {
            if assertions.contains(&inst.result.id) || matches!(inst.op, Op::Literal(_)) {
                continue;
            }
            if let Lattice::Const(lit) = value_state(&state, inst.result.id)
                && literal_matches_ty(lit, &inst.result.ty)
            {
                inst.op = Op::Literal(lit);
                changed = true;
            }
        }
        if let Some(term) = &mut block.terminator
            && let Exit::Branch {
                condition,
                then_,
                else_,
            } = &term.kind
            && !assertions.contains(condition)
            && let Lattice::Const(Literal::Bool(take_then)) = value_state(&state, *condition)
        {
            let chosen = if take_then {
                super::clone_edge(then_)
            } else {
                super::clone_edge(else_)
            };
            term.kind = Exit::Jump(chosen);
            changed = true;
        }
    }
    if changed && stranded(function) {
        super::dce::eliminate_function_unreachable_blocks(function);
    }
    changed
}

/// Whether no path reaches a `resume`: a cleanup such as
/// `defer { while true {} }` never ends. Core has no such block
/// (`ResumeOutsideHandler`), so it cannot wait for the pass that removes the
/// others.
fn stranded(function: &core::Function) -> bool {
    let resumes = |b: &BasicBlock| {
        b.terminator
            .as_ref()
            .is_some_and(|t| matches!(t.kind, Exit::Resume))
    };
    function.blocks.iter().any(resumes)
        && function
            .blocks
            .iter()
            .zip(super::dce::reachable_blocks(function))
            .any(|(b, live)| !live && resumes(b))
}

fn eval_op(op: &Op, state: &[Lattice], shapes: &[DefShape]) -> Lattice {
    match op {
        Op::Literal(lit) => Lattice::Const(*lit),
        // Overflow or zero divisor must NOT be folded; keep instruction intact
        // so it traps at its original Span only if control flow reaches it.
        Op::CheckedAdd(lhs, rhs) => eval_int_binop(state, *lhs, *rhs, i64::checked_add),
        Op::CheckedSub(lhs, rhs) => eval_int_binop(state, *lhs, *rhs, i64::checked_sub),
        Op::CheckedMul(lhs, rhs) => eval_int_binop(state, *lhs, *rhs, i64::checked_mul),
        Op::CheckedDiv(lhs, rhs) => eval_int_binop(state, *lhs, *rhs, |a, b| {
            if b != 0 { a.checked_div(b) } else { None }
        }),
        Op::CheckedRem(lhs, rhs) => eval_int_binop(state, *lhs, *rhs, |a, b| {
            if b != 0 { a.checked_rem(b) } else { None }
        }),
        Op::CheckedNeg(val) => match value_state(state, *val) {
            Lattice::Const(Literal::Int(a)) => a
                .checked_neg()
                .map_or(Lattice::Bottom, |n| Lattice::Const(Literal::Int(n))),
            Lattice::Top => Lattice::Top,
            Lattice::Const(_) | Lattice::Bottom => Lattice::Bottom,
        },
        Op::Compare(cmp, lhs, rhs) => eval_compare(state, *cmp, *lhs, *rhs),
        Op::Not(val) => match value_state(state, *val) {
            Lattice::Const(Literal::Bool(b)) => Lattice::Const(Literal::Bool(!b)),
            Lattice::Top => Lattice::Top,
            Lattice::Const(_) | Lattice::Bottom => Lattice::Bottom,
        },
        Op::Field(record, field) => match shapes.get(record.0) {
            Some(DefShape::Record(fields)) => fields
                .iter()
                .find(|(fid, _)| fid == field)
                .map_or(Lattice::Bottom, |(_, val)| value_state(state, *val)),
            _ => Lattice::Bottom,
        },
        Op::IsVariant(value, variant) => match shapes.get(value.0) {
            Some(DefShape::Variant(known)) => Lattice::Const(Literal::Bool(known == variant)),
            _ => Lattice::Bottom,
        },
        Op::Length(value) => match shapes.get(value.0) {
            Some(DefShape::ArrayLen(len) | DefShape::Text { char_len: len, .. }) => {
                i64::try_from(*len)
                    .map(Literal::Int)
                    .map_or(Lattice::Bottom, Lattice::Const)
            }
            _ => Lattice::Bottom,
        },
        Op::ByteLength(value) => match shapes.get(value.0) {
            Some(DefShape::Text { byte_len, .. }) => i64::try_from(*byte_len)
                .map(Literal::Int)
                .map_or(Lattice::Bottom, Lattice::Const),
            _ => Lattice::Bottom,
        },
        Op::Capture(env, field) => match shapes.get(env.0) {
            Some(DefShape::Environment(captures)) => captures
                .get(field.0)
                .map_or(Lattice::Bottom, |&val| value_state(state, val)),
            _ => Lattice::Bottom,
        },
        Op::Call { .. }
        | Op::Intrinsic(..)
        | Op::Handle(..)
        | Op::HandleGroup(..)
        | Op::Perform(..)
        | Op::Record(_)
        | Op::Variant(..)
        | Op::Array(_)
        | Op::Index(..)
        | Op::View { .. }
        | Op::Text(_)
        | Op::Update { .. }
        | Op::Push(..)
        | Op::Concat(..)
        | Op::NativeText(_)
        | Op::NativeCallCheck(_)
        | Op::Own(_)
        | Op::Environment(..)
        | Op::Closure(..)
        | Op::MakeDyn { .. } => Lattice::Bottom,
    }
}

fn eval_int_binop(
    state: &[Lattice],
    lhs: ValueId,
    rhs: ValueId,
    op: impl FnOnce(i64, i64) -> Option<i64>,
) -> Lattice {
    match (value_state(state, lhs), value_state(state, rhs)) {
        (Lattice::Const(Literal::Int(a)), Lattice::Const(Literal::Int(b))) => {
            op(a, b).map_or(Lattice::Bottom, |res| Lattice::Const(Literal::Int(res)))
        }
        (Lattice::Bottom, _) | (_, Lattice::Bottom) => Lattice::Bottom,
        (Lattice::Const(_), Lattice::Const(_)) => Lattice::Bottom,
        _ => Lattice::Top,
    }
}

fn eval_compare(state: &[Lattice], cmp: Compare, lhs: ValueId, rhs: ValueId) -> Lattice {
    match (value_state(state, lhs), value_state(state, rhs)) {
        (Lattice::Const(Literal::Int(a)), Lattice::Const(Literal::Int(b))) => {
            let res = match cmp {
                Compare::Eq => a == b,
                Compare::Ne => a != b,
                Compare::Lt => a < b,
                Compare::Le => a <= b,
                Compare::Gt => a > b,
                Compare::Ge => a >= b,
            };
            Lattice::Const(Literal::Bool(res))
        }
        (Lattice::Const(Literal::Bool(a)), Lattice::Const(Literal::Bool(b))) => match cmp {
            Compare::Eq => Lattice::Const(Literal::Bool(a == b)),
            Compare::Ne => Lattice::Const(Literal::Bool(a != b)),
            _ => Lattice::Bottom,
        },
        (Lattice::Const(Literal::Unit), Lattice::Const(Literal::Unit)) => match cmp {
            Compare::Eq => Lattice::Const(Literal::Bool(true)),
            Compare::Ne => Lattice::Const(Literal::Bool(false)),
            _ => Lattice::Bottom,
        },
        (Lattice::Bottom, _) | (_, Lattice::Bottom) => Lattice::Bottom,
        (Lattice::Const(_), Lattice::Const(_)) => Lattice::Bottom,
        _ => Lattice::Top,
    }
}

fn propagate_edge(
    edge: &Edge,
    is_switch_case: bool,
    blocks: &[BasicBlock],
    reachable: &mut [bool],
    state: &mut [Lattice],
    progress: &mut bool,
) {
    let dst = edge.target.0;
    if dst == 0 || dst >= blocks.len() {
        return;
    }
    if !reachable[dst] {
        reachable[dst] = true;
        *progress = true;
    }
    let params = &blocks[dst].params;
    let implicit_len = if is_switch_case {
        params.len().saturating_sub(edge.args.len())
    } else {
        0
    };
    for param in &params[..implicit_len] {
        let merged = meet(state[param.id.0], Lattice::Bottom);
        if merged != state[param.id.0] {
            state[param.id.0] = merged;
            *progress = true;
        }
    }
    for (param, &arg) in params[implicit_len..].iter().zip(&edge.args) {
        let incoming = value_state(state, arg);
        let merged = meet(state[param.id.0], incoming);
        if merged != state[param.id.0] {
            state[param.id.0] = merged;
            *progress = true;
        }
    }
}

fn value_state(state: &[Lattice], v: ValueId) -> Lattice {
    state.get(v.0).copied().unwrap_or(Lattice::Bottom)
}

fn literal_matches_ty(lit: Literal, ty: &IrTy) -> bool {
    matches!(
        (lit, ty),
        (Literal::Unit, IrTy::Unit) | (Literal::Int(_), IrTy::Int) | (Literal::Bool(_), IrTy::Bool)
    )
}

fn max_value_slot(blocks: &[BasicBlock]) -> usize {
    let mut max_slot = 0usize;
    for block in blocks {
        for def in block
            .params
            .iter()
            .chain(block.instructions.iter().map(|i| &i.result))
        {
            max_slot = max_slot.max(def.id.0 + 1);
        }
    }
    max_slot
}
