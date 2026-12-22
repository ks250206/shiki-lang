//! Exhaustive bounded path replay. Each bit selects a branch or injects
//! failure. No arithmetic or external runtime is executed.
use super::*;
use crate::ir::{FnId, ValueId};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Default)]
pub struct Trace {
    pub allocations: usize,
    pub retains: usize,
    pub releases: usize,
    pub trapped: bool,
    pub dropped: Vec<(FnId, ValueId)>,
    pub executed: Vec<(FnId, ValueId)>,
    /// Objects built in the storage of a dead owner (#617).
    pub reused: usize,
    /// Tokens whose storage no constructor took.
    pub abandoned: usize,
}
type Check<T> = Result<T, &'static str>;
type Object = usize;
#[derive(Default)]
struct Heap(Vec<(usize, Vec<Object>)>);
impl Heap {
    fn alloc(&mut self, children: Vec<Object>, trace: &mut Trace) -> Object {
        trace.allocations += 1;
        self.0.push((1, children));
        self.0.len() - 1
    }
    fn read(&self, id: Object) -> Check<()> {
        if self.0[id].0 == 0 {
            Err("use after release")
        } else {
            Ok(())
        }
    }
    fn retain(&mut self, id: Object, trace: &mut Trace) -> Check<()> {
        self.read(id)?;
        self.0[id].0 += 1;
        trace.retains += 1;
        Ok(())
    }
    fn release(&mut self, id: Object, trace: &mut Trace) -> Check<()> {
        let mut pending = vec![id];
        while let Some(id) = pending.pop() {
            let (count, children) = &mut self.0[id];
            *count = count.checked_sub(1).ok_or("double release")?;
            trace.releases += 1;
            if *count == 0 {
                pending.append(children)
            }
        }
        Ok(())
    }
    fn unique(&mut self, id: Object, trace: &mut Trace) -> Check<Object> {
        self.read(id)?;
        if self.0[id].0 == 1 {
            return Ok(id);
        }
        let children = self.0[id].1.clone();
        for &child in &children {
            self.retain(child, trace)?
        }
        self.release(id, trace)?;
        Ok(self.alloc(children, trace))
    }
}
type Slots = BTreeMap<ValueId, (Object, bool)>;
/// Reuse tokens by slot. `None` is a token whose owner was not unique.
type Tokens = BTreeMap<ValueId, Option<Object>>;
#[derive(Default)]
struct Run {
    heap: Heap,
    trace: Trace,
    bits: Vec<bool>,
    cursor: usize,
    blocks: usize,
}
impl Run {
    fn choose(&mut self) -> bool {
        if self.cursor == self.bits.len() {
            self.bits.push(false)
        }
        self.cursor += 1;
        self.bits[self.cursor - 1]
    }
    fn apply(
        &mut self,
        f: FnId,
        slots: &mut Slots,
        actions: &[Action],
    ) -> Check<Vec<(Object, bool)>> {
        let mut out = vec![];
        for &action in actions {
            let v = match action {
                Action::Move(v)
                | Action::Retain(v)
                | Action::Release(v)
                | Action::Borrow(v)
                | Action::EnsureUnique(v) => v,
            };
            let &(id, owned) = slots.get(&v).ok_or("missing or consumed reference")?;
            self.heap.read(id)?;
            match action {
                Action::Retain(_) => {
                    self.heap.retain(id, &mut self.trace)?;
                    out.push((id, true))
                }
                Action::Borrow(_) => out.push((id, false)),
                _ if !owned => return Err("consumed borrow"),
                Action::Move(_) => {
                    slots.remove(&v);
                    out.push((id, true))
                }
                Action::Release(_) => {
                    slots.remove(&v);
                    self.trace.dropped.push((f, v));
                    self.heap.release(id, &mut self.trace)?
                }
                Action::EnsureUnique(_) => {
                    slots.insert(v, (self.heap.unique(id, &mut self.trace)?, true));
                }
            }
        }
        Ok(out)
    }
    /// The dead owner in `v` becomes an empty shell. A bit also covers an
    /// incompatible layout, which must fall back like a shared owner.
    fn acquire(&mut self, slots: &mut Slots, tokens: &mut Tokens, v: ValueId) -> Check<bool> {
        let (id, owned) = slots.remove(&v).ok_or("missing reuse owner")?;
        if !owned {
            return Err("reuse of a borrow");
        }
        self.heap.read(id)?;
        let unique = self.heap.0[id].0 == 1 && self.choose();
        if unique {
            for child in std::mem::take(&mut self.heap.0[id].1) {
                self.heap.release(child, &mut self.trace)?;
            }
        } else {
            self.heap.release(id, &mut self.trace)?;
        }
        if tokens.insert(v, unique.then_some(id)).is_some() {
            return Err("duplicate reuse token");
        }
        Ok(unique)
    }
    fn abandon(&mut self, tokens: &mut Tokens, ids: &[ValueId], unwind: bool) -> Check<()> {
        for v in ids {
            match tokens.remove(v) {
                Some(Some(id)) => {
                    self.trace.abandoned += 1;
                    self.heap.release(id, &mut self.trace)?;
                }
                // The failure list also names tokens of other steps.
                None if !unwind => return Err("missing reuse token"),
                _ => {}
            }
        }
        if unwind && !tokens.is_empty() {
            return Err("leaked reuse token");
        }
        Ok(())
    }
    // Edges into a handler and switch payload projections retain an
    // independent owner before the interrupted block drops its references.
    fn retain_inputs(&mut self, slots: &Slots, ids: &[ValueId]) -> Check<Vec<(Object, bool)>> {
        ids.iter()
            .map(|id| {
                let object = slots.get(id).ok_or("missing live input")?.0;
                self.heap.retain(object, &mut self.trace)?;
                Ok((object, true))
            })
            .collect()
    }
    fn finish(&mut self, f: FnId, slots: &mut Slots, actions: &[Action]) -> Check<()> {
        if !self.apply(f, slots, actions)?.is_empty() || slots.values().any(|s| s.1) {
            return Err("unbalanced cleanup");
        }
        Ok(())
    }
    fn call(
        &mut self,
        p: &Plan,
        f: FnId,
        mut args: Vec<(Object, bool)>,
        depth: usize,
    ) -> Check<Option<Vec<(Object, bool)>>> {
        if depth >= 32 {
            return Err("verification call bound");
        }
        let frame = &p.functions[f.0];
        if frame.declaration || frame.blocks.is_empty() {
            return Err("declaration call");
        }
        let entry = &frame.blocks[0].inputs;
        let mut pins = std::collections::BTreeSet::new();
        for ((&v, &mode), &(_, owned)) in entry
            .iter()
            .zip(frame.params.iter().filter(|m| **m != PassMode::Immediate))
            .zip(&args)
        {
            if mode == PassMode::Own && !owned && frame.rc_elision && frame.read_only.contains(&v) {
                pins.insert(v);
            } else if owned != (mode == PassMode::Own) {
                return Err("argument ownership");
            }
        }
        // A conditional slot holds either an owned reference or a pin for
        // the whole call. Frame cleanup clears a pin without decrementing it.
        // An acquire already released its owner.
        let cleanup = |actions: &[Action], spent: &BTreeSet<ValueId>| {
            actions
                .iter()
                .copied()
                .filter(
                    |a| !matches!(a, Action::Release(v) if pins.contains(v) || spent.contains(v)),
                )
                .collect::<Vec<_>>()
        };
        let unwind = |run: &mut Self, slots: &Slots, inputs: &[ValueId]| {
            inputs
                .iter()
                .map(|v| {
                    if pins.contains(v) {
                        slots.get(v).copied().ok_or("missing unwind pin")
                    } else {
                        Ok(run.retain_inputs(slots, &[*v])?[0])
                    }
                })
                .collect::<Check<Vec<_>>>()
        };
        let mut index = 0;
        let mut tokens = Tokens::new();
        'blocks: loop {
            self.blocks += 1;
            if self.blocks > 256 {
                return Err("verification block bound");
            }
            let b = &frame.blocks[index];
            if args.len() != b.inputs.len()
                || (index != 0
                    && args
                        .iter()
                        .zip(&b.inputs)
                        .any(|(a, v)| !a.1 && !pins.contains(v)))
            {
                return Err("block inputs");
            }
            let mut slots: Slots = b.inputs.iter().copied().zip(args).collect();
            if !tokens
                .keys()
                .eq(b.tokens.iter().map(|t| &t.slot).collect::<BTreeSet<_>>())
            {
                return Err("block reuse tokens");
            }
            let mut spent = BTreeSet::new();
            if index == 0 && self.choose() {
                self.finish(f, &mut slots, &cleanup(&frame.entry_failure, &spent))?;
                return Ok(None);
            }
            for s in &b.steps {
                self.trace.executed.push((f, s.result));
                let result = match s.kind {
                    Kind::Call(callee) => {
                        let incoming = self.apply(f, &mut slots, &s.args)?;
                        for action in &s.args {
                            if let Action::Borrow(v) = action
                                && !slots.contains_key(v)
                            {
                                return Err("borrowed owner moved into call");
                            }
                        }
                        self.call(p, callee, incoming, depth + 1)?
                    }
                    Kind::Closure | Kind::Dyn(_) => {
                        // The concrete target is unknown. Model the ABI at
                        // its boundary, including failure after taking Own.
                        for (id, owned) in self.apply(f, &mut slots, &s.args)? {
                            if owned {
                                self.heap.release(id, &mut self.trace)?;
                            }
                        }
                        if self.choose() {
                            None
                        } else if frame.values[&s.result].mode(false) == PassMode::Own {
                            Some(vec![(self.heap.alloc(vec![], &mut self.trace), true)])
                        } else {
                            Some(vec![])
                        }
                    }
                    Kind::Project { checked: true } if self.choose() => None,
                    Kind::Project { .. } => {
                        self.apply(f, &mut slots, &s.args)?;
                        // Keep the whole backing object as a conservative
                        // witness for the projection's lifetime.
                        Some(if frame.values[&s.result].mode(false) == PassMode::Own {
                            self.retain_inputs(&slots, &s.operands)?
                        } else {
                            vec![]
                        })
                    }
                    Kind::Read => {
                        self.apply(f, &mut slots, &s.args)?;
                        // Every read can fail, as in `verify_plan`.
                        // Borrowing the inputs does not imply a scalar result.
                        // Intrinsics such as dense.filled produce a new owner.
                        if self.choose() {
                            None
                        } else if frame.values[&s.result].mode(false) == PassMode::Immediate {
                            Some(vec![])
                        } else {
                            Some(vec![(self.heap.alloc(vec![], &mut self.trace), true)])
                        }
                    }
                    Kind::Checked | Kind::Allocate if self.choose() => None,
                    Kind::Allocate
                        if frame.values[&s.result].mode(false) == PassMode::Immediate =>
                    {
                        Some(vec![])
                    }
                    Kind::Allocate => {
                        let fields = self.apply(f, &mut slots, &s.args)?;
                        if fields.iter().any(|a| !a.1) {
                            return Err("escaping borrow");
                        }
                        let children = fields.into_iter().map(|a| a.0).collect();
                        let token = match s.consume {
                            Some(v) => tokens.remove(&v).ok_or("missing reuse token")?,
                            None => None,
                        };
                        let id = if let Some(id) = token {
                            if self.heap.0[id].0 != 1 || !self.heap.0[id].1.is_empty() {
                                return Err("reuse of live storage");
                            }
                            self.trace.reused += 1;
                            self.heap.0[id].1 = children;
                            id
                        } else {
                            self.heap.alloc(children, &mut self.trace)
                        };
                        Some(vec![(id, true)])
                    }
                    _ => Some(vec![]),
                };
                let Some(result) = result else {
                    self.abandon(&mut tokens, &b.abandon, true)?;
                    if let Some(h) = b.unwind {
                        index = h.0;
                        args = unwind(self, &slots, &frame.blocks[index].inputs)?;
                        self.finish(f, &mut slots, &cleanup(&s.failure, &spent))?;
                        continue 'blocks;
                    }
                    self.finish(f, &mut slots, &cleanup(&s.failure, &spent))?;
                    return Ok(None);
                };
                if result.len() != usize::from(frame.values[&s.result].mode(false) == PassMode::Own)
                {
                    return Err("result arity");
                }
                if let Some(&value) = result.first() {
                    slots.insert(s.result, value);
                }
                if let Some(t) = s.acquire {
                    self.acquire(&mut slots, &mut tokens, t.slot)?;
                    spent.insert(t.slot);
                }
            }
            let mut choice = 0;
            while choice + 1 < b.exits.len() && self.choose() {
                choice += 1;
            }
            let e = &b.exits[choice];
            if let (Destination::Trap, Some(h)) = (e.target, b.unwind) {
                index = h.0;
                args = unwind(self, &slots, &frame.blocks[index].inputs)?;
                self.abandon(&mut tokens, &b.abandon, true)?;
                self.finish(f, &mut slots, &cleanup(&e.cleanup, &spent))?;
                continue;
            }
            self.abandon(&mut tokens, &e.abandon, false)?;
            args = vec![];
            let steal = e.projected > 0 && e.acquire.iter().any(|t| Some(t.slot) == b.selector);
            if e.projected > 0 && !steal {
                let selector = b.selector.ok_or("missing switch owner")?;
                args = self.retain_inputs(&slots, &vec![selector; e.projected])?;
            }
            for t in &e.acquire {
                self.acquire(&mut slots, &mut tokens, t.slot)?;
                spent.insert(t.slot);
            }
            if steal {
                // The payload survives its owner, moved or retained. Its
                // fields are unknown here: use one new witness for each.
                for _ in 0..e.projected {
                    self.heap.0.push((1, vec![]));
                    args.push((self.heap.0.len() - 1, true));
                }
            }
            for (i, &action) in e.args.iter().enumerate() {
                if i >= e.explicit
                    && let Action::Move(v) = action
                    && pins.contains(&v)
                {
                    args.push(slots.remove(&v).ok_or("missing implicit pin")?);
                } else {
                    args.extend(self.apply(f, &mut slots, &[action])?);
                }
            }
            self.finish(f, &mut slots, &cleanup(&e.cleanup, &spent))?;
            match e.target {
                Destination::Block(id) => index = id.0,
                Destination::Trap => return Ok(None),
                Destination::Return => {
                    if args.len() != usize::from(frame.result == PassMode::Own)
                        || args.iter().any(|a| !a.1)
                    {
                        return Err("return ownership");
                    }
                    return Ok(Some(args));
                }
            }
        }
    }
}

/// Supply one external object per heap parameter and consume the final result.
/// Incomplete exploration (loops, recursion, path budget) is always an error.
pub fn verify_paths(p: &Plan, entry: FnId, budget: usize) -> Check<Vec<Trace>> {
    let frame = p.functions.get(entry.0).ok_or("unknown entry")?;
    let mut bits = vec![];
    let mut traces = vec![];
    loop {
        if traces.len() >= budget {
            return Err("verification path bound");
        }
        let mut run = Run {
            bits,
            ..Run::default()
        };
        let mut args = vec![];
        let mut roots = vec![];
        for &mode in &frame.params {
            if mode != PassMode::Immediate {
                let id = run.heap.alloc(vec![], &mut run.trace);
                args.push((id, mode == PassMode::Own));
                if mode == PassMode::Borrow {
                    roots.push(id)
                }
            }
        }
        if let Some(result) = run.call(p, entry, args, 0)? {
            roots.extend(result.into_iter().map(|a| a.0));
        } else {
            run.trace.trapped = true
        }
        for id in roots {
            run.heap.release(id, &mut run.trace)?
        }
        if run.heap.0.iter().any(|a| a.0 != 0) {
            return Err("leaked reference");
        }
        traces.push(run.trace);
        bits = run.bits;
        let Some(i) = bits.iter().rposition(|b| !*b) else {
            return Ok(traces);
        };
        bits.truncate(i + 1);
        bits[i] = true;
    }
}

#[test]
fn last_use_does_not_imply_unique() {
    let mut run = Run::default();
    let id = run.heap.alloc(vec![], &mut run.trace);
    run.heap.retain(id, &mut run.trace).unwrap();
    let v = ValueId(0);
    let mut slots = Slots::from([(v, (id, true))]);
    run.apply(FnId(0), &mut slots, &[Action::EnsureUnique(v)])
        .unwrap();
    assert_ne!(slots[&v].0, id);
    run.finish(FnId(0), &mut slots, &[Action::Release(v)])
        .unwrap();
    run.heap.release(id, &mut run.trace).unwrap();
    assert!(run.heap.read(id).is_err());
    assert!(run.heap.release(id, &mut run.trace).is_err());
}
