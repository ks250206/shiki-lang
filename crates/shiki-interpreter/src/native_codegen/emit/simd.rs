//! Verified recognition and Cranelift `I64X2` vectorization candidate for
//! checked integer sequence (`Array[Int]` / `Slice[Int]`) sum reduction loops
//! (ADR 0285, #481).
//!
//! Shiki `Int` addition traps on signed 64-bit overflow (`SHK-R001`) at the
//! exact `CheckedAdd` span and first failing element index. Because signed
//! overflow is non-associative across intermediate sums (for example
//! `[Int.MAX, 1, -1, 0]` must trap at index `1`, whereas
//! `[Int.MAX, -Int.MAX, Int.MAX, -Int.MAX]` must succeed with `0`), each
//! 2-lane `I64X2` step computes exact sequential prefix sums `[s0, s1]` in
//! 128-bit vector registers and evaluates the two's-complement signed overflow
//! predicate `((lhs ^ sum) & (rhs ^ sum)) < 0` across both lanes simultaneously
//! via `vhigh_bits`. On any lane overflow, exact `(fail_i, fail_acc)` state is
//! materialized back to the slot frame and delegated to the scalar loop header
//! so diagnostics, UTF-8 spans, backtraces, and `defer`/`errdefer` cleanups
//! match scalar execution identically.
use crate::{
    ir::{
        IrTy, Literal, ValueId,
        core::{Compare, Exit, Function, Instruction, Op},
        seq,
    },
    native_abi as abi,
};
use std::collections::{BTreeMap, BTreeSet};

/// A certified `Array[Int]` / `Slice[Int]` checked-addition reduction loop
/// rooted at `header`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct SimdSumLoop {
    pub header: usize,
    pub cond_block: usize,
    pub first_body: usize,
    pub seq_id: ValueId,
    pub param_i: ValueId,
    pub param_acc: ValueId,
    pub loop_blocks: BTreeSet<usize>,
}

/// Discover and verify all eligible `Array[Int]` / `Slice[Int]` sum-reduction
/// loops in `f`, keyed by header block index.
pub(super) fn analyze_and_verify(
    f: &Function,
    plan: &abi::Frame,
) -> Result<BTreeMap<usize, SimdSumLoop>, &'static str> {
    let mut def_block = BTreeMap::<ValueId, usize>::new();
    let mut def_ty = BTreeMap::<ValueId, IrTy>::new();
    let mut int_one_defs = BTreeSet::<ValueId>::new();
    let mut length_of = BTreeMap::<ValueId, ValueId>::new();

    for (bi, block) in f.blocks.iter().enumerate() {
        for p in &block.params {
            def_block.insert(p.id, bi);
            def_ty.insert(p.id, p.ty.clone());
        }
        for inst in &block.instructions {
            def_block.insert(inst.result.id, bi);
            def_ty.insert(inst.result.id, inst.result.ty.clone());
            match &inst.op {
                Op::Literal(Literal::Int(1)) => {
                    int_one_defs.insert(inst.result.id);
                }
                Op::Length(src) => {
                    length_of.insert(inst.result.id, *src);
                }
                _ => {}
            }
        }
    }

    let mut preds = vec![Vec::<usize>::new(); f.blocks.len()];
    for (bi, block) in f.blocks.iter().enumerate() {
        if let Some(term) = &block.terminator {
            for succ in terminator_targets(&term.kind) {
                if succ < preds.len() {
                    preds[succ].push(bi);
                }
            }
        }
    }

    let mut found = BTreeMap::new();
    for header in 1..f.blocks.len() {
        if let Some(cand) = match_header(
            f,
            plan,
            header,
            &def_block,
            &def_ty,
            &int_one_defs,
            &length_of,
            &preds,
        ) {
            verify_candidate(f, plan, &cand, &def_block, &def_ty, &preds)?;
            found.insert(cand.cond_block, cand);
        }
    }
    Ok(found)
}

#[allow(clippy::too_many_arguments)]
fn match_header(
    f: &Function,
    plan: &abi::Frame,
    header: usize,
    def_block: &BTreeMap<ValueId, usize>,
    def_ty: &BTreeMap<ValueId, IrTy>,
    int_one_defs: &BTreeSet<ValueId>,
    length_of: &BTreeMap<ValueId, ValueId>,
    preds: &[Vec<usize>],
) -> Option<SimdSumLoop> {
    let hb = &f.blocks[header];
    if hb.params.len() != 2 || hb.params[0].ty != IrTy::Int || hb.params[1].ty != IrTy::Int {
        return None;
    }

    // When multiple mutable loop variables are snapshotted by an enclosing
    // `defer`/`errdefer`, `at_header` splits `header` (`params = [i, acc]`,
    // empty instructions) via an unconditional `Jump` into `cond_block`.
    let cond_block = if hb.instructions.is_empty()
        && let Some(t) = &hb.terminator
        && let Exit::Jump(e) = &t.kind
        && e.args.is_empty()
        && e.target.0 != 0
        && e.target.0 != header
        && preds[e.target.0] == [header]
        && f.blocks[e.target.0].params.is_empty()
    {
        e.target.0
    } else {
        header
    };
    let cb_head = &f.blocks[cond_block];

    let term = cb_head.terminator.as_ref()?;
    let Exit::Branch {
        condition,
        then_,
        else_,
    } = &term.kind
    else {
        return None;
    };
    if !then_.args.is_empty() {
        return None;
    }
    let body = then_.target.0;
    if body == header
        || body == cond_block
        || body == 0
        || else_.target.0 == header
        || else_.target.0 == cond_block
        || else_.target.0 == body
    {
        return None;
    }

    // Condition block instructions must only compute `[Length(seq)?, Compare(Lt, param_i, len)]`.
    let (cmp_lhs, cmp_rhs) = match cb_head.instructions.as_slice() {
        [cmp_inst] => {
            if cmp_inst.result.id != *condition {
                return None;
            }
            let Op::Compare(Compare::Lt, lhs, rhs) = cmp_inst.op else {
                return None;
            };
            (lhs, rhs)
        }
        [len_inst, cmp_inst] => {
            if cmp_inst.result.id != *condition {
                return None;
            }
            let Op::Length(_) = len_inst.op else {
                return None;
            };
            let Op::Compare(Compare::Lt, lhs, rhs) = cmp_inst.op else {
                return None;
            };
            if rhs != len_inst.result.id {
                return None;
            }
            (lhs, rhs)
        }
        _ => return None,
    };

    // Determine which header param is `i` and which is `acc`.
    let (i_pos, acc_pos) = if cmp_lhs == hb.params[0].id {
        (0, 1)
    } else if cmp_lhs == hb.params[1].id {
        (1, 0)
    } else {
        return None;
    };
    let param_i = hb.params[i_pos].id;
    let param_acc = hb.params[acc_pos].id;

    let &seq_id = length_of.get(&cmp_rhs)?;
    let seq_ty = def_ty.get(&seq_id)?;
    let is_int_seq = matches!(
        seq_ty,
        IrTy::Array(elem) | IrTy::Slice(elem) if **elem == IrTy::Int
    );
    if !is_int_seq {
        return None;
    }

    // Follow linear single-predecessor `Jump` chain `body -> ... -> header` (up to 4 blocks)
    // to support `while`, `for ..<` latches, and `defer`/`errdefer` `protect` splits.
    let mut chain = Vec::new();
    let mut cur = body;
    let backedge_args = loop {
        if chain.len() >= 4
            || cur == 0
            || cur == header
            || cur == cond_block
            || cur == else_.target.0
        {
            return None;
        }
        if chain.contains(&cur) {
            return None;
        }
        let prev = chain.last().copied().unwrap_or(cond_block);
        if preds[cur] != [prev] {
            return None;
        }
        chain.push(cur);
        let cb = &f.blocks[cur];
        let Exit::Jump(next) = &cb.terminator.as_ref()?.kind else {
            return None;
        };
        if next.target.0 == header {
            break next.args.clone();
        }
        cur = next.target.0;
    };

    let mut loop_blocks = BTreeSet::from([header, cond_block]);
    for &b in &chain {
        loop_blocks.insert(b);
    }

    // Collect instructions across the body chain, remapping any single-Int latch parameter
    // (such as `for i in 0..<n`'s carried accumulator latch param) to its incoming Jump arg.
    let mut param_alias = BTreeMap::<ValueId, ValueId>::new();
    let mut flat_insts = Vec::<&Instruction>::new();
    for (idx, &bi) in chain.iter().enumerate() {
        let cb = &f.blocks[bi];
        if idx == 0 {
            if !cb.params.is_empty() {
                return None;
            }
        } else {
            let prev_b = &f.blocks[chain[idx - 1]];
            let Exit::Jump(prev_edge) = &prev_b.terminator.as_ref()?.kind else {
                return None;
            };
            if cb.params.len() != prev_edge.args.len() || cb.params.len() > 1 {
                return None;
            }
            for (p, &arg) in cb.params.iter().zip(&prev_edge.args) {
                if p.ty != IrTy::Int {
                    return None;
                }
                let resolved = param_alias.get(&arg).copied().unwrap_or(arg);
                param_alias.insert(p.id, resolved);
            }
        }
        flat_insts.extend(cb.instructions.iter());
    }

    let resolve = |v: ValueId| param_alias.get(&v).copied().unwrap_or(v);
    let (next_i, new_acc) = match_chain_instructions(
        &flat_insts,
        seq_id,
        param_i,
        param_acc,
        int_one_defs,
        &resolve,
    )?;

    if backedge_args.len() != 2
        || resolve(backedge_args[i_pos]) != next_i
        || resolve(backedge_args[acc_pos]) != new_acc
    {
        return None;
    }

    finalize_candidate(
        f,
        plan,
        header,
        cond_block,
        body,
        seq_id,
        cmp_rhs,
        param_i,
        param_acc,
        loop_blocks,
        def_block,
        preds,
    )
}

fn match_chain_instructions(
    insts: &[&Instruction],
    seq_id: ValueId,
    param_i: ValueId,
    param_acc: ValueId,
    int_one_defs: &BTreeSet<ValueId>,
    resolve: &impl Fn(ValueId) -> ValueId,
) -> Option<(ValueId, ValueId)> {
    let mut local_ones = BTreeSet::new();
    let is_one = |v: ValueId, ones: &BTreeSet<ValueId>| {
        let rv = resolve(v);
        int_one_defs.contains(&rv) || ones.contains(&rv)
    };
    let mut elem_id = None;
    let mut new_acc = None;
    let mut next_i = None;

    for inst in insts {
        match inst.op {
            Op::Literal(Literal::Unit) => continue,
            Op::Literal(Literal::Int(1)) => {
                local_ones.insert(inst.result.id);
            }
            Op::Index(s, idx)
                if inst.result.ty == IrTy::Int
                    && elem_id.is_none()
                    && resolve(s) == seq_id
                    && resolve(idx) == param_i =>
            {
                if next_i.is_some() {
                    return None;
                }
                elem_id = Some(inst.result.id);
            }
            Op::CheckedAdd(a, b)
                if inst.result.ty == IrTy::Int
                    && new_acc.is_none()
                    && elem_id.is_some_and(|e| {
                        let (ra, rb) = (resolve(a), resolve(b));
                        (ra == param_acc && rb == e) || (ra == e && rb == param_acc)
                    }) =>
            {
                new_acc = Some(inst.result.id);
            }
            Op::CheckedAdd(a, b)
                if inst.result.ty == IrTy::Int
                    && next_i.is_none()
                    && new_acc.is_some()
                    && ((resolve(a) == param_i && is_one(b, &local_ones))
                        || (resolve(b) == param_i && is_one(a, &local_ones))) =>
            {
                next_i = Some(inst.result.id);
            }
            _ => return None,
        }
    }

    Some((next_i?, new_acc?))
}

#[allow(clippy::too_many_arguments)]
fn finalize_candidate(
    f: &Function,
    plan: &abi::Frame,
    header: usize,
    cond_block: usize,
    first_body: usize,
    seq_id: ValueId,
    len_id: ValueId,
    param_i: ValueId,
    param_acc: ValueId,
    loop_blocks: BTreeSet<usize>,
    def_block: &BTreeMap<ValueId, usize>,
    preds: &[Vec<usize>],
) -> Option<SimdSumLoop> {
    let entry_unwind = f.blocks[first_body].unwind;
    if let Some(cu) = f.blocks[cond_block].unwind
        && Some(cu) != entry_unwind
    {
        return None;
    }
    // `seq_id` must be loop-invariant (defined strictly outside `loop_blocks`).
    let &seq_def = def_block.get(&seq_id)?;
    if loop_blocks.contains(&seq_def) {
        return None;
    }
    // If `len_id` is defined outside `cond_block`, it must also be outside `loop_blocks`.
    let &len_def = def_block.get(&len_id)?;
    if len_def != cond_block && loop_blocks.contains(&len_def) {
        return None;
    }
    // `header` must have exactly 1 internal backedge predecessor.
    let internal_preds = preds[header]
        .iter()
        .filter(|p| loop_blocks.contains(p))
        .count();
    if internal_preds != 1 {
        return None;
    }
    // All internal blocks must preserve exact same live heap ownership set as `header`.
    let header_inputs = &plan.blocks[header].inputs;
    for &b in &loop_blocks {
        // The vector fast path skips body edges, including logical calls.
        if f.inline_path(b) != f.inline_path(header) || &plan.blocks[b].inputs != header_inputs {
            return None;
        }
        for inst in &f.blocks[b].instructions {
            if plan.values[&inst.result.id].mode(false) == abi::PassMode::Own {
                return None;
            }
        }
    }
    // No SSA value defined inside `loop_blocks` (except `param_i` and `param_acc`)
    // may be read outside `loop_blocks`.
    if has_escaping_internal_def(
        f,
        entry_unwind.map(|b| b.0),
        &loop_blocks,
        param_i,
        param_acc,
        def_block,
    ) {
        return None;
    }

    Some(SimdSumLoop {
        header,
        cond_block,
        first_body,
        seq_id,
        param_i,
        param_acc,
        loop_blocks,
    })
}

/// Independent structural verifier certifying every `SimdSumLoop` candidate
/// before Cranelift `I64X2` vector lowering emits any instructions.
fn verify_candidate(
    f: &Function,
    plan: &abi::Frame,
    cand: &SimdSumLoop,
    def_block: &BTreeMap<ValueId, usize>,
    def_ty: &BTreeMap<ValueId, IrTy>,
    preds: &[Vec<usize>],
) -> Result<(), &'static str> {
    if cand.header == 0 || cand.header >= f.blocks.len() {
        return Err("simd header index");
    }
    if cand.param_i == cand.param_acc {
        return Err("simd duplicate header parameters");
    }
    if def_ty.get(&cand.param_i) != Some(&IrTy::Int)
        || def_ty.get(&cand.param_acc) != Some(&IrTy::Int)
    {
        return Err("simd header parameter type");
    }
    let Some(seq_ty) = def_ty.get(&cand.seq_id) else {
        return Err("simd missing sequence type");
    };
    if !matches!(seq_ty, IrTy::Array(t) | IrTy::Slice(t) if **t == IrTy::Int) {
        return Err("simd sequence element type");
    }
    let Some(&seq_def) = def_block.get(&cand.seq_id) else {
        return Err("simd missing sequence def");
    };
    if cand.loop_blocks.contains(&seq_def) {
        return Err("simd sequence not loop-invariant");
    }
    let entry_unwind = f.blocks[cand.first_body].unwind;
    if !cand.loop_blocks.contains(&cand.cond_block)
        || !cand.loop_blocks.contains(&cand.first_body)
        || cand.first_body == cand.header
        || cand.first_body == cand.cond_block
    {
        return Err("simd invalid body block");
    }
    if let Some(cu) = f.blocks[cand.cond_block].unwind
        && Some(cu) != entry_unwind
    {
        return Err("simd mismatched condition unwind handler");
    }
    let header_inputs = &plan.blocks[cand.header].inputs;
    let mut backedges = 0usize;
    for &bi in &cand.loop_blocks {
        if bi != cand.header
            && bi != cand.cond_block
            && f.blocks[bi].unwind.is_some() != entry_unwind.is_some()
        {
            return Err("simd mismatched unwind presence");
        }
        if &plan.blocks[bi].inputs != header_inputs {
            return Err("simd mismatched live ownership across loop blocks");
        }
        for inst in &f.blocks[bi].instructions {
            if plan.values[&inst.result.id].mode(false) == abi::PassMode::Own {
                return Err("simd heap allocation inside loop");
            }
        }
        if bi != cand.header && preds[bi].iter().any(|p| !cand.loop_blocks.contains(p)) {
            return Err("simd irreducible internal entry");
        }
    }
    for &p in &preds[cand.header] {
        if cand.loop_blocks.contains(&p) {
            backedges += 1;
        }
    }
    if backedges != 1 {
        return Err("simd backedge arity");
    }
    if has_escaping_internal_def(
        f,
        entry_unwind.map(|b| b.0),
        &cand.loop_blocks,
        cand.param_i,
        cand.param_acc,
        def_block,
    ) {
        return Err("simd escaping internal SSA value");
    }
    Ok(())
}

fn has_escaping_internal_def(
    f: &Function,
    entry_unwind: Option<usize>,
    loop_blocks: &BTreeSet<usize>,
    param_i: ValueId,
    param_acc: ValueId,
    def_block: &BTreeMap<ValueId, usize>,
) -> bool {
    // Handlers attached solely to post-accumulate internal blocks (never
    // `entry_unwind`) can never fire during `vec_loop`; only `entry_unwind`
    // fires on `vec_abort`.
    let mut post_body_handler_region = BTreeSet::new();
    let mut work = Vec::new();
    for &bi in loop_blocks {
        if let Some(h) = f.blocks[bi].unwind.map(|b| b.0)
            && Some(h) != entry_unwind
        {
            work.push(h);
        }
    }
    while let Some(h) = work.pop() {
        if Some(h) == entry_unwind
            || loop_blocks.contains(&h)
            || !post_body_handler_region.insert(h)
        {
            continue;
        }
        if let Some(term) = &f.blocks[h].terminator {
            for succ in terminator_targets(&term.kind) {
                work.push(succ);
            }
        }
        if let Some(uh) = f.blocks[h].unwind {
            work.push(uh.0);
        }
    }
    // If any block outside `loop_blocks` and outside `post_body_handler_region`
    // jumps to or unwinds to a block in `post_body_handler_region`, conservatively
    // exclude it from `post_body_handler_region`.
    loop {
        let mut removed = false;
        for (bi, b) in f.blocks.iter().enumerate() {
            if loop_blocks.contains(&bi) || post_body_handler_region.contains(&bi) {
                continue;
            }
            if let Some(term) = &b.terminator {
                for succ in terminator_targets(&term.kind) {
                    if post_body_handler_region.remove(&succ) {
                        removed = true;
                    }
                }
            }
            if let Some(uh) = b.unwind
                && post_body_handler_region.remove(&uh.0)
            {
                removed = true;
            }
        }
        if !removed {
            break;
        }
    }

    let escapes = |v: ValueId| {
        v != param_i
            && v != param_acc
            && def_block
                .get(&v)
                .is_some_and(|def_b| loop_blocks.contains(def_b))
    };
    for (bi, block) in f.blocks.iter().enumerate() {
        if post_body_handler_region.contains(&bi) {
            continue;
        }
        if loop_blocks.contains(&bi) {
            if let Some(term) = &block.terminator {
                match &term.kind {
                    Exit::Branch { then_, else_, .. } => {
                        if !loop_blocks.contains(&then_.target.0)
                            && then_.args.iter().copied().any(escapes)
                        {
                            return true;
                        }
                        if !loop_blocks.contains(&else_.target.0)
                            && else_.args.iter().copied().any(escapes)
                        {
                            return true;
                        }
                    }
                    Exit::Jump(e)
                        if !loop_blocks.contains(&e.target.0)
                            && e.args.iter().copied().any(escapes) =>
                    {
                        return true;
                    }
                    _ => {}
                }
            }
            continue;
        }
        for inst in &block.instructions {
            if seq::operands(&inst.op).into_iter().any(escapes) {
                return true;
            }
        }
        if let Some(term) = &block.terminator
            && terminator_operands(&term.kind).into_iter().any(escapes)
        {
            return true;
        }
    }
    false
}

fn terminator_targets(exit: &Exit) -> Vec<usize> {
    match exit {
        Exit::Jump(e) | Exit::TailJump(e) => vec![e.target.0],
        Exit::Branch { then_, else_, .. } => vec![then_.target.0, else_.target.0],
        Exit::Switch { cases, default, .. } => cases
            .iter()
            .map(|c| c.edge.target.0)
            .chain(default.iter().map(|e| e.target.0))
            .collect(),
        Exit::Return(_) | Exit::Trap { .. } | Exit::Unreachable | Exit::Resume => vec![],
    }
}

fn terminator_operands(exit: &Exit) -> Vec<ValueId> {
    match exit {
        Exit::Return(v) => vec![*v],
        Exit::Jump(e) | Exit::TailJump(e) => e.args.clone(),
        Exit::Branch {
            condition,
            then_,
            else_,
        } => {
            let mut out = vec![*condition];
            out.extend(&then_.args);
            out.extend(&else_.args);
            out
        }
        Exit::Switch {
            value,
            cases,
            default,
        } => {
            let mut out = vec![*value];
            for c in cases {
                out.extend(&c.edge.args);
            }
            if let Some(e) = default {
                out.extend(&e.args);
            }
            out
        }
        Exit::Trap { .. } | Exit::Unreachable | Exit::Resume => vec![],
    }
}

/// Exact Core shape of a counted for-loop accumulating a dot product.
/// No calls, stores, cleanup edges or other observable work may be skipped.
/// The two arrays and upper bound are loop-invariant by SSA dominance.
pub(super) struct Dot {
    pub index: ValueId,
    pub acc: ValueId,
    pub limit: ValueId,
    pub arrays: [ValueId; 2],
}

pub(super) fn dot(f: &Function, header: usize) -> Option<Dot> {
    use crate::ir::intrinsic::Intrinsic::{F64Add, F64Mul};
    let h = &f.blocks[header];
    let [i, acc] = h.params.as_slice() else {
        return None;
    };
    let [cmp] = h.instructions.as_slice() else {
        return None;
    };
    let Op::Compare(Compare::Lt, lhs, limit) = cmp.op else {
        return None;
    };
    let Exit::Branch {
        condition, then_, ..
    } = &h.terminator.as_ref()?.kind
    else {
        return None;
    };
    if i.ty != IrTy::Int
        || acc.ty != IrTy::F64
        || lhs != i.id
        || limit == i.id
        || cmp.result.id != *condition
        || !then_.args.is_empty()
    {
        return None;
    }
    let enter = &f.blocks[then_.target.0];
    let Exit::Jump(start) = &enter.terminator.as_ref()?.kind else {
        return None;
    };
    if !enter.instructions.is_empty() || start.args != [i.id] {
        return None;
    }
    let body = &f.blocks[start.target.0];
    let [idx] = body.params.as_slice() else {
        return None;
    };
    // `xs[i] * xs[i]` reads its element once after common reads have merged.
    let (a, b, mul, add, rest) = match body.instructions.as_slice() {
        [a, b, mul, add, rest @ ..] if matches!(b.op, Op::Index(..)) => (a, b, mul, add, rest),
        [a, mul, add, rest @ ..] => (a, a, mul, add, rest),
        _ => return None,
    };
    let (Op::Index(x, ix), Op::Index(y, iy), Op::Intrinsic(F64Mul, m), Op::Intrinsic(F64Add, s)) =
        (&a.op, &b.op, &mul.op, &add.op)
    else {
        return None;
    };
    if *ix != idx.id
        || *iy != idx.id
        || m != &[a.result.id, b.result.id]
        || s != &[acc.id, mul.result.id]
        || !rest
            .iter()
            .all(|r| matches!(r.op, Op::Literal(Literal::Unit)))
    {
        return None;
    }
    let Exit::Jump(next) = &body.terminator.as_ref()?.kind else {
        return None;
    };
    let latch = &f.blocks[next.target.0];
    let [total] = latch.params.as_slice() else {
        return None;
    };
    let [one, inc] = latch.instructions.as_slice() else {
        return None;
    };
    let Exit::Jump(back) = &latch.terminator.as_ref()?.kind else {
        return None;
    };
    if next.args != [add.result.id]
        || !matches!(one.op, Op::Literal(Literal::Int(1)))
        || !matches!(inc.op, Op::CheckedAdd(u, v) if u == i.id && v == one.result.id)
        || back.target.0 != header
        || back.args != [inc.result.id, total.id]
        || [h, enter, body, latch].iter().any(|b| b.unwind.is_some())
        || [start.target, next.target]
            .iter()
            .any(|b| f.inline_path(b.0) != f.inline_path(header))
    {
        return None;
    }
    // Index also exists on other sequence types. Only packed real arrays
    // and slices expose a lane width in their backing header.
    for src in [x, y] {
        let def = f
            .blocks
            .iter()
            .flat_map(|b| {
                b.params
                    .iter()
                    .chain(b.instructions.iter().map(|v| &v.result))
            })
            .find(|v| v.id == *src)?;
        if !matches!(&def.ty, IrTy::Array(elem) | IrTy::Slice(elem) if **elem == IrTy::F64) {
            return None;
        }
    }
    Some(Dot {
        index: i.id,
        acc: acc.id,
        limit,
        arrays: [*x, *y],
    })
}

/// A counted, versioned loop with one loop-carried array and no reduction.
/// The versioner has already checked the private chain, unit increment,
/// ownership transfers, invariant bound and absence of cleanup edges.
pub(super) struct Axpy {
    pub header: usize,
    pub index: ValueId,
    pub limit: ValueId,
    pub slices: [(ValueId, ValueId); 2],
    pub alpha: ValueId,
    pub subtract: bool,
}

pub(super) fn axpy(f: &Function, chain: &[usize]) -> Option<Axpy> {
    use crate::ir::intrinsic::Intrinsic::{F64Add, F64Mul, F64Sub};
    let &[header, enter, body, latch] = chain else {
        return None;
    };
    if chain
        .iter()
        .any(|&i| f.inline_path(i) != f.inline_path(header))
    {
        return None;
    }
    let [h, enter, body, latch] = [header, enter, body, latch].map(|i| &f.blocks[i]);
    let [index, dst] = h.params.as_slice() else {
        return None;
    };
    let [cmp] = h.instructions.as_slice() else {
        return None;
    };
    let Op::Compare(Compare::Lt, counter, limit) = cmp.op else {
        return None;
    };
    let Exit::Jump(start) = &enter.terminator.as_ref()?.kind else {
        return None;
    };
    let [j] = body.params.as_slice() else {
        return None;
    };
    // Common reads have merged unless the ownership passes are off. The check
    // of the target then gives the operand as well, and `yi` has no use.
    let (di, check, yi, y, xi, x, mul, add, store) = match body.instructions.as_slice() {
        [di, check, yi, y, xi, x, mul, add, store] => (di, check, yi, y, xi, x, mul, add, store),
        [di, check, yi, xi, x, mul, add, store] => (di, check, yi, check, xi, x, mul, add, store),
        [di, check, xi, x, mul, add, store] => (di, check, di, check, xi, x, mul, add, store),
        _ => return None,
    };
    let Exit::Jump(back) = &latch.terminator.as_ref()?.kind else {
        return None;
    };
    let [one, inc] = latch.instructions.as_slice() else {
        return None;
    };
    if counter != index.id
        || !enter.instructions.is_empty()
        || start.args != [counter]
        || !latch.params.is_empty()
        || !matches!(one.op, Op::Literal(Literal::Int(1)))
        || !matches!(inc.op, Op::CheckedAdd(i, v) if i == counter && v == one.result.id)
        || back.args != [inc.result.id, store.result.id]
        || !matches!(&dst.ty, IrTy::Array(t) if **t == IrTy::F64)
        || x.result.ty != IrTy::F64
    {
        return None;
    }
    // The first Index is the assignment's bounds check. Require the RHS
    // read and final write to use precisely the same base and counter.
    let offset = |i: &Instruction| match i.op {
        Op::CheckedAdd(base, k) if k == j.id => Some(base),
        _ => None,
    };
    let d = offset(di)?;
    let s = offset(xi)?;
    let Op::Index(src, k) = x.op else { return None };
    let Op::Intrinsic(F64Mul, factors) = &mul.op else {
        return None;
    };
    let Op::Intrinsic(op @ (F64Add | F64Sub), terms) = &add.op else {
        return None;
    };
    if offset(yi)? != d
        || k != xi.result.id
        || !matches!(check.op, Op::Index(a, k) if a == dst.id && k == di.result.id)
        || !matches!(y.op, Op::Index(a, k) if a == dst.id && (k == yi.result.id || k == di.result.id))
        || terms != &[y.result.id, mul.result.id]
        || !matches!(store.op, Op::Update {source, index, value}
            if source == dst.id && index == di.result.id && value == add.result.id)
    {
        return None;
    }
    let alpha = match factors.as_slice() {
        &[a, v] | &[v, a] if v == x.result.id => a,
        _ => return None,
    };
    // In particular, reject x*x or a multiply by a value just loaded
    // from the destination. Only the array itself may be loop-carried.
    if chain.iter().any(|&i| {
        let b = &f.blocks[i];
        b.params
            .iter()
            .chain(b.instructions.iter().map(|i| &i.result))
            .any(|v| [alpha, d, s].contains(&v.id))
    }) {
        return None;
    }
    Some(Axpy {
        header,
        index: counter,
        limit,
        slices: [(dst.id, d), (src, s)],
        alpha,
        subtract: *op == F64Sub,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        check,
        ir::{self, BlockId, Extensions},
        native_abi::NativeOptConfig,
    };
    use shiki_syntax::parse;

    const SUM: &str = r#"
fn sum(xs: Array[Int]) -> Int effects { Console } {
  let mut i = 0
  let mut acc = 0
  defer { println(acc) }
  while i < xs.len() {
    acc = acc + xs[i]
    i = i + 1
  }
  acc
}
fn main() effects { Console } { println(sum([1, 2, 3, 4])) }
"#;

    /// Runs the recognizer on `sum` after `mutate` edits a copy of its blocks;
    /// the ownership plan is computed from the unmodified program.
    fn candidates(
        mutate: impl FnOnce(&mut Function, &SimdSumLoop),
    ) -> Result<BTreeMap<usize, SimdSumLoop>, &'static str> {
        let ast = parse(SUM).unwrap();
        let checked = check(&ast).unwrap();
        let core = ir::lower_checked_to_core_with(&checked, Extensions::NATIVE).unwrap();
        let verified = ir::verify(&core).unwrap();
        let plan = crate::native_codegen::check_with(
            &verified,
            NativeOptConfig::all(),
            crate::native_codegen::Policy::of(&ir::opt::OptConfig::all()),
            false,
            false,
        )
        .unwrap();
        let n = verified
            .program()
            .functions
            .iter()
            .position(|f| f.signature.item.name == "sum")
            .unwrap();
        let frame = &plan.functions[n];
        let original = &verified.program().functions[n];
        let found = analyze_and_verify(original, frame).unwrap();
        assert_eq!(found.len(), 1, "baseline loop must be a SIMD candidate");
        let cand = found.values().next().unwrap().clone();
        // A second lowering gives an owned copy of the same blocks to edit.
        let mut copy = ir::lower_checked_to_core_with(&checked, Extensions::NATIVE).unwrap();
        let f = &mut copy.functions[n];
        mutate(f, &cand);
        analyze_and_verify(f, frame)
    }

    #[test]
    fn accepts_baseline_sum_loop_with_shared_unwind() {
        assert_eq!(candidates(|_, _| {}).unwrap().len(), 1);
    }

    #[test]
    fn rejects_condition_block_with_mismatched_unwind_handler() {
        let found = candidates(|f, cand| {
            let entry = f.blocks[cand.first_body].unwind;
            // Any handler other than the body's own: route the condition
            // block's failures to a different block.
            let other = (0..f.blocks.len())
                .map(BlockId)
                .find(|b| Some(*b) != entry)
                .unwrap();
            f.blocks[cand.cond_block].unwind = Some(other);
        })
        .unwrap();
        assert!(
            found.is_empty(),
            "mismatched unwind handler must be rejected"
        );
    }

    #[test]
    fn rejects_body_block_with_mismatched_unwind_presence() {
        let res = candidates(|f, cand| {
            let entry = f.blocks[cand.first_body].unwind;
            let flipped = match entry {
                Some(_) => None,
                None => Some(BlockId(0)),
            };
            // Every other loop block disagrees with the body entry on
            // whether a handler is installed.
            for &b in &cand.loop_blocks {
                if b != cand.first_body {
                    f.blocks[b].unwind = flipped;
                }
            }
        });
        assert!(
            res.map_or(true, |m| m.is_empty()),
            "mismatched unwind presence must not yield a SIMD candidate"
        );
    }
}
