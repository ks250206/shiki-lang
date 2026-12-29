//! Merge conversions after splitting conditional edges. All sites now
//! have ordinary instruction positions, including switch payload paths.
use super::*;

#[derive(Default)]
pub(super) struct Sites(BTreeMap<ValueId, BTreeMap<usize, ValueId>>);

impl Sites {
    pub fn record(&mut self, block: usize, cache: BTreeMap<ValueId, ValueId>) {
        for (mask, tree) in cache {
            self.0.entry(mask).or_default().insert(block, tree);
        }
    }

    pub fn merge(self, f: &mut core::Function) {
        if self.0.values().all(|s| s.len() == 1) {
            return;
        }
        // The verifier splits entry (including unwind) from block body.
        // A conversion in the body must dominate every use, even on traps.
        let dom = crate::ir::verify::split_dominators_with(&f.blocks, &[]);
        let mut aliases = BTreeMap::new();
        for sites in self.0.into_values().filter(|s| s.len() > 1) {
            let Some(common) = common_body(&dom, &sites) else {
                continue;
            };
            let shared = if let Some(&existing) = sites.get(&common) {
                // Keep the first conversion exactly at its original use.
                existing
            } else {
                // Disjoint arms must stay lazy. If two uses can run in
                // sequence, place their conversion before the branch,
                // never in the loop that produced the mask.
                if !overlap(f, &sites) || on_cycle(f, common) {
                    continue;
                }
                let (&from, &id) = sites.first_key_value().unwrap();
                let ops = &mut f.blocks[from].instructions;
                let index = ops.iter().position(|i| i.result.id == id).unwrap();
                let call = ops.remove(index);
                f.blocks[common].instructions.push(call);
                id
            };
            for id in sites.into_values().filter(|&id| id != shared) {
                aliases.insert(id, shared);
            }
        }
        if aliases.is_empty() {
            return;
        }
        let replace = |v: &mut ValueId| {
            if let Some(&new) = aliases.get(v) {
                *v = new;
            }
        };
        for b in &mut f.blocks {
            b.instructions
                .retain(|i| !aliases.contains_key(&i.result.id));
            for i in &mut b.instructions {
                visit_op_values_mut(&mut i.op, replace);
            }
            visit_exit_values_mut(&mut b.terminator.as_mut().unwrap().kind, replace);
        }
    }
}

fn common_body(dom: &[Option<usize>], sites: &BTreeMap<usize, ValueId>) -> Option<usize> {
    let mut blocks = sites.keys();
    let mut common = 2 * blocks.next()? + 1;
    let mut ancestors = vec![false; dom.len()];
    for &block in blocks {
        let mut node = 2 * block + 1;
        while !ancestors[node] {
            ancestors[node] = true;
            node = dom[node]?;
        }
        while !ancestors[common] {
            common = dom[common]?;
        }
        ancestors.fill(false);
    }
    (common % 2 == 1).then_some(common / 2)
}

fn overlap(f: &core::Function, sites: &BTreeMap<usize, ValueId>) -> bool {
    reaches(f, sites.keys().copied(), |b| sites.contains_key(&b))
}

fn on_cycle(f: &core::Function, block: usize) -> bool {
    reaches(f, [block], |b| b == block)
}

fn reaches(
    f: &core::Function,
    starts: impl IntoIterator<Item = usize>,
    target: impl Fn(usize) -> bool,
) -> bool {
    let next = |b: usize| dce::block_successors(&f.blocks[b]);
    let mut work: Vec<_> = starts.into_iter().flat_map(next).collect();
    let mut seen = vec![false; f.blocks.len()];
    while let Some(BlockId(b)) = work.pop() {
        if target(b) {
            return true;
        }
        if !std::mem::replace(&mut seen[b], true) {
            work.extend(next(b));
        }
    }
    false
}
