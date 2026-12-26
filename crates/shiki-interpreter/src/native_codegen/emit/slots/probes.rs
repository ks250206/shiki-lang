//! Map probes on verified Core. Calls still execute at their original sites,
//! with their original transfers, unwind edges and argument evaluation order.
use super::*;
use crate::ir::{opt::cse::pure, seq};
use std::collections::HashMap;

fn prelude(f: &Function) -> Option<&str> {
    let (module, name) = f.signature.item.name.rsplit_once("::")?;
    matches!(module, "<prelude>" | "std::wasmgc_prelude").then_some(name)
}

fn call<'a>(p: &'a Program<Function>, op: &'a Op) -> Option<(&'a str, &'a [ValueId])> {
    let Op::Call {
        target: Callee::Direct(id),
        args,
        ..
    } = op
    else {
        return None;
    };
    Some((prelude(&p.functions[id.0])?, args))
}

#[derive(Default)]
pub(super) struct Probes {
    pub paired: BTreeSet<ValueId>,
    pub slices: BTreeMap<ValueId, i64>,
}

impl Probes {
    pub fn analyze(
        p: &Program<Function>,
        f: &Function,
        plan: &abi::Frame,
        scratch_free: bool,
    ) -> Self {
        let mut out = Self::default();
        if !f
            .blocks
            .iter()
            .flat_map(|b| &b.instructions)
            .any(|inst| matches!(call(p, &inst.op), Some(("map_get" | "string_substring", _))))
        {
            return out;
        }
        let mut substrings = Vec::new();
        // In these prelude bodies the one entry probe dominates both arms
        // of the match, including the callback. A nested call has its own
        // frame. No user function can opt in by using the same short name.
        let update = matches!(
            prelude(f),
            Some("map_update" | "map_upsert" | "map_update_or")
        );
        // Carry the last probe over single-predecessor forward edges only.
        // This covers the arms of update/upsert and the success edge of
        // get(k).unwrap(). A join, loop header or cleanup forgets the probe.
        let mut pred = vec![None; f.blocks.len()];
        let mut blocked = BTreeSet::from([0]);
        for (bi, b) in f.blocks.iter().enumerate() {
            if let Some(handler) = b.unwind {
                blocked.insert(handler.0);
            }
            for e in ir::opt::cse::edges(&b.terminator.as_ref().unwrap().kind) {
                if e.target.0 <= bi || pred[e.target.0].replace(bi).is_some() {
                    blocked.insert(e.target.0);
                }
            }
        }
        let mut outgoing = vec![None; f.blocks.len()];
        for (bi, block) in f.blocks.iter().enumerate() {
            let mut read = pred[bi]
                .filter(|_| !blocked.contains(&bi))
                .and_then(|i| outgoing[i]);
            let mut writes = Vec::new();
            for inst in &block.instructions {
                let id = inst.result.id;
                match call(p, &inst.op) {
                    Some(("string_substring", [_, _, _]))
                        if plan.values[&id] == Repr::NicheOption =>
                    {
                        substrings.push(id);
                    }
                    Some(("map_get", &[m, k])) if scratch_free => {
                        read = Some((m, k, id));
                    }
                    Some(("map_insert" | "map_put", &[m, k, _])) if scratch_free => {
                        if let Some((map, key, get)) = read
                            && map == m
                        {
                            if key == k {
                                out.paired.extend([get, id]);
                            } else {
                                writes.push((key, k, get, id));
                            }
                        }
                        read = None;
                    }
                    // Leave arbitrary effectful expressions unfused. The
                    // update prelude explicitly calls its callback here,
                    // in order, with the original map still live.
                    _ if !update && inst.op.behavior() == ir::core::Behavior::Effectful => {
                        read = None;
                    }
                    _ => {}
                }
            }
            outgoing[bi] = read;
            if !writes.is_empty() {
                // Repeated scalar expressions such as i % 997 have distinct
                // IDs. Only deterministic operations share a class. Calls
                // (including two calls with identical arguments) never do.
                let mut known = HashMap::new();
                let mut classes = HashMap::new();
                for inst in &block.instructions {
                    if let Some(op) = pure(&inst.op) {
                        let id = inst.result.id;
                        let args: Vec<_> = seq::operands(&inst.op)
                            .into_iter()
                            .map(|v| classes.get(&v).copied().unwrap_or(v))
                            .collect();
                        classes.insert(id, *known.entry((op, args)).or_insert(id));
                    }
                }
                for (a, b, get, put) in writes {
                    if classes.get(&a).unwrap_or(&a) == classes.get(&b).unwrap_or(&b) {
                        out.paired.extend([get, put]);
                    }
                }
            }
        }
        if !substrings.is_empty() {
            out.slice_keys(p, f, plan, substrings);
        }
        out
    }

    // Follow only the explicit Option/WgOr projections and plain SSA
    // forwarding jumps. Any other consumer (including an escaping value,
    // a closure capture or the value argument of insert) requires text_part.
    fn slice_keys(
        &mut self,
        p: &Program<Function>,
        f: &Function,
        plan: &abi::Frame,
        substrings: Vec<ValueId>,
    ) {
        #[derive(Clone, Copy)]
        enum Use {
            Key,
            Forward(ValueId),
            Unwrap(ValueId),
            Escape,
        }
        let mut uses: HashMap<ValueId, Vec<Use>> = HashMap::new();
        for block in &f.blocks {
            for inst in &block.instructions {
                let callee = call(p, &inst.op);
                for (i, v) in seq::operands(&inst.op).into_iter().enumerate() {
                    let kind = match (callee, i) {
                        (Some(("option_unwrap", [_])), 0) => Use::Unwrap(inst.result.id),
                        (
                            Some((
                                "map_get" | "map_insert" | "map_update" | "map_upsert"
                                | "map_update_or" | "map_remove",
                                _,
                            )),
                            1,
                        ) => Use::Key,
                        _ => Use::Escape,
                    };
                    uses.entry(v).or_default().push(kind);
                }
            }
            let exit = &block.terminator.as_ref().unwrap().kind;
            match exit {
                Exit::Jump(e) => {
                    for (&v, param) in e.args.iter().zip(&f.blocks[e.target.0].params) {
                        uses.entry(v).or_default().push(Use::Forward(param.id));
                    }
                }
                Exit::Switch { value, cases, .. } => {
                    // Only follow Some(String) or WgOk(String). The error
                    // payload has no reference to the source text.
                    let success = usize::from(plan.values[value] == Repr::NicheOption);
                    let next = cases
                        .iter()
                        .find(|c| c.variant.0 == success)
                        .and_then(|c| f.blocks[c.edge.target.0].params.first())
                        .filter(|d| d.ty == IrTy::String);
                    uses.entry(*value)
                        .or_default()
                        .push(next.map_or(Use::Escape, |d| Use::Forward(d.id)));
                    for v in seq::exit_uses(exit).into_iter().skip(1) {
                        uses.entry(v).or_default().push(Use::Escape);
                    }
                }
                _ => {
                    for v in seq::exit_uses(exit) {
                        uses.entry(v).or_default().push(Use::Escape);
                    }
                }
            }
        }
        'source: for id in substrings {
            let mut todo = vec![id];
            let mut seen = BTreeSet::new();
            let mut unwraps = vec![];
            let mut key = false;
            while let Some(v) = todo.pop() {
                if !seen.insert(v) {
                    continue;
                }
                for u in uses.get(&v).into_iter().flatten() {
                    match *u {
                        Use::Key => key = true,
                        Use::Forward(w) => todo.push(w),
                        Use::Unwrap(w) => {
                            unwraps.push(w);
                            todo.push(w);
                        }
                        Use::Escape => continue 'source,
                    }
                }
            }
            if key {
                self.slices.insert(id, 10);
                self.slices.extend(unwraps.into_iter().map(|w| (w, 11)));
            }
        }
    }
}
