//! Unreachable basic-block elimination and behavior-preserving dead-value
//! elimination over Core IR (ADR 0258, ADR 0276, #476).
//!
//! Deletion rules for unused SSA instructions (ADR 0258):
//! - `Behavior::Total` (`Literal`, `Compare`, `Not`, `Field`, `IsVariant`,
//!   `Length`, `ByteLength`, `Text`, `Capture`) -> deletable when unused.
//! - `Behavior::MayTrap(TrapClass::Resource)` (`Array`,
//!   `Push`, `Concat`, `Own`, `Environment`, `Closure`, `MakeDyn`) -> deletable
//!   when unused (only `SHK-R005` resource-depth traps can vanish, reducing
//!   heap allocations).
//! - Nonempty records and variants require the field depth proof in SROA.
//! - `Behavior::MayTrap(TrapClass::Semantic)` (`CheckedAdd`, `CheckedSub`,
//!   `CheckedMul`, `CheckedDiv`, `CheckedRem`, `CheckedNeg`, `Index`, `View`,
//!   `Update`, `str.upper`, `str.lower`, pure `Call`) -> **never** deleted even
//!   when unused.
//! - `Behavior::Effectful` (`Perform`, effectful `Call`) -> **never** deleted.
//!
//! Entry block parameters (`BlockId(0)`) and implicit `SwitchCase` payload
//! parameters are never removed. Reachable blocks preserve and remap their
//! `BasicBlock::unwind` cleanup handlers; handlers owned exclusively by
//! unreachable blocks become unreachable together with their `Exit::Resume`
//! regions and are removed cleanly (ADR 0269).
use crate::ir::{
    BlockId, Program,
    core::{self, BasicBlock, Behavior, Exit, Op, TrapClass},
};

/// Whether an instruction may be deleted when its defined `ValueId` has zero
/// remaining uses, per ADR 0258's `Behavior` table.
pub fn is_deletable_when_unused(op: &Op) -> bool {
    if matches!(op, Op::Record(fs) if !fs.is_empty())
        || matches!(op, Op::Variant(_, vs) if !vs.is_empty())
    {
        return false;
    }
    matches!(
        op.behavior(),
        Behavior::Total | Behavior::MayTrap(TrapClass::Resource)
    )
}

/// Eliminate basic blocks unreachable from entry (`BlockId(0)`) across every
/// function in `program`, remapping surviving `BlockId`s and compacting
/// surviving `ValueId`s densely.
pub fn eliminate_unreachable_blocks(program: &mut Program<core::Function>) -> bool {
    let mut changed = false;
    for function in &mut program.functions {
        if eliminate_function_unreachable_blocks(function) {
            changed = true;
        }
    }
    changed
}

/// Eliminate basic blocks unreachable from `BlockId(0)` in `function`.
pub fn eliminate_function_unreachable_blocks(function: &mut core::Function) -> bool {
    if function.declaration.is_some() {
        return false;
    }
    let num_blocks = function.blocks.len();
    if num_blocks <= 1 {
        return false;
    }
    let reachable = reachable_blocks(function);
    retain_blocks(function, &reachable)
}

/// Compute basic blocks reachable from `BlockId(0)` via normal and `unwind` edges.
pub(super) fn reachable_blocks(function: &core::Function) -> Vec<bool> {
    let num_blocks = function.blocks.len();
    let mut reachable = vec![false; num_blocks];
    if num_blocks == 0 {
        return reachable;
    }
    let mut stack = vec![0usize];
    reachable[0] = true;

    while let Some(bi) = stack.pop() {
        for succ in block_successors(&function.blocks[bi]) {
            if succ.0 < num_blocks && !reachable[succ.0] {
                reachable[succ.0] = true;
                stack.push(succ.0);
            }
        }
    }
    reachable
}

/// Retain only blocks marked in `keep`, remapping surviving `BlockId`s and
/// `unwind` handlers and compacting `ValueId`s densely.
pub(super) fn retain_blocks(function: &mut core::Function, keep: &[bool]) -> bool {
    debug_assert_eq!(keep.len(), function.blocks.len());
    if keep.iter().all(|&k| k) {
        return false;
    }

    let num_blocks = function.blocks.len();
    let mut block_remap = vec![None; num_blocks];
    let mut next_block = 0usize;
    for (old_bi, &is_kept) in keep.iter().enumerate() {
        if is_kept {
            block_remap[old_bi] = Some(BlockId(next_block));
            next_block += 1;
        }
    }
    debug_assert_eq!(block_remap[0], Some(BlockId(0)));

    let old_blocks = std::mem::take(&mut function.blocks);
    let mut new_blocks = Vec::with_capacity(next_block);
    for (old_bi, mut block) in old_blocks.into_iter().enumerate() {
        if !keep[old_bi] {
            continue;
        }
        if let Some(handler) = &mut block.unwind {
            *handler =
                block_remap[handler.0].expect("retained unwind handler must have a mapped BlockId");
        }
        if let Some(term) = &mut block.terminator {
            remap_exit_targets(&mut term.kind, &block_remap);
        }
        new_blocks.push(block);
    }
    if !function.inline_paths.is_empty() {
        let mut live = keep.iter();
        function.inline_paths.retain(|_| *live.next().unwrap());
    }
    function.blocks = new_blocks;
    super::compact_function(function);
    true
}

/// Eliminate unused `Total` and `MayTrap(Resource)` instructions and unused
/// explicit parameters on non-entry basic blocks across every function in
/// `program`, compacting surviving `ValueId`s densely.
pub fn eliminate_dead_values(program: &mut Program<core::Function>) -> bool {
    let mut changed = false;
    for function in &mut program.functions {
        if eliminate_function_dead_values(function) {
            changed = true;
        }
    }
    changed
}

/// Eliminate dead values and dead non-entry block parameters in `function` to
/// a fixed point, then compact surviving `ValueId`s into `0..num_defs`.
pub fn eliminate_function_dead_values(function: &mut core::Function) -> bool {
    eliminate(function, false)
}

pub(super) fn eliminate(function: &mut core::Function, preserve_depth: bool) -> bool {
    if function.declaration.is_some() || function.blocks.is_empty() {
        return false;
    }

    let mut any_changed = false;
    loop {
        let mut iter_changed = false;

        if sweep_dead_instructions(&mut function.blocks, preserve_depth) {
            iter_changed = true;
        }
        if prune_dead_block_params(&mut function.blocks) {
            iter_changed = true;
        }

        if iter_changed {
            any_changed = true;
        } else {
            break;
        }
    }

    if any_changed {
        super::compact_function(function);
    }
    any_changed
}

fn sweep_dead_instructions(blocks: &mut [BasicBlock], preserve_depth: bool) -> bool {
    let mut use_counts = compute_use_counts(blocks);
    let mut changed = false;

    for bi in (0..blocks.len()).rev() {
        let inst_len = blocks[bi].instructions.len();
        if inst_len == 0 {
            continue;
        }
        let mut keep = vec![true; inst_len];
        let mut block_changed = false;

        for ii in (0..inst_len).rev() {
            let inst = &blocks[bi].instructions[ii];
            let res = inst.result.id.0;
            if use_counts.get(res).copied().unwrap_or(0) == 0
                && is_deletable_when_unused(&inst.op)
                && (!preserve_depth || inst.op.behavior() == Behavior::Total)
            {
                super::visit_op_values(&inst.op, |operand| {
                    if let Some(count) = use_counts.get_mut(operand.0) {
                        *count = count.saturating_sub(1);
                    }
                });
                keep[ii] = false;
                block_changed = true;
            }
        }

        if block_changed {
            let mut idx = 0usize;
            blocks[bi].instructions.retain(|_| {
                let retain = keep[idx];
                idx += 1;
                retain
            });
            changed = true;
        }
    }

    changed
}

fn prune_dead_block_params(blocks: &mut [BasicBlock]) -> bool {
    if blocks.len() <= 1 {
        return false;
    }

    let use_counts = compute_use_counts(blocks);
    let mut changed = false;

    // Never touch BlockId(0): entry parameters must match Signature.params.
    for target_bi in 1..blocks.len() {
        let old_param_len = blocks[target_bi].params.len();
        if old_param_len == 0 {
            continue;
        }

        let target_id = BlockId(target_bi);
        let Some(min_explicit_idx) = min_explicit_param_index(blocks, target_id, old_param_len)
        else {
            continue;
        };

        let drop_param: Vec<bool> = blocks[target_bi]
            .params
            .iter()
            .enumerate()
            .map(|(pi, def)| {
                if pi < min_explicit_idx {
                    return false;
                }
                let total_uses = use_counts.get(def.id.0).copied().unwrap_or(0);
                total_uses == count_self_param_uses(blocks, target_id, old_param_len, pi, def.id)
            })
            .collect();

        if !drop_param.iter().any(|&drop| drop) {
            continue;
        }

        for block in blocks.iter_mut() {
            let Some(term) = &mut block.terminator else {
                continue;
            };
            drop_incoming_edge_args(&mut term.kind, target_id, old_param_len, &drop_param);
        }

        let mut pi = 0usize;
        blocks[target_bi].params.retain(|_| {
            let retain = !drop_param[pi];
            pi += 1;
            retain
        });
        changed = true;
    }

    changed
}

/// Find the smallest parameter index on `target_id` that is passed as an
/// explicit `Edge.args` element on **every** incoming edge across `blocks`.
///
/// For `SwitchCase`, payload fields occupy `0..(old_param_len - edge.args.len())`
/// implicitly and must never be pruned. Returns `None` if any incoming edge
/// has inconsistent arity.
fn min_explicit_param_index(
    blocks: &[BasicBlock],
    target_id: BlockId,
    old_param_len: usize,
) -> Option<usize> {
    let mut min_idx = 0usize;
    for block in blocks {
        let Some(term) = &block.terminator else {
            continue;
        };
        match &term.kind {
            Exit::Jump(edge) | Exit::TailJump(edge) => {
                if edge.target == target_id && edge.args.len() != old_param_len {
                    return None;
                }
            }
            Exit::Branch { then_, else_, .. } => {
                for edge in [then_, else_] {
                    if edge.target == target_id && edge.args.len() != old_param_len {
                        return None;
                    }
                }
            }
            Exit::Switch { cases, default, .. } => {
                for case in cases {
                    if case.edge.target == target_id {
                        let implicit = old_param_len.checked_sub(case.edge.args.len())?;
                        min_idx = min_idx.max(implicit);
                    }
                }
                if let Some(edge) = default
                    && edge.target == target_id
                    && edge.args.len() != old_param_len
                {
                    return None;
                }
            }
            Exit::Return(_) | Exit::Trap { .. } | Exit::Unreachable | Exit::Resume => {}
        }
    }
    Some(min_idx)
}

/// Count how many uses of `param_val` are incoming edge arguments feeding its
/// own parameter slot `(target_id, param_idx)` (for example a loop-carried
/// parameter passed unchanged around a back-edge and unused elsewhere).
fn count_self_param_uses(
    blocks: &[BasicBlock],
    target_id: BlockId,
    old_param_len: usize,
    param_idx: usize,
    param_val: crate::ir::ValueId,
) -> usize {
    let mut self_uses = 0usize;
    let check_edge = |edge: &core::Edge, implicit: usize, acc: &mut usize| {
        if edge.target == target_id
            && let Some(arg_idx) = param_idx.checked_sub(implicit)
            && edge.args.get(arg_idx) == Some(&param_val)
        {
            *acc += 1;
        }
    };
    for block in blocks {
        let Some(term) = &block.terminator else {
            continue;
        };
        match &term.kind {
            Exit::Jump(edge) | Exit::TailJump(edge) => check_edge(edge, 0, &mut self_uses),
            Exit::Branch { then_, else_, .. } => {
                check_edge(then_, 0, &mut self_uses);
                check_edge(else_, 0, &mut self_uses);
            }
            Exit::Switch { cases, default, .. } => {
                for case in cases {
                    if case.edge.target == target_id {
                        let implicit = old_param_len - case.edge.args.len();
                        check_edge(&case.edge, implicit, &mut self_uses);
                    }
                }
                if let Some(edge) = default {
                    check_edge(edge, 0, &mut self_uses);
                }
            }
            Exit::Return(_) | Exit::Trap { .. } | Exit::Unreachable | Exit::Resume => {}
        }
    }
    self_uses
}

fn drop_incoming_edge_args(
    exit: &mut Exit,
    target_id: BlockId,
    old_param_len: usize,
    drop_param: &[bool],
) {
    let filter_args = |args: &mut Vec<crate::ir::ValueId>, implicit: usize| {
        let mut j = 0usize;
        args.retain(|_| {
            let drop = drop_param.get(implicit + j).copied().unwrap_or(false);
            j += 1;
            !drop
        });
    };

    match exit {
        Exit::Jump(edge) | Exit::TailJump(edge) => {
            if edge.target == target_id {
                filter_args(&mut edge.args, 0);
            }
        }
        Exit::Branch { then_, else_, .. } => {
            if then_.target == target_id {
                filter_args(&mut then_.args, 0);
            }
            if else_.target == target_id {
                filter_args(&mut else_.args, 0);
            }
        }
        Exit::Switch { cases, default, .. } => {
            for case in cases {
                if case.edge.target == target_id {
                    let implicit = old_param_len - case.edge.args.len();
                    filter_args(&mut case.edge.args, implicit);
                }
            }
            if let Some(edge) = default
                && edge.target == target_id
            {
                filter_args(&mut edge.args, 0);
            }
        }
        Exit::Return(_) | Exit::Trap { .. } | Exit::Unreachable | Exit::Resume => {}
    }
}

pub(super) fn compute_use_counts(blocks: &[BasicBlock]) -> Vec<usize> {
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
    let mut counts = vec![0usize; max_slot];
    let mut bump = |v: crate::ir::ValueId| {
        if v.0 >= counts.len() {
            counts.resize(v.0 + 1, 0);
        }
        counts[v.0] += 1;
    };

    for block in blocks {
        for inst in &block.instructions {
            super::visit_op_values(&inst.op, &mut bump);
        }
        if let Some(term) = &block.terminator {
            super::visit_exit_values(&term.kind, &mut bump);
        }
    }
    counts
}

pub(super) fn block_successors(block: &BasicBlock) -> Vec<BlockId> {
    let mut out = match block.terminator.as_ref().map(|t| &t.kind) {
        Some(Exit::Jump(edge) | Exit::TailJump(edge)) => vec![edge.target],
        Some(Exit::Branch { then_, else_, .. }) => vec![then_.target, else_.target],
        Some(Exit::Switch { cases, default, .. }) => cases
            .iter()
            .map(|c| c.edge.target)
            .chain(default.iter().map(|e| e.target))
            .collect(),
        _ => Vec::new(),
    };
    out.extend(block.unwind);
    out
}

pub(super) fn remap_exit_targets(exit: &mut Exit, block_remap: &[Option<BlockId>]) {
    let map_target = |target: &mut BlockId| {
        *target = block_remap[target.0].expect("reachable successor must have a mapped BlockId");
    };
    match exit {
        Exit::Jump(edge) | Exit::TailJump(edge) => map_target(&mut edge.target),
        Exit::Branch { then_, else_, .. } => {
            map_target(&mut then_.target);
            map_target(&mut else_.target);
        }
        Exit::Switch { cases, default, .. } => {
            for case in cases {
                map_target(&mut case.edge.target);
            }
            if let Some(edge) = default {
                map_target(&mut edge.target);
            }
        }
        Exit::Return(_) | Exit::Trap { .. } | Exit::Unreachable | Exit::Resume => {}
    }
}
