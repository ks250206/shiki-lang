//! Scalarize closed components of Native EnumSet operations. At an unknown
//! boundary (including display, iteration or a user call) keep the whole
//! connected component in its ordinary representation, including backedges.
use super::*;
use crate::ir::{IrTy, Literal, core::Compare, intrinsic::Intrinsic::*};

fn small(ty: &IrTy, adts: &[Adt]) -> bool {
    let IrTy::Adt(id, args) = ty else {
        return false;
    };
    adts[id.0].item.name == "<prelude>::WgEnumSet"
        && matches!(args.as_slice(), [key] if sroa::unit_enum_len(key, adts).is_some_and(|n| n <= 64))
}

pub(super) fn run(p: &mut Program<core::Function>) -> bool {
    if !p.adts.iter().any(|a| a.item.name == "<prelude>::WgEnumSet") {
        return false;
    }
    let names: Vec<_> = p
        .functions
        .iter()
        .map(|f| {
            let sig = &f.signature;
            if sig.effects.tail.is_some()
                || !sig.effects.operations.is_empty()
                || f.lifted.is_some()
            {
                return "";
            }
            // Validate arity before indexing the operands in the rewrite.
            match (f.prelude_item(), sig.params.len()) {
                (Some(("<prelude>", "enumset_empty")), 0) => "empty",
                (Some(("<prelude>", "enumset_single")), 1) => "single",
                (Some(("<prelude>", "enumset_from_array")), 1) => "from_array",
                (Some(("<prelude>", "enumset_len")), 1) => "len",
                (Some(("<prelude>", "enumset_is_empty")), 1) => "is_empty",
                (Some(("<prelude>", "enumset_insert")), 2) => "insert",
                (Some(("<prelude>", "enumset_remove")), 2) => "remove",
                (Some(("<prelude>", "enumset_contains")), 2) => "contains",
                (Some(("<prelude>", "enumset_union")), 2) => "union",
                (Some(("<prelude>", "enumset_intersection")), 2) => "intersection",
                (Some(("<prelude>", "enumset_difference")), 2) => "difference",
                (Some(("<prelude>", "enumset_symmetric_difference")), 2) => "symmetric_difference",
                (Some(("<prelude>", "enumset_is_subset")), 2) => "is_subset",
                (Some(("<prelude>", "enumset_is_superset")), 2) => "is_superset",
                _ => "",
            }
        })
        .collect();
    let mut changed = false;
    for f in &mut p.functions {
        changed |= specialize(f, &p.adts, &names);
    }
    changed
}

fn specialize(f: &mut core::Function, adts: &[Adt], names: &[&str]) -> bool {
    let mut next = f
        .blocks
        .iter()
        .map(|b| b.params.len() + b.instructions.len())
        .sum::<usize>();
    let mut mask = vec![false; next];
    let mut arrays = BTreeMap::new();
    for b in &f.blocks {
        for d in b
            .params
            .iter()
            .chain(b.instructions.iter().map(|i| &i.result))
        {
            mask[d.id.0] = small(&d.ty, adts);
        }
        for i in &b.instructions {
            if let Op::Array(xs) = &i.op
                && xs.len() <= 64
            {
                arrays.insert(i.result.id, xs.clone());
            }
        }
    }
    if !mask.contains(&true) || dce::reachable_blocks(f).contains(&false) {
        return false;
    }
    let operation = |op: &Op| match op {
        Op::Call {
            target: Callee::Direct(id),
            args,
            ..
        } => match names[id.0] {
            "from_array" if !arrays.contains_key(&args[0]) => "",
            name => name,
        },
        Op::Intrinsic(ValueEq, _) => "eq",
        _ => "",
    };
    let mut links = vec![vec![]; next];
    let mut blocked = vec![];
    for (bi, b) in f.blocks.iter().enumerate() {
        if bi == 0 {
            blocked.extend(b.params.iter().map(|p| p.id));
        }
        for i in &b.instructions {
            let mut sets = vec![];
            if mask[i.result.id.0] {
                sets.push(i.result.id);
            }
            visit_op_values(&i.op, |v| {
                if mask[v.0] {
                    sets.push(v);
                }
            });
            if operation(&i.op).is_empty() {
                blocked.extend(sets);
            } else {
                for pair in sets.windows(2) {
                    links[pair[0].0].push(pair[1]);
                    links[pair[1].0].push(pair[0]);
                }
            }
        }
        let exit = &b.terminator.as_ref().unwrap().kind;
        if let Exit::Return(v) | Exit::Switch { value: v, .. } = exit {
            blocked.push(*v);
        }
        for e in cse::edges(exit) {
            let params = &f.blocks[e.target.0].params;
            let (implicit, explicit) = params.split_at(params.len() - e.args.len());
            blocked.extend(implicit.iter().map(|p| p.id));
            for (p, v) in explicit.iter().zip(&e.args) {
                if mask[p.id.0] {
                    links[p.id.0].push(*v);
                    links[v.0].push(p.id);
                }
            }
        }
    }
    while let Some(v) = blocked.pop() {
        if std::mem::take(&mut mask[v.0]) {
            blocked.extend(&links[v.0]);
        }
    }
    if !mask.contains(&true) {
        return false;
    }
    for b in &mut f.blocks {
        for p in &mut b.params {
            if mask[p.id.0] {
                p.ty = IrTy::Int;
            }
        }
        let out = &mut b.instructions;
        for mut i in std::mem::take(out) {
            let mut eligible = mask[i.result.id.0];
            visit_op_values(&i.op, |v| eligible |= mask[v.0]);
            if !eligible {
                out.push(i);
                continue;
            }
            if mask[i.result.id.0] {
                i.result.ty = IrTy::Int;
            }
            let mut emit = |op| {
                let id = ValueId(next);
                next += 1;
                out.push(Instruction {
                    result: Definition {
                        id,
                        ty: IrTy::Int,
                        span: i.result.span,
                    },
                    op,
                });
                id
            };
            let args = match &i.op {
                Op::Call { args, .. } | Op::Intrinsic(_, args) => args,
                _ => unreachable!(),
            };
            let bit = |v, emit: &mut dyn FnMut(Op) -> ValueId| {
                let ord = emit(Op::Intrinsic(EnumOrdinal, vec![v]));
                let one = emit(Op::Literal(Literal::Int(1)));
                Op::Intrinsic(IntShl, vec![one, ord])
            };
            let name = operation(&i.op);
            i.op = match name {
                "empty" => Op::Literal(Literal::Int(0)),
                "single" => bit(args[0], &mut emit),
                "from_array" => {
                    let mut bits = Op::Literal(Literal::Int(0));
                    for &x in &arrays[&args[0]] {
                        let prev = emit(bits);
                        let word = bit(x, &mut emit);
                        bits = Op::Intrinsic(IntBitOr, vec![prev, emit(word)]);
                    }
                    bits
                }
                "len" => Op::Intrinsic(IntPopcnt, args.clone()),
                "is_empty" => Op::Compare(Compare::Eq, args[0], emit(Op::Literal(Literal::Int(0)))),
                "eq" => Op::Compare(Compare::Eq, args[0], args[1]),
                "union" => Op::Intrinsic(IntBitOr, args.clone()),
                "intersection" => Op::Intrinsic(IntBitAnd, args.clone()),
                "symmetric_difference" => Op::Intrinsic(IntBitXor, args.clone()),
                "insert" | "contains" => {
                    let word = bit(args[1], &mut emit);
                    let pair = vec![args[0], emit(word)];
                    if name == "insert" {
                        Op::Intrinsic(IntBitOr, pair)
                    } else {
                        let intersection = emit(Op::Intrinsic(IntBitAnd, pair));
                        Op::Compare(
                            Compare::Ne,
                            intersection,
                            emit(Op::Literal(Literal::Int(0))),
                        )
                    }
                }
                "remove" | "difference" | "is_subset" | "is_superset" => {
                    let (x, y) = match name {
                        "remove" => {
                            let word = bit(args[1], &mut emit);
                            (args[0], emit(word))
                        }
                        "is_superset" => (args[1], args[0]),
                        _ => (args[0], args[1]),
                    };
                    let ones = emit(Op::Literal(Literal::Int(-1)));
                    let inverse = emit(Op::Intrinsic(IntBitXor, vec![y, ones]));
                    let diff = Op::Intrinsic(IntBitAnd, vec![x, inverse]);
                    if name.starts_with("is_") {
                        Op::Compare(Compare::Eq, emit(diff), emit(Op::Literal(Literal::Int(0))))
                    } else {
                        diff
                    }
                }
                _ => unreachable!(),
            };
            out.push(i);
        }
    }
    compact_function(f);
    true
}
