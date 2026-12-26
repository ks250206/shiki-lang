//! Induction over normalized block inputs, independent of call depth and paths.
use super::*;
use crate::ir::ValueId;
use std::collections::{HashMap, HashSet};

type Check = Result<(), &'static str>;
type Types = HashMap<usize, Repr>;

#[derive(Default, Clone)]
struct Slots {
    owned: HashSet<usize>,
    borrowed: HashSet<usize>,
}

impl Slots {
    fn drops(&self, actions: &[Action]) -> Check {
        if actions.len() != self.owned.len() {
            return Err("cleanup count");
        }
        let mut seen = HashSet::new();
        for &action in actions {
            let Action::Release(v) = action else {
                return Err("expected release");
            };
            if !self.owned.contains(&v.0) || !seen.insert(v.0) {
                return Err("invalid or duplicate release");
            }
        }
        Ok(())
    }

    fn transfer(&mut self, operands: &[ValueId], actions: &[Action], modes: &[PassMode]) -> Check {
        if operands.len() != actions.len() || operands.len() != modes.len() {
            return Err("transfer arity");
        }
        for ((&v, &action), &mode) in operands.iter().zip(actions).zip(modes) {
            if !self.owned.contains(&v.0) && !self.borrowed.contains(&v.0) {
                return Err("missing or moved operand");
            }
            match mode {
                PassMode::Borrow if action == Action::Borrow(v) => (),
                PassMode::Own if action == Action::Retain(v) => (),
                PassMode::Own if action == Action::Move(v) && self.owned.remove(&v.0) => (),
                _ => return Err("operand or ownership mismatch"),
            }
        }
        // A move before a borrow fails above. Also reject a move after a borrow.
        for &action in actions {
            if let Action::Borrow(v) = action
                && !self.owned.contains(&v.0)
                && !self.borrowed.contains(&v.0)
            {
                return Err("moved pinned operand");
            }
        }
        Ok(())
    }
}

fn heap(types: &Types, v: ValueId) -> Result<bool, &'static str> {
    Ok(types.get(&v.0).ok_or("unknown value")?.mode(false) == PassMode::Own)
}

/// Independently reconstruct last uses from the plan operands. In particular,
/// a forged Borrow + matching reason must not extend a final Move. A failed
/// poll or call still reads the original handler inputs before any staging.
fn verify_pins(
    plan: &Plan,
    block: &Block,
    handler: &[ValueId],
    signatures: &[Vec<PassMode>],
) -> Check {
    use CallReason::*;
    let mut later: HashSet<_> = block
        .exits
        .iter()
        .flat_map(|e| &e.operands)
        .chain(&block.selector)
        .chain(handler)
        .copied()
        .collect();
    for s in block.steps.iter().rev() {
        if s.last_projection
            && (!matches!(s.kind, Kind::Project { checked: false })
                || !matches!(&s.operands[..], [v] if !later.contains(v)))
        {
            return Err("premature projection release");
        }
        if let Kind::Call(id) = s.kind {
            let target = plan.functions.get(id.0).ok_or("unknown callee")?;
            let modes = &signatures[id.0];
            if s.call_reasons.len() != modes.len() || s.operands.len() != modes.len() {
                return Err("call reason arity");
            }
            let mut seen = HashSet::new();
            let repeated: HashSet<_> = s
                .operands
                .iter()
                .filter(|v| !seen.insert(**v))
                .copied()
                .collect();
            for (k, (&v, &mode)) in s.operands.iter().zip(modes).enumerate() {
                let reason = if repeated.contains(&v) {
                    Duplicate
                } else if mode == PassMode::Borrow {
                    DeclaredBorrow
                } else if !later.contains(&v) && s.args.get(k) == Some(&Action::Move(v)) {
                    LastUse
                } else if target.rc_elision
                    && target
                        .blocks
                        .first()
                        .and_then(|b| b.inputs.get(k))
                        .is_some_and(|p| target.read_only.contains(p))
                {
                    // A local parameter can itself be a caller pin. Such a
                    // slot has no release in the (independently checked)
                    // failure list and never had a movable reference.
                    if !later.contains(&v) && s.failure.contains(&Action::Release(v)) {
                        return Err("unpinned read");
                    }
                    if handler.contains(&v) {
                        UnwindPinnedRead
                    } else {
                        PinnedRead
                    }
                } else {
                    RequiresOwner
                };
                if s.call_reasons[k] != reason {
                    return Err("call reason mismatch");
                }
            }
        }
        later.extend(&s.operands);
    }
    Ok(())
}

/// Check once per block, in expected linear time in plan size (including
/// explicit failure lists). Calls check the target signature and pin contract. The
/// verified Core operand IDs are kept separately from the proposed actions.
pub fn verify_plan(plan: &Plan) -> Check {
    use PassMode::{Borrow, Immediate, Own};
    let signatures: Vec<Vec<_>> = plan
        .functions
        .iter()
        .map(|f| {
            f.params
                .iter()
                .copied()
                .filter(|m| *m != Immediate)
                .collect()
        })
        .collect();
    for (index, frame) in plan.functions.iter().enumerate() {
        if frame.declaration {
            if !frame.blocks.is_empty()
                || !frame.values.is_empty()
                || !frame.entry_failure.is_empty()
                || frame.result == Borrow
            {
                return Err("declaration frame");
            }
            continue;
        }
        let types: Types = frame.values.iter().map(|(v, r)| (v.0, *r)).collect();
        let entry = frame.blocks.first().ok_or("missing entry")?;
        if entry.inputs.len() != signatures[index].len() || frame.result == Borrow {
            return Err("frame signature");
        }
        for boundary in &frame.boundaries {
            // Either mode may differ from the callee's: the frame retains or
            // takes the incoming reference unless it is an entry borrow, and
            // releases every non-borrowed slot at exit. A scalar receiver is
            // unboxed from the dyn pair, so even Immediate may differ.
            if boundary.len() != frame.params.len() {
                return Err("indirect boundary");
            }
        }
        // Entry borrows hold no reference of their own: only a caller Borrow
        // pin keeps them alive. They must never be moved (the entry block
        // treats them as borrowed slots), never reach another block, and never
        // be entered with an Own transfer from any indirect boundary.
        let heap_params: Vec<usize> = (0..frame.params.len())
            .filter(|&j| frame.params[j] != Immediate)
            .collect();
        let mut borrows = HashSet::new();
        for v in &frame.entry_borrows {
            let k = entry
                .inputs
                .iter()
                .position(|w| w == v)
                .ok_or("entry borrow is not a parameter")?;
            let j = heap_params[k];
            if frame.params[j] != Borrow
                || !borrows.insert(v.0)
                || frame.blocks[1..].iter().any(|b| b.inputs.contains(v))
                || frame.boundaries.iter().any(|b| b[j] != Borrow)
            {
                return Err("unsound entry borrow");
            }
        }
        // A conditional Own slot may contain a pin. The only permitted
        // "move" of such a slot is the logical transfer to itself in the
        // implicit live-in suffix. No scratch copy or ownership change occurs.
        for v in &frame.read_only {
            if !frame.boundaries.is_empty()
                || !entry
                    .inputs
                    .iter()
                    .zip(&signatures[index])
                    .any(|(w, m)| w == v && *m == Own)
            {
                return Err("invalid read-only parameter");
            }
        }
        for (i, b) in frame.blocks.iter().enumerate() {
            let handler = match b.unwind {
                Some(h) => frame
                    .blocks
                    .get(h.0)
                    .ok_or("unknown handler")?
                    .inputs
                    .as_slice(),
                None => &[],
            };
            if frame.rc_elision {
                verify_pins(plan, b, handler, &signatures)?;
            }
            let mut slots = Slots::default();
            for (j, &v) in b.inputs.iter().enumerate() {
                if !heap(&types, v)? || slots.owned.contains(&v.0) || slots.borrowed.contains(&v.0)
                {
                    return Err("invalid block input");
                }
                if i == 0 && signatures[index][j] == Borrow {
                    slots.borrowed.insert(v.0);
                } else {
                    slots.owned.insert(v.0);
                }
            }
            if i == 0 {
                slots.drops(&frame.entry_failure)?;
            }
            for s in &b.steps {
                let owns = heap(&types, s.result)?;
                if s.operands.iter().any(|v| frame.read_only.contains(v))
                    // Checked projections either retain their own result or
                    // have a separate local proof covering every use.
                    && !matches!(s.kind, Kind::Project { checked: true })
                    && (owns || s.kind != Kind::Read)
                {
                    return Err("escaping read-only parameter");
                }
                let mut modes = vec![];
                match s.kind {
                    Kind::Call(id) | Kind::Dyn(id) => {
                        let target = plan.functions.get(id.0).ok_or("unknown callee")?;
                        if matches!(s.kind, Kind::Dyn(_)) != target.declaration {
                            return Err("callee declaration mismatch");
                        }
                        if owns != (target.result == Own) {
                            return Err("call result");
                        }
                        if matches!(s.kind, Kind::Dyn(_)) {
                            if s.operands.len() < 2
                                || s.operands[0] != s.operands[1]
                                || types.get(&s.operands[0].0) != Some(&Repr::Dyn)
                            {
                                return Err("dispatch pin");
                            }
                            modes.push(Borrow);
                        }
                        modes.extend_from_slice(&signatures[id.0]);
                        if frame.rc_elision && matches!(s.kind, Kind::Call(_)) {
                            for (mode, reason) in modes.iter_mut().zip(&s.call_reasons) {
                                if matches!(
                                    reason,
                                    CallReason::PinnedRead | CallReason::UnwindPinnedRead
                                ) {
                                    *mode = Borrow;
                                }
                            }
                        }
                    }
                    Kind::Closure => {
                        if s.operands.first().and_then(|v| types.get(&v.0)) != Some(&Repr::Closure)
                        {
                            return Err("closure pin");
                        }
                        modes.push(Borrow);
                        modes.resize(s.operands.len(), Own);
                    }
                    Kind::Project { .. } => modes.push(Borrow),
                    Kind::Read => modes.resize(s.operands.len(), Borrow),
                    Kind::Allocate => modes.resize(s.operands.len(), Own),
                    Kind::Total | Kind::Checked => (),
                }
                let call = matches!(s.kind, Kind::Call(_) | Kind::Closure | Kind::Dyn(_));
                if !call {
                    match s.kind {
                        Kind::Total | Kind::Project { checked: false } if !s.failure.is_empty() => {
                            return Err("infallible cleanup");
                        }
                        Kind::Total | Kind::Project { checked: false } => (),
                        _ => slots.drops(&s.failure)?,
                    }
                }
                slots.transfer(&s.operands, &s.args, &modes)?;
                if call {
                    slots.drops(&s.failure)?;
                }
                if owns && (slots.borrowed.contains(&s.result.0) || !slots.owned.insert(s.result.0))
                {
                    return Err("duplicate result");
                }
            }
            for v in handler {
                if !b.inputs.contains(v)
                    || !(slots.owned.contains(&v.0) || slots.borrowed.contains(&v.0))
                {
                    return Err("missing unwind owner");
                }
            }
            if let Some(v) = b.selector
                && !slots.owned.contains(&v.0)
                && !slots.borrowed.contains(&v.0)
            {
                return Err("missing selector");
            }
            if b.exits.is_empty() {
                return Err("terminator");
            }
            for e in &b.exits {
                if e.explicit > e.operands.len()
                    || e.operands[..e.explicit]
                        .iter()
                        .any(|v| frame.read_only.contains(v))
                {
                    return Err("invalid staged operand");
                }
                let count = match e.target {
                    Destination::Block(id) => {
                        if id.0 == 0 {
                            return Err("edge into entry");
                        }
                        let dest = frame.blocks.get(id.0).ok_or("unknown block")?;
                        let inputs = dest.inputs.get(e.projected..).ok_or("payload arity")?;
                        if inputs.get(e.explicit..) != Some(&e.operands[e.explicit..])
                            || e.operands
                                .iter()
                                .enumerate()
                                .skip(e.explicit)
                                .any(|(i, &v)| {
                                    frame.read_only.contains(&v)
                                        && e.args.get(i) != Some(&Action::Move(v))
                                })
                        {
                            return Err("changed implicit slot");
                        }
                        for (v, w) in e.operands.iter().zip(inputs) {
                            if types.get(&v.0) != types.get(&w.0) {
                                return Err("edge representation");
                            }
                        }
                        inputs.len()
                    }
                    _ if e.projected != 0 || e.explicit != e.operands.len() => {
                        return Err("exit staging");
                    }
                    Destination::Return => usize::from(frame.result == Own),
                    Destination::Trap => 0,
                };
                if count != e.operands.len() {
                    return Err("edge arity");
                }
                // The edge mask is keyed by source slot. Even a Retain
                // followed by a Move would mark *both* occurrences as moves.
                let mut seen = HashSet::new();
                for &action in &e.args {
                    match action {
                        Action::Retain(v) => {
                            seen.insert(v);
                        }
                        Action::Move(v) if !seen.insert(v) => return Err("repeated edge move"),
                        _ => (),
                    }
                }
                let mut edge = slots.clone();
                edge.transfer(&e.operands, &e.args, &vec![Own; count])?;
                edge.drops(&e.cleanup)?;
            }
        }
        reuse::verify_tokens(frame)?;
    }
    Ok(())
}

/// Certify both ownership/transfer invariants ([`verify_plan`]) and
/// `Option`/`Result` representation invariants for `option_repr` (ADR 0285).
pub fn verify_repr_plan(program: &Verified<'_>, plan: &Plan, option_repr: bool) -> Check {
    verify_plan(plan)?;
    let adts = &program.program().adts;
    let funcs = &program.program().functions;
    if plan.functions.len() != funcs.len() {
        return Err("function count");
    }
    reuse::verify_shapes(program, plan)?;
    moves::verify_moves(program, plan)?;
    for ((frame, func), summary) in plan
        .functions
        .iter()
        .zip(funcs)
        .zip(plan::summaries(funcs, &plan.functions))
    {
        if frame.escape != summary {
            return Err("direct pin contract");
        }
        if frame.declaration {
            continue;
        }
        if !frame.read_only.is_empty() && !frame.read_only.is_subset(&plan::read_only_params(func))
        {
            return Err("read-only Core contract");
        }
        for block in &func.blocks {
            for def in block
                .params
                .iter()
                .chain(block.instructions.iter().map(|i| &i.result))
            {
                let Some(&repr) = frame.values.get(&def.id) else {
                    return Err("missing value representation");
                };
                if Repr::of_with(program, &def.ty, option_repr) != Some(repr) {
                    return Err("value representation mismatch");
                }
                if !option_repr && repr.is_unboxed_option_or_result() {
                    return Err("unboxed representation when option-repr is disabled");
                }
                match repr {
                    Repr::NicheOption => {
                        let IrTy::Adt(id, args) = &def.ty else {
                            return Err("niche option on non-adt");
                        };
                        let Some(adt) = adts.get(id.0) else {
                            return Err("unknown adt");
                        };
                        if !is_builtin_option_adt(adt)
                            || args.len() != 1
                            || !is_non_null_heap_payload(program, &args[0])
                            || repr.mode(false) != PassMode::Own
                        {
                            return Err("invalid niche option payload");
                        }
                    }
                    Repr::InlineOption(_) => {
                        let IrTy::Adt(id, args) = &def.ty else {
                            return Err("inline option on non-adt");
                        };
                        let Some(adt) = adts.get(id.0) else {
                            return Err("unknown adt");
                        };
                        if !is_builtin_option_adt(adt)
                            || args.len() != 1
                            || !matches!(args[0], IrTy::Unit | IrTy::Bool | IrTy::Int)
                            || repr.mode(false) != PassMode::Immediate
                        {
                            return Err("invalid inline option payload");
                        }
                    }
                    Repr::InlineResult(_) => {
                        let IrTy::Adt(id, args) = &def.ty else {
                            return Err("inline result on non-adt");
                        };
                        let Some(adt) = adts.get(id.0) else {
                            return Err("unknown adt");
                        };
                        if !is_builtin_result_adt(adt)
                            || args.len() != 2
                            || !matches!(args[0], IrTy::Unit | IrTy::Bool | IrTy::Int)
                            || !matches!(args[1], IrTy::Unit | IrTy::Bool | IrTy::Int)
                            || repr.mode(false) != PassMode::Immediate
                        {
                            return Err("invalid inline result payload");
                        }
                    }
                    Repr::UnboxedResult => {
                        let IrTy::Adt(id, args) = &def.ty else {
                            return Err("unboxed result on non-adt");
                        };
                        let Some(adt) = adts.get(id.0) else {
                            return Err("unknown adt");
                        };
                        let ok_valid = matches!(args[0], IrTy::Unit | IrTy::Bool | IrTy::Int)
                            || is_non_null_heap_payload(program, &args[0]);
                        let err_valid = matches!(args[1], IrTy::Unit | IrTy::Bool | IrTy::Int)
                            || is_non_null_heap_payload(program, &args[1]);
                        if !is_builtin_result_adt(adt)
                            || args.len() != 2
                            || !ok_valid
                            || !err_valid
                            || repr.mode(false) != PassMode::Own
                        {
                            return Err("invalid unboxed result payload");
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    Ok(())
}
