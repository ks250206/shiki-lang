mod escape;
#[cfg(not(target_family = "wasm"))]
mod loans;
use super::{PassMode, Repr, Token};
use crate::ir::{
    core::{Callee, Exit, Op},
    *,
};
pub use escape::EscapeSummary;
pub(super) use escape::summaries;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Borrow(ValueId),
    Move(ValueId),
    Retain(ValueId),
    Release(ValueId),
    EnsureUnique(ValueId),
}
#[derive(Debug)]
pub struct Plan {
    pub functions: Vec<Frame>,
}
#[derive(Debug)]
pub struct Frame {
    pub escape: EscapeSummary,
    pub(crate) rc_elision: bool,
    pub declaration: bool,
    pub params: Vec<PassMode>,
    /// Caller-side parameter modes of each indirect entry: the trait
    /// declaration for a vtable slot (`MakeDyn`), the environment pin then
    /// Own for a closure target (`Op::Closure`). Direct calls use `params`.
    pub boundaries: Vec<Vec<PassMode>>,
    /// Entry parameters that rely solely on the caller's pin, without their
    /// own reference (ADR 0287). Each is a Borrow parameter, confined to the
    /// entry block, and Borrow on every indirect boundary. At runtime the frame
    /// additionally requires the call site to pass that argument as Borrow.
    pub entry_borrows: Vec<ValueId>,
    /// Own slots that can also accept a caller pin. Own remains the default
    /// (including last-use moves). A borrowed slot clears without decrement.
    pub(super) read_only: Set,
    pub result: PassMode,
    pub values: BTreeMap<ValueId, Repr>,
    pub entry_failure: Vec<Action>,
    pub blocks: Vec<Block>,
}
#[derive(Debug)]
pub struct Block {
    pub inputs: Vec<ValueId>,
    pub steps: Vec<Step>,
    pub exits: Vec<Transfer>,
    pub unwind: Option<BlockId>,
    pub selector: Option<ValueId>,
    /// Reuse tokens held on entry, in slots of dead owners (#617).
    pub tokens: Vec<Token>,
    /// Slots that may hold a token when a step or the exit fails. The unwind
    /// edge frees what is left in them.
    pub abandon: Vec<ValueId>,
}
#[derive(Debug)]
pub struct Step {
    pub result: ValueId,
    pub kind: Kind,
    // The source borrow ends here, including uses on normal and unwind
    // edges. A backend can release it after retaining the projected field.
    pub last_projection: bool,
    // Other operands whose last use on any edge is this borrow.
    pub last_borrows: Vec<ValueId>,
    /// Move the child out of a uniquely owned source. No later step, exit or
    /// handler reads the hole that this leaves (see [`super::plan_moves`]).
    pub take: bool,
    /// A fused tree_get may take through this still-live Map when the
    /// projected root is a local loan. Both paths must be safe to empty.
    pub(crate) take_map: Option<ValueId>,
    pub(super) operands: Vec<ValueId>,
    pub args: Vec<Action>,
    pub failure: Vec<Action>,
    /// One per heap argument of a direct call, after RC elision.
    pub call_reasons: Vec<CallReason>,
    /// The source owner becomes a reuse token instead of being released.
    pub acquire: Option<Token>,
    /// Build the result in this token's storage, if it holds any.
    pub consume: Option<ValueId>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CallReason {
    DeclaredBorrow,
    Duplicate,
    LastUse,
    RequiresOwner,
    PinnedRead,
    UnwindPinnedRead,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Call(FnId),
    /// First operand pins the environment. All explicit heap arguments are Own.
    Closure,
    /// First operand pins dispatch, followed by the declaration's receiver and arguments.
    Dyn(FnId),
    /// Borrow the source. On success retain the projected heap value (the
    /// backing owner for View), never expose an interior borrow in Phase 2a.
    Project {
        checked: bool,
    },
    Allocate,
    Read,
    Checked,
    Total,
}
#[derive(Clone, Debug)]
pub struct Transfer {
    pub target: Destination,
    pub(super) operands: Vec<ValueId>,
    pub args: Vec<Action>,
    pub cleanup: Vec<Action>,
    pub(super) projected: usize,
    // The remaining operands are implicit, unchanged slots, never scratch.
    pub(super) explicit: usize,
    /// Owners in `cleanup` whose storage passes to the target, in order.
    pub acquire: Vec<Token>,
    /// Tokens freed on this edge.
    pub abandon: Vec<ValueId>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Destination {
    Block(BlockId),
    Return,
    Trap,
}

type Set = BTreeSet<ValueId>;
struct Draft {
    inputs: Vec<ValueId>,
    steps: Vec<(ValueId, Kind, Vec<ValueId>)>,
    exits: Vec<(Destination, Vec<ValueId>)>,
    unwind: Option<BlockId>,
    selector: Option<ValueId>,
    projected: Vec<usize>,
    explicit: Vec<usize>,
}

fn draft(b: &core::BasicBlock) -> Result<Draft, Unsupported> {
    let mut steps = vec![];
    let inputs: Vec<_> = b.params.iter().map(|d| d.id).collect();
    for i in &b.instructions {
        let (kind, args) = match &i.op {
            Op::Intrinsic(op, args)
                if matches!(
                    op.name(),
                    "tensor.from_array"
                        | "tensor.reshape"
                        | "tensor.data"
                        | "tensor.shape"
                        | "tensor.sum"
                        | "tensor.mean"
                        | "tensor.max"
                        | "tensor.item"
                        | "tensor.transpose"
                        | "tensor.matmul"
                        | "tensor.add"
                        | "tensor.sub"
                        | "tensor.mul"
                        | "tensor.div"
                        | "tensor.neg"
                        | "tensor.zeros"
                        | "tensor.ones"
                        | "tensor.filled"
                        | "ad.stop_gradient"
                        | "tensor.add_bias"
                        | "tensor.tanh"
                        | "tensor.exp"
                        | "tensor.log"
                        | "tensor.relu"
                        | "tensor.sqrt"
                        | "tensor.stop_gradient"
                        | "char.code"
                        | "char.from"
                        | "char.is_whitespace"
                        | "int.shl"
                        | "int.shr"
                        | "int.wrapping_add"
                        | "int.wrapping_sub"
                        | "int.wrapping_mul"
                        | "int.umulhi"
                        | "int.udiv"
                        | "int.urem"
                        | "int.ushr"
                        | "int.popcnt"
                        | "str.byte"
                        | "value.eq"
                        | "enum.ordinal"
                        | "value.cmp"
                        | "value.text"
                        | "console.text"
                        | "str.upper"
                        | "str.lower"
                        | "value.nests"
                        | "trap.text"
                        | "array.flatten"
                        | "str.bytes"
                        | "str.from_bytes"
                        | "int.bit_and"
                        | "int.bit_or"
                        | "int.bit_xor"
                        | "char.is_xid_start"
                        | "char.is_xid_continue"
                        | "char.is_alphabetic"
                        | "char.is_numeric"
                        | "char.is_alphanumeric"
                        | "char.is_uppercase"
                        | "char.is_lowercase"
                        | "int.unsigned_text"
                        | "f64.bits"
                        | "dense.filled"
                        | "dense.new"
                        | "dense.len"
                        | "dense.at"
                        | "dense.slice"
                        | "dense.push"
                        | "dense.extend"
                        | "dense.utf8"
                        | "dense.valid_utf8"
                        | "dense.text"
                        | "dense.array"
                        | "dense.pack"
                        | "dense.exchange"
                        | "exact.binary"
                        | "provider.call"
                        | "f64.from_bits"
                        | "f64.to_f32"
                        | "f64.to_f16"
                        | "f64.to_bf16"
                        | "f64.is_infinite"
                        | "f64.add"
                        | "f64.sub"
                        | "f64.mul"
                        | "f64.div"
                        | "f64.rem"
                        | "f64.neg"
                        | "f64.abs"
                        | "f64.sqrt"
                        | "f64.floor"
                        | "f64.ceil"
                        | "f64.round"
                        | "f64.trunc"
                        | "f64.min"
                        | "f64.max"
                        | "f64.powi"
                        | "f64.atan2"
                        | "f64.hypot"
                        | "f64.sin"
                        | "f64.cos"
                        | "f64.tan"
                        | "f64.asin"
                        | "f64.acos"
                        | "f64.atan"
                        | "f64.exp"
                        | "f64.ln"
                        | "f64.log10"
                        | "f64.log2"
                        | "f64.sinh"
                        | "f64.cosh"
                        | "f64.tanh"
                        | "f64.cbrt"
                        | "f64.mul_add"
                        | "f64.pow"
                        | "f64.is_finite"
                        | "f64.parse"
                        | "f64.parses"
                        | "int.to_f64"
                        | "f64.to_int"
                        | "f64.is_nan"
                        | "f64.text"
                        | "f64.fixed"
                        | "f64.exp_fixed"
                ) =>
            {
                (Kind::Read, args.clone())
            }
            Op::Handle(..) | Op::HandleGroup(..) => (Kind::Read, seq::operands(&i.op)),
            Op::Intrinsic(..) => {
                return Err(Unsupported {
                    span: i.result.span,
                    feature: "native operation",
                });
            }
            Op::Literal(_) => (Kind::Total, vec![]),
            Op::CheckedAdd(a, b)
            | Op::CheckedSub(a, b)
            | Op::CheckedMul(a, b)
            | Op::CheckedRem(a, b)
            | Op::CheckedDiv(a, b) => (Kind::Checked, vec![*a, *b]),
            Op::Array(args) => (Kind::Allocate, args.clone()),
            Op::Call {
                target: Callee::Direct(id),
                args,
                ..
            } => (Kind::Call(*id), args.clone()),
            Op::Call {
                target: Callee::Closure(v),
                args,
                ..
            } => (
                Kind::Closure,
                std::iter::once(*v).chain(args.iter().copied()).collect(),
            ),
            Op::Call {
                target: Callee::Dyn { receiver, method },
                args,
                ..
            } => (
                Kind::Dyn(*method),
                [*receiver, *receiver]
                    .into_iter()
                    .chain(args.iter().copied())
                    .collect(),
            ),
            Op::Field(v, _) | Op::Capture(v, _) => (Kind::Project { checked: false }, vec![*v]),
            Op::Index(v, _) | Op::View { source: v, .. } => {
                (Kind::Project { checked: true }, vec![*v])
            }
            Op::Not(..) | Op::Compare(..) => (Kind::Total, vec![]),
            Op::CheckedNeg(..) | Op::NativeCallCheck(_) => (Kind::Checked, vec![]),
            Op::IsVariant(..) | Op::Length(..) | Op::ByteLength(..) | Op::Perform(..) => {
                (Kind::Read, seq::operands(&i.op))
            }
            Op::Text(..)
            | Op::Record(..)
            | Op::Variant(..)
            | Op::Environment(..)
            | Op::MakeDyn { .. }
            | Op::Closure(..)
            | Op::Own(..)
            | Op::Concat(..)
            | Op::NativeText(_)
            | Op::Push(..)
            | Op::Update { .. } => (Kind::Allocate, seq::operands(&i.op)),
        };
        steps.push((i.result.id, kind, args));
    }
    let edge = |e: &core::Edge| (Destination::Block(e.target), e.args.clone());
    let t = b.terminator.as_ref().expect("verified");
    let exits = match &t.kind {
        // A tail edge stages its arguments exactly as a jump does (ADR 0281).
        Exit::Jump(e) | Exit::TailJump(e) => vec![edge(e)],
        Exit::Branch { then_, else_, .. } => vec![edge(then_), edge(else_)],
        Exit::Return(v) => vec![(Destination::Return, vec![*v])],
        Exit::Trap { .. } | Exit::Unreachable => vec![(Destination::Trap, vec![])],
        Exit::Resume => vec![(Destination::Trap, vec![])],
        Exit::Switch { cases, default, .. } => cases
            .iter()
            .map(|c| edge(&c.edge))
            .chain(default.iter().map(edge))
            .collect(),
    };
    Ok(Draft {
        inputs,
        steps,
        exits,
        unwind: b.unwind,
        selector: match t.kind {
            Exit::Switch { value, .. } => Some(value),
            _ => None,
        },
        projected: vec![],
        explicit: vec![],
    })
}

// Turn dominating heap uses into additional parallel block arguments, including
// through empty blocks and back edges. Scalars stay in Core SSA.
fn thread_owners(f: &core::Function, blocks: &mut [Draft], heap: &Set) {
    let live = seq::live_in(f, |v| heap.contains(&v));
    for (i, b) in blocks.iter_mut().enumerate() {
        b.selector = b.selector.filter(|v| heap.contains(v));
        b.inputs.retain(|v| heap.contains(v));
        b.inputs.extend(&live[i]);
        for (dest, args) in &mut b.exits {
            args.retain(|v| heap.contains(v));
            b.explicit.push(args.len());
            if let Destination::Block(id) = dest {
                args.extend(&live[id.0]);
            }
        }
    }
}
fn cleanup(owned: &[ValueId]) -> Vec<Action> {
    owned.iter().rev().copied().map(Action::Release).collect()
}
fn transfer(owned: &mut Vec<ValueId>, args: &[(ValueId, PassMode)], later: &Set) -> Vec<Action> {
    args.iter()
        .enumerate()
        .map(|(i, &(v, mode))| {
            if mode == PassMode::Borrow {
                return Action::Borrow(v);
            }
            if !later.contains(&v)
                && !args[i + 1..].iter().any(|a| a.0 == v)
                && let Some(index) = owned.iter().position(|&x| x == v)
            {
                owned.remove(index);
                return Action::Move(v);
            }
            Action::Retain(v)
        })
        .collect()
}
/// `handler` holds the inputs of the block's unwind target. Only those must
/// survive every step; any other owner may move at its last use, because the
/// failure cleanup scans slots and a cleared slot costs no decrement.
fn block(
    b: Draft,
    mut owned: Vec<ValueId>,
    heap: &Set,
    modes: &[Vec<PassMode>],
    handler: &[ValueId],
) -> Block {
    let mut last = BTreeMap::new();
    for (i, (_, _, args)) in b.steps.iter().enumerate() {
        for &v in args {
            last.insert(v, i);
        }
    }
    for (_, args) in &b.exits {
        for &v in args {
            last.insert(v, b.steps.len());
        }
    }
    for &v in b.selector.iter().chain(handler) {
        last.insert(v, b.steps.len());
    }
    let mut steps = vec![];
    for (i, (result, kind, args)) in b.steps.into_iter().enumerate() {
        let params: Vec<_> = args
            .iter()
            .enumerate()
            .filter(|(_, v)| heap.contains(v))
            .map(|(j, &v)| {
                (
                    v,
                    match kind {
                        Kind::Call(id) => modes[id.0][j],
                        Kind::Closure | Kind::Dyn(_) if j == 0 => PassMode::Borrow,
                        Kind::Dyn(id) => modes[id.0][j - 1],
                        Kind::Read | Kind::Project { .. } => PassMode::Borrow,
                        _ => PassMode::Own,
                    },
                )
            })
            .collect();
        // A sibling Borrow pins the caller's reference through the entire
        // call, even when the final argument consumes the same value.
        let later = params
            .iter()
            .filter(|(v, mode)| last[v] > i || *mode == PassMode::Borrow)
            .map(|p| p.0)
            .collect();
        // Allocation may fail before fields are installed. Direct calls consume
        // arguments even on entry failure.
        let before = cleanup(&owned);
        let args = transfer(&mut owned, &params, &later);
        let failure = match kind {
            Kind::Call(_) | Kind::Closure | Kind::Dyn(_) => cleanup(&owned),
            Kind::Total | Kind::Project { checked: false } => vec![],
            _ => before,
        };
        let projection = matches!(kind, Kind::Project { checked: false });
        let mut last_borrows: Vec<_> = args
            .iter()
            .filter_map(|a| match a {
                Action::Borrow(v) if last[v] == i && !projection => Some(*v),
                _ => None,
            })
            .collect();
        last_borrows.dedup();
        steps.push(Step {
            take: false,
            take_map: None,
            acquire: None,
            consume: None,
            call_reasons: vec![],
            last_projection: projection && params.first().is_some_and(|(v, _)| last[v] == i),
            last_borrows,
            result,
            operands: params.iter().map(|p| p.0).collect(),
            kind,
            args,
            failure,
        });
        if heap.contains(&result) {
            owned.push(result)
        }
    }
    let exits = b
        .exits
        .into_iter()
        .enumerate()
        .map(|(i, (target, args))| {
            let mut remaining = owned.clone();
            // Model the physical staging copies. Dominating owners threaded
            // through unchanged slots already transfer without a copy.
            let staged = args[..b.explicit[i]].iter().copied().collect();
            let operands = args.clone();
            let args = transfer(
                &mut remaining,
                &args
                    .into_iter()
                    .map(|v| (v, PassMode::Own))
                    .collect::<Vec<_>>(),
                &staged,
            );
            Transfer {
                acquire: vec![],
                abandon: vec![],
                projected: b.projected[i],
                explicit: b.explicit[i],
                target,
                operands,
                args,
                cleanup: cleanup(&remaining),
            }
        })
        .collect();
    Block {
        inputs: b.inputs,
        unwind: b.unwind,
        selector: b.selector,
        tokens: vec![],
        abandon: vec![],
        steps,
        exits,
    }
}

/// A positive list over verified Core, before e.g. Perform and intrinsics
/// collapse into Kind::Read. Only free uses of the original SSA slot may
/// cross a block boundary. Checked projections manage their results separately. No phi, call or capture.
pub(super) fn read_only_params(f: &core::Function) -> Set {
    #[cfg(not(target_family = "wasm"))]
    if f.parallel_leaf() {
        return Set::new();
    }
    if f.declaration.is_some() || f.lifted.is_some() || f.signature.effects != Effects::default() {
        return Set::new();
    }
    let mut candidates: Set = f.blocks[0]
        .params
        .iter()
        .zip(&f.signature.params)
        .filter(|(d, p)| {
            !p.local
                && matches!(
                    &d.ty,
                    IrTy::String | IrTy::StrView | IrTy::Array(_) | IrTy::Slice(_) | IrTy::Octets
                )
        })
        .map(|(d, _)| d.id)
        .collect();
    let mut read = Set::new();
    for b in &f.blocks {
        if candidates.is_empty() {
            break;
        }
        let exit = &b.terminator.as_ref().expect("verified").kind;
        if matches!(exit, Exit::TailJump(_)) {
            return Set::new();
        }
        for v in seq::exit_uses(exit) {
            candidates.remove(&v);
        }
        for i in &b.instructions {
            match &i.op {
                Op::Length(v)
                | Op::ByteLength(v)
                | Op::Index(v, _)
                | Op::View { source: v, .. } => {
                    read.insert(*v);
                }
                Op::Perform(..) | Op::Handle(..) | Op::HandleGroup(..) => return Set::new(),
                op => {
                    for v in seq::operands(op) {
                        candidates.remove(&v);
                    }
                }
            }
        }
    }
    candidates.retain(|v| read.contains(v));
    candidates
}

#[cfg(not(target_family = "wasm"))]
impl Frame {
    pub(crate) fn accepts_pin(&self, v: ValueId) -> bool {
        self.entry_borrows.contains(&v) || (self.rc_elision && self.read_only.contains(&v))
    }
}

/// A non-repeated Retain at a direct call leaves the caller slot intact
/// through both continuations. Never turn a Move into a longer-lived pin.
fn elide_call(step: &mut Step, contract: &[bool], handler: &[ValueId]) {
    use CallReason::*;
    step.call_reasons = step
        .args
        .iter_mut()
        .enumerate()
        .map(|(i, a)| {
            let v = step.operands[i];
            if step.operands.iter().filter(|&&w| w == v).count() > 1 {
                Duplicate
            } else if *a == Action::Move(v) {
                LastUse
            } else if !contract[i] {
                if *a == Action::Borrow(v) {
                    DeclaredBorrow
                } else {
                    RequiresOwner
                }
            } else {
                *a = Action::Borrow(v);
                if handler.contains(&v) {
                    UnwindPinnedRead
                } else {
                    PinnedRead
                }
            }
        })
        .collect();
}

/// Cancel a staging retain and its source cleanup on the same exit.
/// No instruction, poll or failure can intervene between these actions.
pub fn elide_rc(plan: &mut Plan) {
    let contracts: Vec<Vec<_>> = plan
        .functions
        .iter()
        .map(|f| {
            f.blocks
                .first()
                .into_iter()
                .flat_map(|b| &b.inputs)
                .map(|v| f.read_only.contains(v))
                .collect()
        })
        .collect();
    for frame in &mut plan.functions {
        frame.rc_elision = true;
        frame.entry_borrows = entry_borrows(frame);
        let handlers: Vec<Vec<ValueId>> = frame
            .blocks
            .iter()
            .map(|b| {
                b.unwind
                    .map_or(vec![], |h| frame.blocks[h.0].inputs.clone())
            })
            .collect();
        for (block, handler) in frame.blocks.iter_mut().zip(handlers) {
            for step in &mut block.steps {
                if let Kind::Call(id) = step.kind {
                    elide_call(step, &contracts[id.0], &handler);
                }
            }
            for edge in &mut block.exits {
                let mut seen = Set::new();
                let repeated: Set = edge
                    .operands
                    .iter()
                    .copied()
                    .filter(|&v| !seen.insert(v))
                    .collect();
                for action in &mut edge.args {
                    if let Action::Retain(v) = *action
                        && !repeated.contains(&v)
                        && !handler.contains(&v)
                        && let Some(i) = edge.cleanup.iter().position(|a| *a == Action::Release(v))
                    {
                        edge.cleanup.remove(i);
                        *action = Action::Move(v);
                    }
                }
            }
        }
    }
}

/// Borrow parameters whose caller pin outlives every use: confined to the
/// entry block and Borrow on every indirect boundary. A Borrow threaded into a
/// later block becomes that block's owned input, so it keeps its own reference.
fn entry_borrows(frame: &Frame) -> Vec<ValueId> {
    let Some(entry) = frame.blocks.first() else {
        return vec![];
    };
    let heap = frame
        .params
        .iter()
        .enumerate()
        .filter(|(_, m)| **m != PassMode::Immediate);
    heap.zip(&entry.inputs)
        .filter(|&((j, &mode), v)| {
            mode == PassMode::Borrow
                && frame
                    .boundaries
                    .iter()
                    .all(|b| b.get(j) == Some(&PassMode::Borrow))
                && !frame.blocks[1..].iter().any(|b| b.inputs.contains(v))
        })
        .map(|(_, &v)| v)
        .collect()
}

impl Plan {
    /// Explicit plan sites, including alternative failure cleanups.
    pub fn rc_counts(&self) -> (usize, usize) {
        let mut counts = (0, 0);
        let mut count = |a: &Action| match a {
            Action::Retain(_) => counts.0 += 1,
            Action::Release(_) => counts.1 += 1,
            _ => (),
        };
        for f in &self.functions {
            f.entry_failure.iter().for_each(&mut count);
            for b in &f.blocks {
                for s in &b.steps {
                    s.args.iter().chain(&s.failure).for_each(&mut count);
                }
                for e in &b.exits {
                    e.args.iter().chain(&e.cleanup).for_each(&mut count);
                }
            }
        }
        counts
    }
}

pub fn lower(program: &Verified<'_>) -> Result<Plan, Unsupported> {
    lower_with(program, super::NativeOptConfig::default().option_repr)
}

/// [`lower_staged_with`] followed by [`elide_rc`].
pub fn lower_with(program: &Verified<'_>, option_repr: bool) -> Result<Plan, Unsupported> {
    let mut plan = lower_staged_with(program, option_repr)?;
    elide_rc(&mut plan);
    Ok(plan)
}

/// The plan before reference count elision (ADR 0287).
pub fn lower_staged(program: &Verified<'_>) -> Result<Plan, Unsupported> {
    lower_staged_with(program, super::NativeOptConfig::default().option_repr)
}

pub fn lower_staged_with(program: &Verified<'_>, option_repr: bool) -> Result<Plan, Unsupported> {
    lower_profile(program, option_repr, false)
}

pub(crate) fn lower_profile(
    program: &Verified<'_>,
    option_repr: bool,
    bootstrap: bool,
) -> Result<Plan, Unsupported> {
    core::check_subset::<true>(program.program(), bootstrap)?;
    let repr = |ty: &IrTy, span| {
        Repr::of_with(program, ty, option_repr).ok_or(Unsupported {
            span,
            feature: "native representation",
        })
    };
    let functions = &program.program().functions;
    let modes = functions
        .iter()
        .map(|f| {
            f.signature
                .params
                .iter()
                .map(|p| Ok(repr(&p.ty, p.item.span)?.mode(p.local)))
                .collect::<Result<Vec<_>, Unsupported>>()
        })
        .collect::<Result<Vec<_>, _>>()?;
    let mut frames = vec![];
    for (i, f) in functions.iter().enumerate() {
        let result = repr(&f.signature.result, f.signature.item.span)?.mode(false);
        if f.declaration.is_some() {
            frames.push(Frame {
                escape: EscapeSummary::default(),
                rc_elision: false,
                declaration: true,
                read_only: Set::new(),
                params: modes[i].clone(),
                boundaries: vec![],
                entry_borrows: vec![],
                result,
                values: BTreeMap::new(),
                entry_failure: vec![],
                blocks: vec![],
            });
            continue;
        }
        let mut values = BTreeMap::new();
        let mut heap = Set::new();
        for b in &f.blocks {
            for d in b
                .params
                .iter()
                .chain(b.instructions.iter().map(|i| &i.result))
            {
                let r = repr(&d.ty, d.span)?;
                values.insert(d.id, r);
                if r.mode(false) == PassMode::Own {
                    heap.insert(d.id);
                }
            }
        }
        let mut drafts = f.blocks.iter().map(draft).collect::<Result<Vec<_>, _>>()?;
        for d in &mut drafts {
            for (dest, args) in &d.exits {
                d.projected.push(if let Destination::Block(id) = dest {
                    let ps = &f.blocks[id.0].params;
                    ps[..ps.len() - args.len()]
                        .iter()
                        .filter(|p| heap.contains(&p.id))
                        .count()
                } else {
                    0
                });
            }
        }
        thread_owners(f, &mut drafts, &heap);
        let entry: Vec<_> = f.blocks[0]
            .params
            .iter()
            .zip(&modes[i])
            .filter(|(_, m)| **m == PassMode::Own)
            .map(|(d, _)| d.id)
            .collect();
        let handlers: Vec<Vec<ValueId>> = drafts
            .iter()
            .map(|b| b.unwind.map_or(vec![], |h| drafts[h.0].inputs.clone()))
            .collect();
        let blocks = drafts
            .into_iter()
            .enumerate()
            .map(|(j, b)| {
                let owned = if j == 0 {
                    entry.clone()
                } else {
                    b.inputs.clone()
                };
                block(b, owned, &heap, &modes, &handlers[j])
            })
            .collect();
        frames.push(Frame {
            escape: EscapeSummary::default(),
            rc_elision: false,
            declaration: false,
            read_only: read_only_params(f),
            params: modes[i].clone(),
            boundaries: vec![],
            entry_borrows: vec![],
            result,
            values,
            entry_failure: cleanup(&entry),
            blocks,
        });
    }
    for (target, boundary) in boundaries(program, &modes) {
        let frame: &mut Frame = &mut frames[target.0];
        frame.read_only.clear();
        if !frame.boundaries.contains(&boundary) {
            frame.boundaries.push(boundary);
        }
    }
    let summaries = summaries(functions, &frames);
    for (frame, summary) in frames.iter_mut().zip(summaries) {
        frame.escape = summary;
    }
    Ok(Plan { functions: frames })
}

/// Every indirect entry and the caller-side modes it is entered with.
fn boundaries(program: &Verified<'_>, modes: &[Vec<PassMode>]) -> Vec<(FnId, Vec<PassMode>)> {
    let functions = &program.program().functions;
    let mut out = vec![];
    for i in functions
        .iter()
        .flat_map(|f| &f.blocks)
        .flat_map(|b| &b.instructions)
    {
        match &i.op {
            Op::MakeDyn { methods, .. } => {
                let IrTy::Dyn(t, _) = &i.result.ty else {
                    continue;
                };
                let declarations = functions
                    .iter()
                    .enumerate()
                    .filter(|(_, f)| f.declaration.is_some_and(|(d, _)| d == *t))
                    .map(|(k, _)| k);
                for (&method, declaration) in methods.iter().zip(declarations) {
                    out.push((method, modes[declaration].clone()));
                }
            }
            Op::Closure(id, _) => {
                let boundary = modes[id.0]
                    .iter()
                    .enumerate()
                    .map(|(j, &m)| match m {
                        PassMode::Immediate => m,
                        _ if j == 0 => PassMode::Borrow,
                        _ => PassMode::Own,
                    })
                    .collect();
                out.push((*id, boundary));
            }
            _ => (),
        }
    }
    out
}

/// Closure entries use Own for every explicit heap parameter. Vtable entries
/// use the trait declaration. For each returned index the adapter borrows into
/// the implementation and releases its incoming Own on both success and failure.
/// The implicit environment/dispatch pin is outside these parameter lists.
pub fn adapter_releases(boundary: &[PassMode], implementation: &[PassMode]) -> Option<Vec<usize>> {
    if boundary.len() != implementation.len() {
        return None;
    }
    let mut releases = vec![];
    for (i, (&outer, &inner)) in boundary.iter().zip(implementation).enumerate().rev() {
        if (outer, inner) == (PassMode::Own, PassMode::Borrow) {
            releases.push(i);
        } else if outer != inner {
            return None;
        }
    }
    Some(releases)
}

#[cfg(test)]
mod contract;
