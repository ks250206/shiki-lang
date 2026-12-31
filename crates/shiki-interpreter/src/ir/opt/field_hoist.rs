//! Reads the scalar fields of a record next to its collection (ADR 0486).
//!
//! `let mut q = s.items; q = q.push(f(x)); S { cap: s.cap, items: q }` keeps
//! `s` until its last field read. The native plan can move `items` out of `s`
//! while only other fields are read later, but not when anything else still
//! sees all of `s`, such as the closure `f` that captured it. `items` then has
//! two owners at the push, which copies it.
//!
//! A read of a scalar field cannot fail, has no effect, and always gives the
//! same value, so it moves up to the read of the collection. `s` and `f` then
//! end before the push. The first heap read and every moved read have the same
//! source, so nothing new stays alive. Only a scalar lives longer.
use super::*;
use crate::ir::{
    IrTy, Program, ValueId,
    core::{Function, Op},
};
use std::collections::{HashMap, HashSet};

pub(super) fn run(p: &mut Program<Function>) -> bool {
    let mut changed = false;
    for f in &mut p.functions {
        changed |= hoist(f);
    }
    changed
}

fn scalar(ty: &IrTy) -> bool {
    !cse::heap(ty)
}

/// Records which something other than a field read sees.
fn seen_whole(f: &Function) -> HashSet<ValueId> {
    let mut out = HashSet::new();
    for b in &f.blocks {
        for i in &b.instructions {
            if !matches!(i.op, Op::Field(..)) {
                visit_op_values(&i.op, |v| {
                    out.insert(v);
                });
            }
        }
        for e in b.terminator.iter().flat_map(|t| cse::edges(&t.kind)) {
            out.extend(&e.args);
        }
    }
    out
}

fn hoist(f: &mut Function) -> bool {
    let whole = seen_whole(f);
    let candidate = |i: &Instruction| match i.op {
        Op::Field(v, _) => cse::heap(&i.result.ty) && whole.contains(&v),
        _ => false,
    };
    if !f.blocks.iter().flat_map(|b| &b.instructions).any(candidate) {
        return false;
    }
    // A handler can run before the instruction which a block would hoist to.
    // Dominance between blocks says nothing about it.
    let handlers = f.blocks.iter().any(|b| b.unwind.is_some());
    let idom = if handlers {
        vec![]
    } else {
        let succ: Vec<Vec<usize>> = f
            .blocks
            .iter()
            .map(|b| match &b.terminator {
                Some(t) => cse::edges(&t.kind).iter().map(|e| e.target.0).collect(),
                None => vec![],
            })
            .collect();
        crate::ir::verify::dominators_of(&succ)
    };
    let below = |a: usize, mut b: usize| loop {
        match idom.get(b).copied().flatten() {
            Some(up) if up == a => return true,
            Some(up) if up != b => b = up,
            _ => return false,
        }
    };
    // The scalar reads of each record, and the first read of its collections.
    let mut anchors: Vec<(usize, usize, ValueId)> = vec![];
    let mut reads: HashMap<ValueId, Vec<(usize, usize)>> = HashMap::new();
    for (b, block) in f.blocks.iter().enumerate() {
        for (at, i) in block.instructions.iter().enumerate() {
            match i.op {
                Op::Field(v, _) if candidate(i) => {
                    let known = |&(a, _, u): &(usize, usize, ValueId)| u == v && a == b;
                    if !anchors.iter().any(known) {
                        anchors.push((b, at, v));
                    }
                }
                Op::Field(v, _) if scalar(&i.result.ty) && whole.contains(&v) => {
                    reads.entry(v).or_default().push((b, at));
                }
                _ => {}
            }
        }
    }
    // Where each moved read goes, and the earlier read which replaces it.
    let mut moved: HashMap<(usize, usize), (usize, usize)> = HashMap::new();
    let mut same: HashMap<ValueId, ValueId> = HashMap::new();
    for &(b, at, v) in &anchors {
        // An anchor below another one finds its reads already moved.
        let mut have: HashMap<usize, ValueId> = HashMap::new();
        for &(c, j) in reads.get(&v).into_iter().flatten() {
            let i = &f.blocks[c].instructions[j];
            let Op::Field(_, k) = i.op else { continue };
            if moved.contains_key(&(c, j)) || same.contains_key(&i.result.id) {
                continue;
            }
            if c == b && j < at {
                have.insert(k.0, i.result.id);
            } else if c == b || below(b, c) {
                match have.get(&k.0) {
                    Some(&first) => {
                        same.insert(i.result.id, first);
                    }
                    None => {
                        have.insert(k.0, i.result.id);
                        moved.insert((c, j), (b, at));
                    }
                }
            }
        }
    }
    // A read right behind its anchor already is where it would go.
    if same.is_empty()
        && moved
            .iter()
            .all(|(&(c, j), &(b, at))| c == b && j == at + 1)
    {
        return false;
    }
    let mut old: Vec<Vec<Option<Instruction>>> = f
        .blocks
        .iter_mut()
        .map(|b| b.instructions.drain(..).map(Some).collect())
        .collect();
    let mut from: Vec<_> = moved.into_iter().collect();
    from.sort_unstable();
    let mut incoming: HashMap<(usize, usize), Vec<Instruction>> = HashMap::new();
    for ((c, j), to) in from {
        incoming.entry(to).or_default().extend(old[c][j].take());
    }
    for (b, (block, old)) in f.blocks.iter_mut().zip(old).enumerate() {
        for (at, i) in old.into_iter().enumerate() {
            let kept = i.filter(|i| !same.contains_key(&i.result.id));
            block.instructions.extend(kept);
            let here = incoming.remove(&(b, at));
            block.instructions.extend(here.into_iter().flatten());
        }
        let to = |v: &mut ValueId| {
            if let Some(&first) = same.get(v) {
                *v = first;
            }
        };
        for i in &mut block.instructions {
            visit_op_values_mut(&mut i.op, to);
        }
        if let Some(t) = &mut block.terminator {
            visit_exit_values_mut(&mut t.kind, to);
        }
    }
    compact_function(f);
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ir::opt::{OptConfig, OptPass, verify_aot};

    /// For each block of `work` which reads the collection of `R`: how many
    /// scalar fields it reads, and whether they all follow that read directly.
    fn reads(work: &str) -> Vec<(usize, bool)> {
        let src = format!(
            "struct R {{ cap: Int, items: Array[Int] }}\nfn see(r: R) -> Int {{ r.items.len() + r.cap }}\n{work}\nfn main() {{ assert work(R {{ cap: 1, items: [1] }}, 0).cap == 1 }}"
        );
        let parsed = shiki_syntax::parse(&src).unwrap();
        let checked = crate::check(&parsed).unwrap();
        let mut core =
            crate::ir::lower_checked_to_core_with(&checked, crate::ir::Extensions::NATIVE).unwrap();
        let config = OptConfig::default().disable(OptPass::Inline);
        let verified = verify_aot(&mut core, &config).unwrap();
        let functions = &verified.program().functions;
        let f = functions
            .iter()
            .find(|f| f.signature.item.name == "work")
            .unwrap();
        let field = |i: &Instruction, heap: bool| {
            matches!(i.op, Op::Field(..)) && cse::heap(&i.result.ty) == heap
        };
        f.blocks
            .iter()
            .filter_map(|b| {
                let at = b.instructions.iter().position(|i| field(i, true))?;
                let all = b.instructions.iter().filter(|i| field(i, false)).count();
                let next = b.instructions[at + 1..]
                    .iter()
                    .take_while(|i| field(i, false));
                Some((all, next.count() == all))
            })
            .collect()
    }

    #[test]
    fn a_later_scalar_read_moves_to_the_read_of_the_collection() {
        // `see` takes the whole record between the two reads.
        assert_eq!(
            reads(
                "fn work(r: R, n: Int) -> R {\nlet mut q = r.items\nq = q.push(see(r) + n)\nR { cap: r.cap, items: q }\n}"
            ),
            [(1, true)]
        );
        // Only field reads see the record. The native plan already takes
        // `items` out of it, so nothing moves.
        assert_eq!(
            reads(
                "fn work(r: R, n: Int) -> R {\nlet mut q = r.items\nq = q.push(n)\nR { cap: r.cap, items: q }\n}"
            ),
            [(1, false)]
        );
    }

    #[test]
    fn repeated_reads_become_one() {
        assert_eq!(
            reads(
                "fn work(r: R, n: Int) -> R {\nlet mut q = r.items\nq = q.push(see(r) + n)\nq = q.push(r.cap)\nR { cap: r.cap, items: q }\n}"
            ),
            [(1, true)]
        );
    }
}
