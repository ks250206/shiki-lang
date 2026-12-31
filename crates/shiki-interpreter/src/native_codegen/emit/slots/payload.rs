//! Switch parameters are implicit definitions, in declaration order. A
//! projection can disappear only if nothing reads it anywhere in the CFG.
//! Plan once, before Slot coloring, so staging, spills and emission agree.
use super::*;
use crate::ir::seq;
use direct::Pass;

#[derive(Default)]
pub(super) struct Payloads {
    pub unused: BTreeSet<ValueId>,
    pub scalars: BTreeSet<ValueId>,
    pub cursors: BTreeSet<ValueId>,
}

impl Payloads {
    pub fn new(
        p: &Program<Function>,
        f: &Function,
        plan: &abi::Frame,
        regs: &BTreeMap<ValueId, scalar::Register>,
        borrow: bool,
    ) -> Self {
        let mut out = Self::default();
        if !f
            .blocks
            .iter()
            .any(|b| matches!(b.terminator.as_ref().unwrap().kind, Exit::Switch { .. }))
        {
            return out;
        }
        let mut used = BTreeSet::new();
        let mut written = BTreeSet::new();
        let mut types = BTreeMap::new();
        for (b, bp) in f.blocks.iter().zip(&plan.blocks) {
            used.extend(seq::exit_uses(&b.terminator.as_ref().unwrap().kind));
            used.extend(b.instructions.iter().flat_map(|i| seq::operands(&i.op)));
            // Storage donation is a use even when Core doesn't read the value.
            used.extend(
                bp.exits
                    .iter()
                    .flat_map(|e| e.acquire.iter().map(|t| t.slot)),
            );
            // A parameter may also be supplied explicitly or by a reuse
            // edge. Such a predecessor still writes an owned Slot.
            for ((e, _), transfer) in map::edges(&b.terminator.as_ref().unwrap().kind)
                .into_iter()
                .zip(&bp.exits)
            {
                let params = &f.blocks[e.target.0].params;
                let first = if transfer.acquire.is_empty() {
                    params.len() - e.args.len()
                } else {
                    0
                };
                written.extend(params[first..].iter().map(|d| d.id));
            }
            for d in b
                .params
                .iter()
                .chain(b.instructions.iter().map(|i| &i.result))
            {
                types.insert(d.id, &d.ty);
            }
        }
        let mut recursive = BTreeSet::new();
        let mut runtime = BTreeSet::new();
        for b in &f.blocks {
            let Exit::Switch { value, cases, .. } = &b.terminator.as_ref().unwrap().kind else {
                continue;
            };
            let ty = types[value];
            // Excludes the prelude's hashed tree, complex pairs, niches,
            // inline options and results. heap_field handles both TYPED
            // words and ordinary Slots. A row view is never a cursor.
            let pass = match ty {
                IrTy::Adt(id, _) if matches!(p.adts[id.0].shape, Shape::Enum(_)) => {
                    heap::pass(p, ty, plan.values[value])
                }
                _ => None,
            };
            for case in cases {
                let e = &case.edge;
                let params = &f.blocks[e.target.0].params;
                for d in &params[..params.len() - e.args.len()] {
                    if !used.contains(&d.id) && !written.contains(&d.id) {
                        out.unused.insert(d.id);
                    } else if matches!(pass, Some(Pass::Boxed(6) | Pass::RowVariant))
                        && regs.contains_key(&d.id)
                    {
                        out.scalars.insert(d.id);
                    } else if pass == Some(Pass::Boxed(6)) && d.ty == *ty {
                        recursive.insert(d.id);
                    } else {
                        runtime.insert(d.id);
                    }
                }
            }
        }
        out.scalars.retain(|v| !runtime.contains(v));
        recursive.retain(|v| !runtime.contains(v));
        if borrow && !recursive.is_empty() {
            out.cursors = out.borrowed(f, plan, &types, &used, &recursive);
        }
        out
    }

    /// Close over *all* incoming and outgoing copies, including resets,
    /// sibling choices and nested loop phis. Every component must have one
    /// immutable source. A second root, a fresh join arm or one escaping use
    /// keeps the whole component owned, including its projections.
    fn borrowed(
        &self,
        f: &Function,
        plan: &abi::Frame,
        types: &BTreeMap<ValueId, &IrTy>,
        used: &BTreeSet<ValueId>,
        recursive: &BTreeSet<ValueId>,
    ) -> BTreeSet<ValueId> {
        let mut links = BTreeMap::<_, Vec<_>>::new();
        let mut invalid = BTreeSet::new();
        let mut roots: BTreeSet<_> = f.blocks[0].params.iter().map(|d| d.id).collect();
        roots.extend(
            f.blocks
                .iter()
                .flat_map(|b| b.instructions.iter().map(|i| i.result.id)),
        );
        let mut live = BTreeMap::<_, Vec<_>>::new();
        for (bi, (b, bp)) in f.blocks.iter().zip(&plan.blocks).enumerate() {
            if !bp.tokens.is_empty()
                || bp.exits.iter().any(|t| !t.acquire.is_empty())
                || bp
                    .steps
                    .iter()
                    .any(|s| s.acquire.is_some() || s.consume.is_some())
            {
                return BTreeSet::new();
            }
            for &v in &bp.inputs {
                if used.contains(&v) {
                    live.entry(v).or_default().push(bi);
                }
            }
            for (i, step) in b.instructions.iter().zip(&bp.steps) {
                // Only tag reads and edge copies may observe a cursor. Even
                // a tag read can release the root before the terminator in
                // a frameless function (heap::release_last).
                if !matches!(i.op, Op::IsVariant(v, _) if !roots.contains(&v)) {
                    invalid.extend(seq::operands(&i.op));
                }
                if step.take {
                    invalid.insert(i.result.id);
                }
            }
            let exit = &b.terminator.as_ref().unwrap().kind;
            if let Exit::Return(v) = exit {
                invalid.insert(*v);
            }
            for (e, selector) in map::edges(exit) {
                let params = &f.blocks[e.target.0].params;
                let (fields, args) = params.split_at(params.len() - e.args.len());
                let mut link = |a, b| {
                    links.entry(a).or_default().push(b);
                    links.entry(b).or_default().push(a);
                };
                for (d, &src) in args.iter().zip(&e.args) {
                    if plan.values[&src] == Repr::BoxedAdt {
                        link(src, d.id);
                        // Even a dead destination must not swallow a move of
                        // the root. Other dead copies only forward a borrow.
                        if roots.contains(&src) && !plan.blocks[e.target.0].inputs.contains(&src) {
                            invalid.insert(src);
                        }
                    }
                }
                for d in fields {
                    let src = selector.unwrap();
                    if recursive.contains(&d.id) && types[&src] == &d.ty {
                        link(src, d.id);
                    } else if !self.unused.contains(&d.id) && !self.scalars.contains(&d.id) {
                        // A runtime projection needs a real selector Slot.
                        invalid.extend([src, d.id]);
                    }
                }
            }
        }
        let mut seen = BTreeSet::new();
        let mut cursors = BTreeSet::new();
        for &start in recursive {
            if seen.contains(&start) {
                continue;
            }
            let mut group = BTreeSet::new();
            let mut work = vec![start];
            while let Some(v) = work.pop() {
                if seen.insert(v) {
                    group.insert(v);
                    if let Some(adj) = links.get(&v) {
                        work.extend(adj);
                    }
                }
            }
            let mut sources = group.intersection(&roots);
            let Some(&root) = sources.next() else {
                continue;
            };
            if sources.next().is_some() || !group.is_disjoint(&invalid) {
                continue;
            }
            group.remove(&root);
            // The root must travel unchanged, as an implicit input, through
            // every live segment. A phi of the same name is not a pin.
            if group
                .iter()
                .flat_map(|v| live.get(v).into_iter().flatten())
                .all(|&bi| {
                    plan.blocks[bi].inputs.contains(&root)
                        && !f.blocks[bi].params.iter().any(|d| d.id == root)
                })
            {
                cursors.extend(group);
            }
        }
        cursors
    }
}
