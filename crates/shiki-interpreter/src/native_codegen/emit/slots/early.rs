//! Owners which die before their block ends (Issue #580).
//!
//! A dead owner normally keeps its Slot until the block ends. That would make
//! a later write copy an array which it still shares. So the runtime releases
//! a record after its last field, which inline reads do not, and an array is
//! dropped after its last read. [`Facts`] plans the Slots of a frame from the
//! same decision that the emitter follows (#609).
use super::*;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Early {
    /// Release the record of this field read in the runtime. A scalar result
    /// then arrives in memory too. A record which becomes a reuse token
    /// already drops its children here (#617).
    pub record: bool,
    /// Arrays to drop once the instruction succeeded.
    pub arrays: Vec<ValueId>,
}

/// Whether a call after `at` takes an array read from the record that the
/// projection at `at` reads. A callee may write an array it receives.
fn passes_array(block: &[Instruction], at: usize) -> bool {
    let (Op::Field(record, _) | Op::Capture(record, _)) = block[at].op else {
        return false;
    };
    block[..=at].iter().any(|i| {
        matches!(i.op, Op::Field(r, _) | Op::Capture(r, _) if r == record)
            && matches!(i.result.ty, IrTy::Array(_))
            && block[at + 1..]
                .iter()
                .any(|c| matches!(&c.op, Op::Call { args, .. } if args.contains(&i.result.id)))
    })
}

/// One entry per instruction, or nothing without RC elision.
pub(super) fn plan(f: &Function, plan: &abi::Frame) -> Vec<Vec<Early>> {
    if !plan.rc_elision {
        return vec![];
    }
    let types: BTreeMap<_, _> = f
        .blocks
        .iter()
        .flat_map(|b| {
            b.params
                .iter()
                .chain(b.instructions.iter().map(|i| &i.result))
        })
        .map(|d| (d.id, &d.ty))
        .collect();
    let block = |(block, bp): (&ir::core::BasicBlock, &abi::Block)| {
        // Array writes, as (position, type of the array).
        let writes: Vec<_> = block
            .instructions
            .iter()
            .enumerate()
            .filter(|(_, i)| match i.op {
                Op::Update { .. } | Op::Push(..) => true,
                Op::Own(_) => matches!(i.result.ty, IrTy::Array(_)),
                _ => false,
            })
            .map(|(at, i)| (at, &i.result.ty))
            .collect();
        // A lookup such as cache.nodes[n].value may precede a call
        // consuming cache in this block. Release the dead field projection
        // before the call, even without a syntactic Update in the caller.
        let mut projections = BTreeMap::new();
        let mut passed = BTreeMap::new();
        for (at, i) in block.instructions.iter().enumerate() {
            match &i.op {
                Op::Field(parent, _) if matches!(i.result.ty, IrTy::Array(_)) => {
                    projections.insert(i.result.id, *parent);
                }
                Op::Call { args, .. } => {
                    for &v in args {
                        passed.insert(v, at);
                    }
                }
                _ => {}
            }
        }
        let steps = bp.steps.iter().enumerate();
        steps
            .map(|(at, step)| Early {
                record: step.last_projection
                    && step.acquire.is_none()
                    && (writes.last().is_some_and(|w| w.0 > at)
                        || passes_array(&block.instructions, at)),
                arrays: step
                    .last_borrows
                    .iter()
                    .copied()
                    .filter(|v| {
                        plan.values[v].mode(false) == abi::PassMode::Own
                            && (writes
                                .iter()
                                .any(|w| w.0 > at && Some(w.1) == types.get(v).copied())
                                || projections
                                    .get(v)
                                    .and_then(|parent| passed.get(parent))
                                    .is_some_and(|&call| call > at))
                    })
                    .collect(),
            })
            .collect()
    };
    f.blocks.iter().zip(&plan.blocks).map(block).collect()
}

/// [`scalar::inlined`], unless the runtime has to release the record.
pub(super) fn inlined(
    i: &Instruction,
    plan: &abi::Frame,
    regs: &BTreeMap<ValueId, scalar::Register>,
    early: Option<&Early>,
) -> bool {
    !early.is_some_and(|e| e.record) && scalar::inlined(i, plan, regs)
}
