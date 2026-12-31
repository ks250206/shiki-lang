//! Collection updates that the finished plan leaves with a second owner
//! (#1123, ADR 0477), for `shiki build --explain`.
//!
//! The source analysis (ADR 0105) sees one function at a time and names
//! variables. The plan also knows elements, captures, inlined calls and
//! generic instances, and which of the reads it turned into takes.
use super::*;
use crate::{Unsupported, ir::seq::operands};
use shiki_syntax::Span;
use std::collections::VecDeque;

/// An update of a collection which was read out of a container.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pin {
    pub update: Span,
    /// The read which gave the collection its second owner.
    pub read: Span,
    /// Whether `read` covers only the index of an element read.
    pub indexed: bool,
    /// How many containers out from the collection the second owner is: 1 is
    /// `rs[i]` for a read of `rs[i].items`, and 2 is `rs`.
    pub depth: usize,
    /// The next use of the container, or of a closure or value that holds it.
    /// `None` if no such use follows, so the update runs in place.
    pub next: Option<Span>,
}

struct Site<'a> {
    program: &'a Program<Function>,
    f: &'a Function,
    /// The operation and the position of every instruction.
    at: HashMap<ValueId, (usize, usize)>,
    /// The arguments which each block parameter can receive.
    from: HashMap<ValueId, Vec<ValueId>>,
}

/// The collection which an operation updates in place if it can.
fn updated(p: &Program<Function>, op: &Op) -> Option<ValueId> {
    match op {
        Op::Push(source, _) => Some(*source),
        _ => write(p, op).map(|(source, ..)| source),
    }
}

/// The operands which stay reachable from the result.
fn held(op: &Op) -> Vec<ValueId> {
    match op {
        Op::Push(_, v) | Op::Update { value: v, .. } => vec![*v],
        Op::Environment(..) | Op::Closure(..) | Op::Record(_) | Op::Variant(..) | Op::Array(_) => {
            operands(op)
        }
        _ => vec![],
    }
}

impl<'a> Site<'a> {
    fn new(program: &'a Program<Function>, f: &'a Function) -> Self {
        let mut at = HashMap::new();
        let mut from: HashMap<_, Vec<_>> = HashMap::new();
        for (b, block) in f.blocks.iter().enumerate() {
            for (i, inst) in block.instructions.iter().enumerate() {
                at.insert(inst.result.id, (b, i));
            }
            for e in successors(block) {
                let params = &f.blocks[e.target.0].params;
                let payload = params.len() - e.args.len();
                for (d, &v) in params[payload..].iter().zip(&e.args) {
                    from.entry(d.id).or_default().push(v);
                }
            }
        }
        Self {
            program,
            f,
            at,
            from,
        }
    }

    fn instruction(&self, v: ValueId) -> Option<(usize, usize, &'a Instruction)> {
        let &(b, i) = self.at.get(&v)?;
        Some((b, i, &self.f.blocks[b].instructions[i]))
    }

    /// The value which a block parameter always receives.
    fn root(&self, mut v: ValueId) -> ValueId {
        // Parameters of a loop can only give each other a value.
        for _ in 0..self.from.len() {
            match self.from.get(&v).map(Vec::as_slice) {
                Some([first, rest @ ..]) if rest.iter().all(|v| v == first) => v = *first,
                _ => break,
            }
        }
        v
    }

    /// The other names of `v`. After `let mut rs = xs; let snap = rs`, one of
    /// them can be a block parameter with an owner of its own.
    fn aliases(&self, v: ValueId) -> Vec<ValueId> {
        let root = self.root(v);
        let mut out: Vec<_> = self.from.keys().copied().chain([root]).collect();
        out.retain(|&d| d != v && self.root(d) == root);
        out.sort();
        out
    }

    /// `v` and everything that holds it.
    fn holders(&self, v: ValueId) -> BTreeSet<ValueId> {
        let mut out = BTreeSet::from([v]);
        loop {
            let before = out.len();
            for i in self.f.blocks.iter().flat_map(|b| &b.instructions) {
                if held(&i.op).iter().any(|v| out.contains(v)) {
                    out.insert(i.result.id);
                }
            }
            if out.len() == before {
                return out;
            }
        }
    }

    /// The first later use of `v` or of anything that holds it, outside of
    /// `own` if given. A new definition of `v` ends the search.
    fn next(&self, from: (usize, usize), v: ValueId, own: Option<Span>) -> Option<Span> {
        let outside =
            |s: Span| own.is_none_or(|o| s.file != o.file || s.end <= o.start || s.start >= o.end);
        let holders = self.holders(v);
        let mut todo = VecDeque::from([(from.0, from.1 + 1)]);
        let mut seen = BTreeSet::new();
        'blocks: while let Some((b, start)) = todo.pop_front() {
            let block = &self.f.blocks[b];
            for i in &block.instructions[start.min(block.instructions.len())..] {
                // Building another holder is not yet a use.
                let builds = !held(&i.op).is_empty() && holders.contains(&i.result.id);
                let sees = !builds && operands(&i.op).iter().any(|v| holders.contains(v));
                if sees && outside(i.result.span) {
                    return Some(i.result.span);
                }
                if i.result.id == v {
                    continue 'blocks;
                }
            }
            if let Some(t) = &block.terminator {
                if crate::ir::seq::exit_uses(&t.kind)
                    .iter()
                    .any(|v| holders.contains(v))
                    && outside(t.span)
                {
                    return Some(t.span);
                }
                for e in edges(&t.kind) {
                    let next = e.target.0;
                    let ends = self.f.blocks[next].params.iter().any(|d| d.id == v);
                    if !ends && seen.insert(next) {
                        todo.push_back((next, 0));
                    }
                }
            }
        }
        None
    }

    /// Every read that `v` may come from, without passing through an update.
    fn reads(&self, v: ValueId) -> Vec<ValueId> {
        let (mut out, mut todo, mut seen) = (vec![], vec![v], BTreeSet::new());
        while let Some(v) = todo.pop() {
            if !seen.insert(v) {
                continue;
            }
            match self.instruction(v) {
                Some((.., i)) => {
                    if let Some(Access::Field(..) | Access::Entry(..)) = access(self.program, &i.op)
                    {
                        out.push(v);
                    }
                }
                None => todo.extend(self.from.get(&v).into_iter().flatten()),
            }
        }
        out.sort();
        out
    }

    fn pin(&self, frame: &Frame, at: (usize, usize), source: ValueId) -> Vec<Pin> {
        let update = self.f.blocks[at.0].instructions[at.1].result.span;
        let mut out = vec![];
        for read in self.reads(source) {
            let Some((b, i, first)) = self.instruction(read) else {
                continue;
            };
            // `rs[i].items .= push(x)` uses `rs[i]` once more to build the new
            // element. That says little, so any later use comes first.
            let own = (update.file == first.result.span.file).then_some(Span {
                file: update.file,
                start: update.start.min(first.result.span.start),
                end: update.end.max(first.result.span.end),
            });
            let mut pin = Pin {
                update,
                read: first.result.span,
                indexed: matches!(access(self.program, &first.op), Some(Access::Entry(..))),
                depth: 1,
                next: None,
            };
            // `rs[i].items` also shares its array with the element in `rs`.
            let mut names = vec![read];
            let mut step = Some((b, i, first));
            let mut depth = 1;
            loop {
                let later = |own| names.iter().find_map(|&v| self.next(at, v, own));
                if let Some(next) = later(own) {
                    pin.next = Some(next);
                    pin.depth = depth;
                    break;
                }
                if pin.next.is_none() {
                    pin.next = later(None);
                    pin.depth = depth;
                }
                let Some((b, i, inst)) = step else { break };
                let Some(Access::Field(container, _) | Access::Entry(container, _)) =
                    access(self.program, &inst.op)
                else {
                    break;
                };
                // A take leaves the container without the collection, but only
                // under this name.
                names = self.aliases(container);
                if !frame.blocks[b].steps[i].take {
                    names.insert(0, container);
                }
                depth += usize::from(inst.result.id != read);
                step = self.instruction(container);
            }
            out.push(pin);
        }
        out
    }
}

/// Every update of a collection that was read out of a record or another
/// collection, in program order, for the plan that code generation uses.
pub fn pins(program: &Verified<'_>) -> Result<Vec<Pin>, Unsupported> {
    let mut plan = lower(program)?;
    elide_rc(&mut plan);
    plan_moves(program, &mut plan);
    let p = program.program();
    let mut out = vec![];
    for (f, frame) in p.functions.iter().zip(&plan.functions) {
        if frame.declaration {
            continue;
        }
        let site = Site::new(p, f);
        for (b, block) in f.blocks.iter().enumerate() {
            for (i, inst) in block.instructions.iter().enumerate() {
                if let Some(source) = updated(p, &inst.op) {
                    out.extend(site.pin(frame, (b, i), source));
                }
            }
        }
    }
    Ok(out)
}
