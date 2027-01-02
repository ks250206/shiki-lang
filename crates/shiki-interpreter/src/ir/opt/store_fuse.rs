//! Consecutive updates of one array element become one (#1269).
//!
//! `a[i].x = v; a[i].y = w` replaces `a[i]` twice. The second update reads the
//! element that the first one has just written:
//!
//! ```text
//! r = record {x: v, y: old.y}       old = a[i]
//! b = update a, i, r                r = record {x: v, y: w}
//! new = b[i]                   =>   c = update a, i, r
//! s = record {x: new.x, y: w}
//! c = update b, i, s
//! ```
//!
//! The native emitter then checks the index, the owner and the layout of the
//! array once, computes one address and writes all the fields there.
//!
//! Core values never change, so only failures can tell the two forms apart.
//! Nothing else may see `b`, and no handler either. The operations between the
//! updates keep their place in front of the remaining one. If one of them can
//! fail, then an earlier read of `a[i]` must have checked the index already.
//! Otherwise a bad index would no longer be the first failure. The remaining
//! update always reports the place of the first one.
use super::*;
use crate::ir::{
    FieldId, IrTy, Literal,
    core::{Behavior, Function},
};
use std::collections::BTreeSet;

pub(super) fn run(p: &mut Program<Function>) -> bool {
    let mut changed = false;
    for f in &mut p.functions {
        let records = |i: &&Instruction| {
            matches!(i.op, Op::Update { .. })
                && matches!(&i.result.ty, IrTy::Array(t) if matches!(**t, IrTy::Adt(..)))
        };
        let blocks = f.blocks.iter();
        if blocks
            .map(|b| b.instructions.iter().filter(records).count())
            .max()
            >= Some(2)
            && fuse(f)
        {
            compact_function(f);
            changed = true;
        }
    }
    changed
}

/// The function with a hole for every removed instruction, so that positions
/// stay valid.
struct Body {
    blocks: Vec<Vec<Option<Instruction>>>,
    defs: BTreeMap<ValueId, (usize, usize)>,
    /// How often the function uses each value. Joining updates never adds a
    /// use of an array or of an element which it still has to look at.
    uses: BTreeMap<ValueId, usize>,
    /// References among the parameters.
    heap: BTreeSet<ValueId>,
    /// Fields of an element that was just written, by their new value.
    aliases: BTreeMap<ValueId, ValueId>,
    /// The elements of the removed updates.
    records: Vec<ValueId>,
}

fn counts(f: &Function) -> BTreeMap<ValueId, usize> {
    let mut uses = BTreeMap::new();
    for b in &f.blocks {
        let mut see = |v| *uses.entry(v).or_insert(0) += 1;
        for i in &b.instructions {
            visit_op_values(&i.op, &mut see);
        }
        visit_exit_values(&b.terminator.as_ref().unwrap().kind, &mut see);
    }
    uses
}

fn fuse(f: &mut Function) -> bool {
    let params = f.blocks.iter().flat_map(|b| &b.params);
    let mut body = Body {
        blocks: vec![],
        defs: BTreeMap::new(),
        uses: counts(f),
        heap: params.filter(|d| cse::heap(&d.ty)).map(|d| d.id).collect(),
        aliases: BTreeMap::new(),
        records: vec![],
    };
    for (b, block) in f.blocks.iter_mut().enumerate() {
        let all: Vec<_> = block.instructions.drain(..).map(Some).collect();
        let ids = all.iter().flatten().map(|i| i.result.id);
        body.defs
            .extend(ids.enumerate().map(|(at, id)| (id, (b, at))));
        body.blocks.push(all);
    }
    for block in 0..body.blocks.len() {
        for second in 0..body.blocks[block].len() {
            body.join(block, second);
        }
    }
    let Body {
        blocks,
        aliases,
        records,
        ..
    } = body;
    let resolve = |v: &mut ValueId| {
        while let Some(&next) = aliases.get(v) {
            *v = next;
        }
    };
    for (b, all) in f.blocks.iter_mut().zip(blocks) {
        b.instructions = all.into_iter().flatten().collect();
        for i in &mut b.instructions {
            visit_op_values_mut(&mut i.op, resolve);
        }
        visit_exit_values_mut(&mut b.terminator.as_mut().unwrap().kind, resolve);
    }
    sweep(f, &records);
    !records.is_empty()
}

/// Remove the unused ones of `records`, and the fields that only they read.
fn sweep(f: &mut Function, records: &[ValueId]) {
    let mut uses = counts(f);
    let unused = |uses: &BTreeMap<_, _>, v| !uses.contains_key(&v) || uses[&v] == 0usize;
    let mut dead: BTreeSet<ValueId> = records.iter().copied().collect();
    dead.retain(|&v| unused(&uses, v));
    let mut read = BTreeSet::new();
    for i in f.blocks.iter().flat_map(|b| &b.instructions) {
        if dead.contains(&i.result.id) {
            visit_op_values(&i.op, |v| {
                *uses.get_mut(&v).unwrap() -= 1;
                read.insert(v);
            });
        }
    }
    read.retain(|&v| unused(&uses, v));
    for b in &mut f.blocks {
        b.instructions.retain(|i| {
            let id = i.result.id;
            !(dead.contains(&id) || read.contains(&id) && matches!(i.op, Op::Field(..)))
        });
    }
}

impl Body {
    fn resolve(&self, mut v: ValueId) -> ValueId {
        while let Some(&next) = self.aliases.get(&v) {
            v = next;
        }
        v
    }

    fn get(&self, v: ValueId) -> Option<&Instruction> {
        let &(b, at) = self.defs.get(&v)?;
        self.blocks[b][at].as_ref()
    }

    /// The array, the index and the new element of an update.
    fn update(&self, v: ValueId) -> Option<[ValueId; 3]> {
        match self.get(v)?.op {
            Op::Update {
                source,
                index,
                value,
            } => Some([source, self.resolve(index), value]),
            _ => None,
        }
    }

    fn same(&self, i: ValueId, j: ValueId) -> bool {
        let literal = |v| match self.get(v)?.op {
            Op::Literal(Literal::Int(n)) => Some(n),
            _ => None,
        };
        i == j || literal(i).is_some() && literal(i) == literal(j)
    }

    /// Whether this is the element of `array` at `index`.
    fn element(&self, op: &Op, array: ValueId, index: ValueId) -> bool {
        matches!(*op, Op::Index(a, i) if a == array && self.same(self.resolve(i), index))
    }

    /// Join the update at `second` with the one that made its array.
    fn join(&mut self, block: usize, second: usize) -> Option<()> {
        let [b, j, new] = self.update(self.blocks[block][second].as_ref()?.result.id)?;
        let [a, i, old] = self.update(b)?;
        let (home, first) = self.defs[&b];
        if home != block || !self.same(i, j) || !matches!(self.get(new)?.op, Op::Record(_)) {
            return None;
        }
        let Op::Record(fields) = &self.get(old)?.op else {
            return None;
        };
        let fields: BTreeMap<FieldId, ValueId> =
            fields.iter().map(|&(k, v)| (k, self.resolve(v))).collect();
        // The references of the first record come from the element itself. A
        // new one would be dropped before the second update can fail.
        let mut checked = false;
        for (&k, &v) in &fields {
            let Some(x) = self.get(v) else {
                // A parameter.
                if self.heap.contains(&v) {
                    return None;
                }
                continue;
            };
            let kept = match x.op {
                Op::Field(x, from) => {
                    from == k && self.get(x).is_some_and(|x| self.element(&x.op, a, i))
                }
                _ => false,
            };
            if cse::heap(&x.result.ty) && !kept {
                return None;
            }
            checked |= kept;
        }
        let mut before = self.blocks[block][..first].iter().flatten();
        checked |= before.any(|x| self.element(&x.op, a, i));
        // All that may see the first result is in between: reads of the same
        // element, of which only fields are used.
        let mut elements = BTreeMap::new();
        let mut reads = vec![];
        for at in first + 1..second {
            let Some(x) = &self.blocks[block][at] else {
                continue;
            };
            match x.op {
                _ if self.element(&x.op, b, i) => {
                    elements.insert(x.result.id, at);
                }
                Op::Field(e, k) if elements.contains_key(&e) => {
                    reads.push((at, *fields.get(&k)?));
                }
                // A record can only run out of memory.
                Op::Record(_) => {}
                _ if !checked && x.op.behavior() != Behavior::Total => return None,
                _ => {}
            }
        }
        let uses = |v: &ValueId| self.uses.get(v).copied().unwrap_or(0);
        if uses(&b) != elements.len() + 1 || elements.keys().map(uses).sum::<usize>() != reads.len()
        {
            return None;
        }
        let span = self.get(b)?.result.span;
        for (at, v) in reads {
            let heap = cse::heap(&self.blocks[block][at].as_ref()?.result.ty);
            if heap {
                // Read the reference from the original element, in place: the
                // native store expects it right in front of the record.
                let op = clone_op(&self.get(v)?.op);
                self.blocks[block][at].as_mut()?.op = op;
            } else {
                let x = self.blocks[block][at].take()?;
                self.aliases.insert(x.result.id, v);
            }
        }
        for at in elements.into_values() {
            self.blocks[block][at] = None;
        }
        self.blocks[block][first] = None;
        let last = self.blocks[block][second].as_mut()?;
        last.result.span = span;
        last.op = Op::Update {
            source: a,
            index: i,
            value: new,
        };
        self.records.push(old);
        Some(())
    }
}
