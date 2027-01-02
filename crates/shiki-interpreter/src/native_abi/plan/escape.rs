//! ADR 0425. A pin is a property of an entire use chain, not of a type.
//! Propagate unsafe uses backwards, including through recursive components.
//! Only the direct convention can keep a pin across an explicit phi. The
//! Slot interpreter's more restrictive conditional entry pins stay separate.
use super::*;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EscapeSummary {
    /// Heap parameters whose entire transitive use is read-only and confined
    /// to this synchronous invocation. Does not prove unique ownership.
    pub non_escaping: Set,
    /// Values backed by those caller pins on *every* incoming path.
    pub pinned: Set,
}

pub(in crate::native_abi) fn summaries(
    funcs: &[core::Function],
    plans: &[Frame],
) -> Vec<EscapeSummary> {
    type Node = (usize, ValueId);
    let mut users = BTreeMap::<Node, Vec<Node>>::new();
    let mut bad = Vec::new();
    let mut result = vec![EscapeSummary::default(); funcs.len()];
    let mut sources = BTreeMap::<Node, Vec<ValueId>>::new();
    for (n, (f, plan)) in funcs.iter().zip(plans).enumerate() {
        let heap = |v: &ValueId| {
            plan.values
                .get(v)
                .is_some_and(|r| r.mode(false) == PassMode::Own)
        };
        if f.declaration.is_some() {
            continue;
        }
        let boundary = !plan.boundaries.is_empty()
            || f.lifted.is_some()
            || f.signature.effects != Effects::default()
            || f.blocks.iter().any(|b| {
                b.instructions
                    .iter()
                    .any(|i| matches!(i.op, Op::Perform(..) | Op::Handle(..) | Op::HandleGroup(..)))
            });
        #[cfg(not(target_family = "wasm"))]
        let boundary = boundary || f.parallel_leaf();
        for (d, param) in f.blocks[0].params.iter().zip(&f.signature.params) {
            if heap(&d.id) {
                if boundary || param.local {
                    bad.push((n, d.id));
                } else {
                    result[n].non_escaping.insert(d.id);
                }
            }
        }
        for b in &f.blocks {
            for i in &b.instructions {
                let args = seq::operands(&i.op);
                for (k, &v) in args.iter().enumerate().filter(|(_, v)| heap(v)) {
                    let from = (n, v);
                    match &i.op {
                        Op::Length(_) | Op::ByteLength(_) | Op::IsVariant(..) => (),
                        Op::Intrinsic(op, _)
                            if matches!(
                                op.name(),
                                "str.byte"
                                    | "value.eq"
                                    | "value.cmp"
                                    | "dense.len"
                                    | "dense.at"
                                    | "dense.valid_utf8"
                            ) => {}
                        Op::Field(..) | Op::Index(..) | Op::View { .. } => {
                            if heap(&i.result.id) {
                                users.entry((n, i.result.id)).or_default().push(from);
                                sources.insert((n, i.result.id), vec![v]);
                            }
                        }
                        Op::Call {
                            target: Callee::Direct(id),
                            ..
                        } if !plans[id.0].declaration
                            && args.iter().filter(|&&w| w == v).count() == 1 =>
                        {
                            let to = funcs[id.0].blocks[0].params[k].id;
                            users.entry((id.0, to)).or_default().push(from);
                        }
                        _ => bad.push(from),
                    }
                }
            }
            let t = &b.terminator.as_ref().unwrap().kind;
            if let Exit::Return(v) = t
                && heap(v)
            {
                bad.push((n, *v));
            }
            for e in opt::cse::edges(t) {
                let ps = &f.blocks[e.target.0].params;
                let offset = ps.len() - e.args.len();
                for (j, d) in ps.iter().enumerate().filter(|(_, d)| heap(&d.id)) {
                    let v = if j < offset {
                        let Exit::Switch { value, .. } = t else {
                            unreachable!()
                        };
                        *value
                    } else {
                        e.args[j - offset]
                    };
                    users.entry((n, d.id)).or_default().push((n, v));
                    sources.entry((n, d.id)).or_default().push(v);
                }
            }
        }
    }
    let mut rejected = BTreeSet::new();
    while let Some(key) = bad.pop() {
        if rejected.insert(key) {
            result[key.0].non_escaping.remove(&key.1);
            bad.extend(users.remove(&key).unwrap_or_default());
        }
    }
    for r in &mut result {
        r.pinned.clone_from(&r.non_escaping);
    }
    // Least fixed point. A phi may merge different caller pins but never
    // a local allocation, even on a back edge or an exceptional path.
    let mut pending = BTreeMap::<Node, Vec<ValueId>>::new();
    for (&(n, dst), args) in &sources {
        for &v in args {
            pending.entry((n, v)).or_default().push(dst);
        }
    }
    let mut work: Vec<Node> = result
        .iter()
        .enumerate()
        .flat_map(|(n, r)| r.pinned.iter().map(move |&v| (n, v)))
        .collect();
    while let Some(key @ (n, _)) = work.pop() {
        for dst in pending.remove(&key).unwrap_or_default() {
            if sources[&(n, dst)]
                .iter()
                .all(|v| result[n].pinned.contains(v))
                && result[n].pinned.insert(dst)
            {
                work.push((n, dst));
            }
        }
    }
    // The parameters behind a tail edge get the next arguments from this
    // activation, so the steps above never reach them. As the arguments of a
    // real call they would be pins again. Hence take the greatest fixed point:
    // every value comes from one that existed before it, and the first ones
    // are parameters of the caller (#1266).
    for (n, f) in funcs.iter().enumerate() {
        let tail =
            |b: &core::BasicBlock| matches!(b.terminator.as_ref().unwrap().kind, Exit::TailJump(_));
        if !f.blocks.iter().any(tail) || result[n].pinned.is_empty() {
            continue;
        }
        let sources: Vec<_> = sources
            .range((n, ValueId(0))..(n + 1, ValueId(0)))
            .map(|(&(_, dst), from)| (dst, from))
            .collect();
        let mut pinned = result[n].pinned.clone();
        pinned.extend(sources.iter().map(|(dst, _)| dst));
        loop {
            let before = pinned.len();
            for (dst, from) in &sources {
                if !from.iter().all(|v| pinned.contains(v)) {
                    pinned.remove(dst);
                }
            }
            if pinned.len() == before {
                break;
            }
        }
        result[n].pinned = pinned;
    }
    result
}
