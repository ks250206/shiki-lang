use super::{PassMode, Repr};
use crate::ir::{
    core::{Callee, Exit, Op},
    *,
};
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
    pub declaration: bool,
    pub params: Vec<PassMode>,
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
}
#[derive(Debug)]
pub struct Step {
    pub result: ValueId,
    pub kind: Kind,
    pub(super) operands: Vec<ValueId>,
    pub args: Vec<Action>,
    pub failure: Vec<Action>,
}
#[derive(Clone, Copy, Debug)]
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
#[derive(Debug)]
pub struct Transfer {
    pub target: Destination,
    pub(super) operands: Vec<ValueId>,
    pub args: Vec<Action>,
    pub cleanup: Vec<Action>,
    pub(super) projected: usize,
}
#[derive(Debug, Clone, Copy)]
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
    defs: Set,
    unwind: Option<BlockId>,
    selector: Option<ValueId>,
    projected: Vec<usize>,
}

fn draft(b: &core::BasicBlock) -> Result<Draft, Unsupported> {
    let mut steps = vec![];
    let inputs: Vec<_> = b.params.iter().map(|d| d.id).collect();
    let mut defs: Set = inputs.iter().copied().collect();
    for i in &b.instructions {
        let (kind, args) = match &i.op {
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
            Op::CheckedNeg(..) => (Kind::Checked, vec![]),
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
            | Op::Push(..)
            | Op::Update { .. } => (Kind::Allocate, seq::operands(&i.op)),
        };
        defs.insert(i.result.id);
        steps.push((i.result.id, kind, args));
    }
    let edge = |e: &core::Edge| (Destination::Block(e.target), e.args.clone());
    let t = b.terminator.as_ref().expect("verified");
    let exits = match &t.kind {
        Exit::Jump(e) => vec![edge(e)],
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
        defs,
        unwind: b.unwind,
        selector: match t.kind {
            Exit::Switch { value, .. } => Some(value),
            _ => None,
        },
        projected: vec![],
    })
}

// Turn dominating heap uses into additional parallel block arguments, including
// through empty blocks and back edges. Scalars stay in Core SSA.
fn thread_owners(blocks: &mut [Draft], heap: &Set) {
    let mut live: Vec<Set> = blocks
        .iter()
        .map(|b| {
            b.steps
                .iter()
                .flat_map(|s| &s.2)
                .chain(b.selector.iter())
                .chain(b.exits.iter().flat_map(|e| &e.1))
                .filter(|v| heap.contains(v) && !b.defs.contains(v))
                .copied()
                .collect()
        })
        .collect();
    loop {
        let mut changed = false;
        for (i, b) in blocks.iter().enumerate().rev() {
            if let Some(h) = b.unwind {
                for v in live[h.0].clone() {
                    if !b.defs.contains(&v) {
                        changed |= live[i].insert(v);
                    }
                }
            }
            for (dest, _) in &b.exits {
                if let Destination::Block(id) = dest {
                    for v in live[id.0].clone() {
                        if !b.defs.contains(&v) {
                            changed |= live[i].insert(v);
                        }
                    }
                }
            }
        }
        if !changed {
            break;
        }
    }
    for (i, b) in blocks.iter_mut().enumerate() {
        b.selector = b.selector.filter(|v| heap.contains(v));
        b.inputs.retain(|v| heap.contains(v));
        b.inputs.extend(&live[i]);
        for (dest, args) in &mut b.exits {
            args.retain(|v| heap.contains(v));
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
fn block(b: Draft, mut owned: Vec<ValueId>, heap: &Set, modes: &[Vec<PassMode>]) -> Block {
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
    for &v in b
        .selector
        .iter()
        .chain(b.unwind.iter().flat_map(|_| &b.inputs))
    {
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
        steps.push(Step {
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
            let operands = args.clone();
            let args = transfer(
                &mut remaining,
                &args
                    .into_iter()
                    .map(|v| (v, PassMode::Own))
                    .collect::<Vec<_>>(),
                &Set::new(),
            );
            Transfer {
                projected: b.projected[i],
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
        steps,
        exits,
    }
}

pub fn lower(program: &Verified<'_>) -> Result<Plan, Unsupported> {
    let repr = |ty: &IrTy, span| {
        Repr::of(program, ty).ok_or(Unsupported {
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
                declaration: true,
                params: modes[i].clone(),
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
        thread_owners(&mut drafts, &heap);
        let entry: Vec<_> = f.blocks[0]
            .params
            .iter()
            .zip(&modes[i])
            .filter(|(_, m)| **m == PassMode::Own)
            .map(|(d, _)| d.id)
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
                block(b, owned, &heap, &modes)
            })
            .collect();
        frames.push(Frame {
            declaration: false,
            params: modes[i].clone(),
            result,
            values,
            entry_failure: cleanup(&entry),
            blocks,
        });
    }
    Ok(Plan { functions: frames })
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
