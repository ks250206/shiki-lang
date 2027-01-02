//! ADR 0444. Local loans complement the caller pins in escape.rs. Run on
//! the final plan, after moves and storage reuse have been selected.
use super::*;

impl Frame {
    /// The two predicates describe the actual synchronous call kernels
    /// selected by the backend. Ordinary calls are ownership boundaries.
    /// With `nested`, a child of a borrowed container may outlive it (#1269).
    /// The elements in `returned` give up nothing until the write, although the
    /// plan says so: their references only go back to where they came from.
    pub(crate) fn local_borrows(
        &self,
        f: &core::Function,
        chains: &BTreeMap<ValueId, Set>,
        nested: bool,
        returned: &Set,
        projects: impl Fn(ValueId) -> bool,
        reads: impl Fn(ValueId, usize) -> bool,
    ) -> Set {
        if !self.rc_elision {
            return Set::new();
        }
        let mut parents = BTreeMap::new();
        let mut escapes = Set::new();
        let mut staged = Set::new();
        // Children which end their container, or may outlive it.
        let mut children = BTreeMap::new();
        // An element which its container gives up until the write. A loan of
        // it would keep the container's reference to a field that is taken
        // next, and the update of that field would copy (ADR 0486).
        let given: Set = f
            .blocks
            .iter()
            .zip(&self.blocks)
            .flat_map(|(b, plan)| b.instructions.iter().zip(&plan.steps))
            .filter(|(i, step)| step.take && matches!(i.op, Op::Index(..)))
            .map(|(i, _)| i.result.id)
            .collect();
        for (b, plan) in f.blocks.iter().zip(&self.blocks) {
            for (i, step) in b.instructions.iter().zip(&plan.steps) {
                let d = i.result.id;
                let args = seq::operands(&i.op);
                if self.values[&d].mode(false) == PassMode::Own
                    && step.acquire.is_none()
                    && (!step.take || matches!(i.op, Op::Index(..)))
                    && match &i.op {
                        Op::Index(..) | Op::View { .. } => true,
                        Op::Field(..) => !step.last_projection,
                        Op::Intrinsic(op, _) => matches!(
                            op.name(),
                            "dense.slice"
                                | "dense.utf8"
                                | "dense.text"
                                | "dense.array"
                                | "str.bytes"
                        ),
                        Op::Call { .. } => projects(d),
                        _ => false,
                    }
                {
                    parents.insert(d, args[0]);
                }
                if nested
                    && self.values[&d].mode(false) == PassMode::Own
                    && step.acquire.is_none()
                    && let Some(x) = match i.op {
                        Op::Field(x, _) if !step.take => Some(x),
                        Op::Index(x, _) => Some(x),
                        _ => None,
                    }
                {
                    children.insert(d, x);
                }
                for (k, v) in args.into_iter().enumerate() {
                    let read = match &i.op {
                        Op::Length(_)
                        | Op::ByteLength(_)
                        | Op::IsVariant(..)
                        | Op::Field(..)
                        | Op::Index(..)
                        | Op::View { .. } => true,
                        Op::Intrinsic(op, _) => matches!(
                            op.name(),
                            "str.byte"
                                | "value.eq"
                                | "value.cmp"
                                | "dense.len"
                                | "dense.at"
                                | "dense.valid_utf8"
                                | "dense.slice"
                                | "dense.utf8"
                                | "dense.text"
                                | "dense.array"
                                | "str.bytes"
                                | "str.from_bytes"
                        ),
                        // Dispatch pins operand zero for the entire call.
                        // Explicit arguments (even the same value again) may
                        // escape. The parent lifetime proof below still applies.
                        Op::Call {
                            target: Callee::Closure(_) | Callee::Dyn { .. },
                            ..
                        } => k == 0,
                        Op::Call { .. } => reads(d, k),
                        _ => false,
                    };
                    let emptied = step.take && matches!(i.op, Op::Field(..)) && given.contains(&v);
                    // A borrowed token is an empty one.
                    let spent = (step.acquire.is_some() || emptied) && !returned.contains(&v);
                    if !read || spent {
                        escapes.insert(v);
                    }
                }
            }
            // Only proven single-predecessor key chains may carry loans in
            // explicit arguments. Ordinary switch projections are promoted.
            for edge in &plan.exits {
                staged.extend(&edge.operands[..edge.explicit]);
                // A dying owner that donates its storage must own it. The edge
                // releases the other dead owners, among them possibly the
                // parent, before it moves the payload out of this one.
                escapes.extend(edge.acquire.iter().map(|t| t.slot));
            }
            if let Exit::Trap { .. } = b.terminator.as_ref().unwrap().kind {
                escapes.extend(seq::exit_uses(&b.terminator.as_ref().unwrap().kind));
            }
        }
        let local = |d: &ValueId| !escapes.contains(d) && !staged.contains(d);
        parents.retain(|d, _| local(d));
        children.retain(|d, _| local(d));
        let mut groups = BTreeMap::new();
        for (&source, members) in chains {
            if let Some(&root) = parents.get(&source)
                && members.is_disjoint(&escapes)
            {
                for &v in members {
                    parents.insert(v, root);
                    groups.insert(v, source);
                }
            }
        }
        if parents.is_empty() {
            return Set::new();
        }
        let rejected = self.uncovered(f, &parents);
        // A moved argument preserves its Slot marker. If even one segment
        // lost the pin, keep the complete chain on the owned path.
        let bad_groups: Set = rejected
            .iter()
            .filter_map(|d| groups.get(d).copied())
            .collect();
        parents.retain(|d, _| {
            !rejected.contains(d) && groups.get(d).is_none_or(|g| !bad_groups.contains(g))
        });
        children.retain(|d, x| !parents.contains_key(d) && !groups.contains_key(x));
        self.outlive(f, &mut parents, children);
        parents.into_keys().collect()
    }

    /// `for s in net.nodes[n].links` keeps `links` for longer than the element
    /// and the array that it was read from. But `net` holds the array, the array
    /// holds the element, and the element holds `links`. So while nobody moves or
    /// empties `net`, each of them needs no more than its container does, which
    /// is a loan already.
    fn outlive(
        &self,
        f: &core::Function,
        loans: &mut BTreeMap<ValueId, ValueId>,
        mut children: BTreeMap<ValueId, ValueId>,
    ) {
        /// Containers inside each other.
        const LEVELS: usize = 4;
        for _ in 0..LEVELS {
            // The nearest container behind each child that may cover it.
            let mut next: BTreeMap<_, _> = children
                .iter()
                .filter_map(|(&d, x)| Some((d, *loans.get(x)?)))
                .collect();
            let found = loans.len();
            for _ in 0..LEVELS {
                if next.is_empty() {
                    break;
                }
                let rejected = self.uncovered(f, &next);
                let mut outer = BTreeMap::new();
                for (d, root) in next {
                    if !rejected.contains(&d) {
                        loans.insert(d, root);
                        children.remove(&d);
                    } else if let Some(&root) = loans.get(&root) {
                        outer.insert(d, root);
                    }
                }
                next = outer;
            }
            if loans.len() == found {
                break;
            }
        }
    }

    /// The values of `parents` which are not covered by their parent.
    fn uncovered(&self, f: &core::Function, parents: &BTreeMap<ValueId, ValueId>) -> Set {
        // Each live segment must be covered by the SAME dominating parent.
        // An implicit input is carried unchanged, unlike a block parameter
        // (even one with the same ID at the head of a loop).
        let mut rejected = Set::new();
        for (b, bp) in f.blocks.iter().zip(&self.blocks) {
            let end = bp.steps.len();
            let mut last = BTreeMap::new();
            let mut invalid = BTreeMap::new();
            for (at, step) in bp.steps.iter().enumerate() {
                for &v in &step.operands {
                    last.insert(v, at);
                }
                if step.take || step.acquire.is_some() {
                    invalid
                        .entry(step.operands[0])
                        .or_insert_with(Vec::new)
                        .push(at);
                }
                // A through-Map take can invalidate other loans of the
                // Map. Only the root passed to this very lookup is exempt.
                if let Some(m) = step.take_map {
                    invalid.entry(m).or_insert_with(Vec::new).push(at);
                }
                for a in &step.args {
                    if let Action::Move(v) = *a {
                        invalid.entry(v).or_insert_with(Vec::new).push(at);
                    }
                }
            }
            for edge in &bp.exits {
                last.extend(edge.operands.iter().map(|&v| (v, end + 1)));
            }
            if let Some(handler) = bp.unwind {
                last.extend(self.blocks[handler.0].inputs.iter().map(|&v| (v, end + 1)));
            }
            if let Some(v) = bp.selector {
                last.entry(v)
                    .and_modify(|t| *t = (*t).max(end))
                    .or_insert(end);
            }
            let params = |v: &ValueId| b.params.iter().any(|p| p.id == *v);
            let check = |d: ValueId, start: Option<usize>| {
                let Some(&root) = parents.get(&d) else {
                    return true;
                };
                if start.is_none() && (params(&root) || !bp.inputs.contains(&root)) {
                    return false;
                }
                let stop = last.get(&d).copied().or(start).unwrap_or(0);
                // A last read can drop the parent immediately. At an exit
                // check the successor's implicit inputs again, including unwind.
                last.get(&root).is_some_and(|&t| t > stop || t == end + 1 && t == stop)
                    // A borrowed Index replaces its own speculative take.
                    && invalid.get(&root).is_none_or(|ts| ts.iter().all(|&t|
                        t > stop || Some(t) == start && bp.steps[t].take
                            || t == stop && bp.steps[t].take_map == Some(root)
                                && bp.steps[t].operands[0] == d))
            };
            for &d in &bp.inputs {
                if !check(d, None) {
                    rejected.insert(d);
                }
            }
            for (at, step) in bp.steps.iter().enumerate() {
                if !check(step.result, Some(at)) {
                    rejected.insert(step.result);
                }
            }
        }
        rejected
    }
}
