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
//!   terminator's `Span`. `Exit::Switch` on a variant built in this function
//!   becomes a jump to its case, with the payload as explicit arguments.
//! - Floating-point results fold only when they are finite (#1148). A NaN has
//!   no portable payload, and an overflow is an event of the AD tape.
use crate::ir::{
    FieldId, IrTy, Literal, Program, ValueId, VariantId,
    core::{self, BasicBlock, Compare, Edge, Exit, Op},
    intrinsic::Intrinsic,
};
use std::collections::BTreeMap;

/// Bytes of a text that two constant texts may become (#1148). Longer results
/// would trade a short concatenation for data in every copy of the function.
const TEXT: usize = 256;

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
    Variant(VariantId, Vec<ValueId>),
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
                Op::Variant(variant, fields) => DefShape::Variant(*variant, fields.clone()),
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
                let next = eval_op(&inst.op, &state, &shapes);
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
                exit @ Exit::Switch { .. } if let Some(edge) = selected(exit, &shapes) => {
                    propagate_edge(
                        &edge,
                        false,
                        &function.blocks,
                        &mut reachable,
                        &mut state,
                        &mut progress,
                    );
                }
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
    let mut texts: BTreeMap<ValueId, String> = BTreeMap::new();
    let mut aliases: BTreeMap<ValueId, ValueId> = BTreeMap::new();
    let nots: BTreeMap<ValueId, ValueId> = function
        .blocks
        .iter()
        .flat_map(|b| &b.instructions)
        .filter_map(|i| match i.op {
            Op::Not(v) => Some((i.result.id, v)),
            _ => None,
        })
        .collect();
    for (bi, block) in function.blocks.iter_mut().enumerate() {
        if !reachable[bi] {
            continue;
        }
        for inst in &mut block.instructions {
            if assertions.contains(&inst.result.id) || matches!(inst.op, Op::Literal(_)) {
                continue;
            }
            match &inst.op {
                Op::Text(text) if text.len() <= TEXT => {
                    texts.insert(inst.result.id, text.clone());
                    continue;
                }
                Op::Concat(a, b) => {
                    if let (Some(a), Some(b)) = (texts.get(a), texts.get(b))
                        && a.len() + b.len() <= TEXT
                    {
                        let text = format!("{a}{b}");
                        texts.insert(inst.result.id, text.clone());
                        inst.op = Op::Text(text);
                        changed = true;
                    }
                    continue;
                }
                _ => {}
            }
            if let Lattice::Const(lit) = value_state(&state, inst.result.id)
                && literal_matches_ty(lit, &inst.result.ty)
            {
                inst.op = Op::Literal(lit);
                changed = true;
            } else if let Some(v) = identity(&inst.op, &state, &nots) {
                // The check of the original operation never fires. Leave a
                // literal without uses, so every value keeps its number.
                aliases.insert(inst.result.id, v);
                inst.op = Op::Literal(match inst.result.ty {
                    IrTy::Bool => Literal::Bool(false),
                    _ => Literal::Int(0),
                });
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
        if let Some(term) = &mut block.terminator
            && let Some(edge) = selected(&term.kind, &shapes)
        {
            term.kind = Exit::Jump(edge);
            changed = true;
        }
    }
    if !aliases.is_empty() {
        // An operand is defined before the result on every path that reaches
        // it, so a chain of aliases ends.
        let resolve = |v: &mut ValueId| {
            while let Some(&next) = aliases.get(v) {
                *v = next;
            }
        };
        for (block, live) in function.blocks.iter_mut().zip(&reachable) {
            if !live {
                continue;
            }
            for inst in &mut block.instructions {
                super::visit_op_values_mut(&mut inst.op, resolve);
            }
            if let Some(term) = &mut block.terminator {
                super::visit_exit_values_mut(&mut term.kind, resolve);
            }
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

/// The edge that a switch on a variant of this function takes. Its payload
/// precedes the explicit arguments of a case, and a default takes none.
fn selected(exit: &Exit, shapes: &[DefShape]) -> Option<Edge> {
    let Exit::Switch {
        value,
        cases,
        default,
    } = exit
    else {
        return None;
    };
    let DefShape::Variant(tag, fields) = shapes.get(value.0)? else {
        return None;
    };
    (default.is_some() || cases.iter().any(|c| c.variant == *tag))
        .then(|| super::sroa::selected_edge(*tag, fields, cases, default))
}

/// The operand that an operation always returns, without any trap.
fn identity(op: &Op, state: &[Lattice], nots: &BTreeMap<ValueId, ValueId>) -> Option<ValueId> {
    let is = |v: &ValueId, n: i64| value_state(state, *v) == Lattice::Const(Literal::Int(n));
    let both = |x: &ValueId, y: &ValueId, n: i64| {
        if is(y, n) {
            Some(*x)
        } else {
            is(x, n).then_some(*y)
        }
    };
    match op {
        Op::CheckedAdd(x, y) => both(x, y, 0),
        Op::CheckedMul(x, y) => both(x, y, 1),
        Op::CheckedSub(x, y) => is(y, 0).then_some(*x),
        Op::CheckedDiv(x, y) => is(y, 1).then_some(*x),
        Op::Not(x) => nots.get(x).copied(),
        Op::Intrinsic(i, xs) => match i {
            Intrinsic::IntBitOr | Intrinsic::IntBitXor => both(&xs[0], &xs[1], 0),
            Intrinsic::IntBitAnd => both(&xs[0], &xs[1], -1),
            Intrinsic::IntShl | Intrinsic::IntShr => is(&xs[1], 0).then_some(xs[0]),
            _ => None,
        },
        _ => None,
    }
}

/// A primitive of known operands, and `x & 0`.
fn eval_intrinsic(i: Intrinsic, xs: &[ValueId], state: &[Lattice]) -> Lattice {
    use Intrinsic::*;
    let float = |x: f64| {
        if x.is_finite() {
            Lattice::Const(Literal::F64(x.to_bits()))
        } else {
            Lattice::Bottom
        }
    };
    let bit = |b: bool| Lattice::Const(Literal::Bool(b));
    match (i, xs) {
        (IntBitAnd, &[x, y]) => absorb(state, x, y, |x, y| Some(x & y)),
        (IntBitOr, &[x, y]) => eval_int_binop(state, x, y, |x, y| Some(x | y)),
        (IntBitXor, &[x, y]) => eval_int_binop(state, x, y, |x, y| Some(x ^ y)),
        // The callers guard the count. Other counts have no meaning in Core.
        (IntShl, &[x, y]) => eval_int_binop(state, x, y, |x, y| {
            (0..64).contains(&y).then(|| x.wrapping_shl(y as u32))
        }),
        (IntShr, &[x, y]) => eval_int_binop(state, x, y, |x, y| {
            (0..64).contains(&y).then(|| x.wrapping_shr(y as u32))
        }),
        (F64Add | F64Sub | F64Mul | F64Div, &[x, y]) => {
            match (value_state(state, x), value_state(state, y)) {
                (Lattice::Const(Literal::F64(x)), Lattice::Const(Literal::F64(y))) => {
                    let (x, y) = (f64::from_bits(x), f64::from_bits(y));
                    float(match i {
                        F64Add => x + y,
                        F64Sub => x - y,
                        F64Mul => x * y,
                        _ => x / y,
                    })
                }
                (Lattice::Top, Lattice::Top | Lattice::Const(_))
                | (Lattice::Const(_), Lattice::Top) => Lattice::Top,
                _ => Lattice::Bottom,
            }
        }
        (
            F64Neg | F64ToF32 | F64IsNan | F64IsFinite | F64IsInfinite | IntToF64 | CharCode,
            &[x],
        ) => match (i, value_state(state, x)) {
            (_, Lattice::Top) => Lattice::Top,
            (IntToF64, Lattice::Const(Literal::Int(n))) => float(n as f64),
            (CharCode, Lattice::Const(Literal::Char(c))) => {
                Lattice::Const(Literal::Int(i64::from(u32::from(c))))
            }
            (_, Lattice::Const(Literal::F64(x))) => {
                let x = f64::from_bits(x);
                match i {
                    F64Neg => float(-x),
                    F64ToF32 => float(f64::from(x as f32)),
                    F64IsNan => bit(x.is_nan()),
                    F64IsFinite => bit(x.is_finite()),
                    F64IsInfinite => bit(x.is_infinite()),
                    _ => Lattice::Bottom,
                }
            }
            _ => Lattice::Bottom,
        },
        _ => Lattice::Bottom,
    }
}

/// `x * 0` and `x & 0` are 0 for every `Int`, and neither can trap.
fn absorb(
    state: &[Lattice],
    lhs: ValueId,
    rhs: ValueId,
    op: impl FnOnce(i64, i64) -> Option<i64>,
) -> Lattice {
    let zero = Lattice::Const(Literal::Int(0));
    if value_state(state, lhs) == zero || value_state(state, rhs) == zero {
        return zero;
    }
    eval_int_binop(state, lhs, rhs, op)
}

fn eval_op(op: &Op, state: &[Lattice], shapes: &[DefShape]) -> Lattice {
    match op {
        Op::Literal(lit) => Lattice::Const(*lit),
        // Overflow or zero divisor must NOT be folded; keep instruction intact
        // so it traps at its original Span only if control flow reaches it.
        Op::CheckedAdd(lhs, rhs) => eval_int_binop(state, *lhs, *rhs, i64::checked_add),
        Op::CheckedSub(lhs, rhs) => eval_int_binop(state, *lhs, *rhs, i64::checked_sub),
        Op::CheckedMul(lhs, rhs) => absorb(state, *lhs, *rhs, i64::checked_mul),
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
            Some(DefShape::Variant(known, _)) => Lattice::Const(Literal::Bool(known == variant)),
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
        Op::Intrinsic(i, xs) => eval_intrinsic(*i, xs, state),
        Op::Call { .. }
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
        (Lattice::Const(Literal::Int(a)), Lattice::Const(Literal::Int(b))) => compared(cmp, &a, &b),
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
        // IEEE 754: a NaN is unordered and unequal, and both zeros are equal.
        (Lattice::Const(Literal::F64(a)), Lattice::Const(Literal::F64(b))) => {
            compared(cmp, &f64::from_bits(a), &f64::from_bits(b))
        }
        (Lattice::Const(Literal::Char(a)), Lattice::Const(Literal::Char(b))) => {
            compared(cmp, &a, &b)
        }
        (Lattice::Bottom, _) | (_, Lattice::Bottom) => Lattice::Bottom,
        (Lattice::Const(_), Lattice::Const(_)) => Lattice::Bottom,
        _ => Lattice::Top,
    }
}

fn compared<T: PartialOrd>(cmp: Compare, a: &T, b: &T) -> Lattice {
    Lattice::Const(Literal::Bool(match cmp {
        Compare::Eq => a == b,
        Compare::Ne => a != b,
        Compare::Lt => a < b,
        Compare::Le => a <= b,
        Compare::Gt => a > b,
        Compare::Ge => a >= b,
    }))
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
        (Literal::Unit, IrTy::Unit)
            | (Literal::Int(_), IrTy::Int)
            | (Literal::Bool(_), IrTy::Bool)
            | (Literal::F64(_), IrTy::F64)
            | (Literal::Char(_), IrTy::Char)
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
