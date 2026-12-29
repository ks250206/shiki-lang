//! Split closed two-way dispatch arrays into a tag and scalar columns.
//! Every column follows exactly the same persistent array operations and
//! simultaneous edge transfers. No object representation crosses a call.
use super::*;
use crate::ir::{FieldId, FnId, IrTy, Literal, core::Function};
use std::collections::BTreeSet;

struct Case {
    ty: IrTy,
    methods: Vec<FnId>,
    fields: Vec<IrTy>,
}

pub(super) fn run(p: &mut Program<Function>) {
    for id in 0..p.functions.len() {
        let f = &p.functions[id];
        if f.blocks.is_empty()
            || !f.inline_paths.is_empty()
            || f.blocks.iter().any(|b| b.unwind.is_some())
        {
            continue;
        }
        let candidates: BTreeSet<_> = f
            .blocks
            .iter()
            .flat_map(|b| &b.instructions)
            .filter_map(|i| match (&i.op, &i.result.ty) {
                (Op::Index(..), t @ (IrTy::Dyn(..) | IrTy::Adt(..))) => Some(t.clone()),
                _ => None,
            })
            .collect();
        for ty in candidates.into_iter().take(4) {
            if let Some(new) = split(p, &p.functions[id], &ty) {
                p.functions[id] = new;
            }
        }
    }
}

fn split(p: &Program<Function>, f: &Function, ty: &IrTy) -> Option<Function> {
    let arrays = rows::private(f, ty)?;
    let mut cases = vec![];
    if let IrTy::Adt(a, args) = ty {
        let adt = &p.adts[a.0];
        let Shape::Enum(variants) = &adt.shape else {
            return None;
        };
        if variants.len() != 2 || adt.affine || adt.has_reserved_name() || !args.is_empty() {
            return None;
        }
        for (_, fields) in variants {
            cases.push(Case {
                ty: ty.clone(),
                methods: vec![],
                fields: fields.iter().map(|d| d.ty.clone()).collect(),
            });
        }
    }
    let uses = dce::compute_use_counts(&f.blocks);
    let defs: BTreeMap<_, _> = f
        .blocks
        .iter()
        .flat_map(|b| &b.instructions)
        .map(|i| (i.result.id, i))
        .collect();
    let mut constructors = BTreeMap::new();
    let mut erase = BTreeSet::new();
    let mut reads = BTreeSet::new();
    for i in defs.values() {
        if matches!(i.op, Op::Index(a, _) if arrays.contains(&a)) {
            if uses[i.result.id.0] != 1 {
                return None;
            }
            reads.insert(i.result.id);
        }
        if !arrays.contains(&i.result.id) {
            continue;
        }
        let inputs = match &i.op {
            Op::Array(vs) => vs.as_slice(),
            Op::Push(_, v) => std::slice::from_ref(v),
            _ => return None,
        };
        for &v in inputs {
            if uses[v.0] != 1 {
                return None;
            }
            let (tag, fields) = match &defs.get(&v)?.op {
                Op::Variant(k, fields) => (k.0, fields.clone()),
                Op::MakeDyn { value, methods } => {
                    let object = defs.get(value)?;
                    let Op::Record(fs) = &object.op else {
                        return None;
                    };
                    let IrTy::Adt(a, args) = &object.result.ty else {
                        return None;
                    };
                    let adt = &p.adts[a.0];
                    if adt.affine
                        || adt.has_reserved_name()
                        || !args.is_empty()
                        || uses[value.0] != 1
                    {
                        return None;
                    }
                    let Shape::Record(ds) = &adt.shape else {
                        return None;
                    };
                    let tag = cases
                        .iter()
                        .position(|case| case.ty == object.result.ty && case.methods == *methods)
                        .unwrap_or_else(|| {
                            cases.push(Case {
                                ty: object.result.ty.clone(),
                                methods: methods.clone(),
                                fields: ds.iter().map(|d| d.ty.clone()).collect(),
                            });
                            cases.len() - 1
                        });
                    let mut fields = vec![*value; fs.len()];
                    for (k, x) in fs {
                        fields[k.0] = *x;
                    }
                    erase.insert(*value);
                    (tag, fields)
                }
                _ => return None,
            };
            erase.insert(v);
            constructors.insert(v, (tag, fields));
        }
    }
    if cases.len() != 2 || constructors.is_empty() || reads.is_empty() || reads.len() > 8 {
        return None;
    }
    let mut lanes = vec![IrTy::Bool];
    for case in &cases {
        if case.fields.len() > 4 {
            return None;
        }
        for (k, t) in case.fields.iter().enumerate() {
            if !matches!(t, IrTy::Int | IrTy::Bool | IrTy::F64) {
                return None;
            }
            if lanes.len() == k + 1 {
                lanes.push(t.clone());
            }
            if lanes[k + 1] != *t {
                return None;
            }
        }
    }
    let types: Vec<_> = lanes
        .iter()
        .map(|t| IrTy::Array(Box::new(t.clone())))
        .collect();
    let mut next = uses.len();
    let mut columns = BTreeMap::new();
    for &v in arrays.iter().chain(&reads) {
        let mut xs = vec![v];
        for _ in 1..lanes.len() {
            xs.push(ValueId(next));
            next += 1;
        }
        columns.insert(v, xs);
    }
    let mut out = clone_function(f);
    let mut handled = 0;
    for b in &mut out.blocks {
        let expand = |e: &mut Edge| {
            e.args = e
                .args
                .iter()
                .flat_map(|v| {
                    if arrays.contains(v) {
                        &columns[v][..]
                    } else {
                        std::slice::from_ref(v)
                    }
                })
                .copied()
                .collect();
        };
        b.params = std::mem::take(&mut b.params)
            .into_iter()
            .flat_map(|d| {
                if !arrays.contains(&d.id) {
                    return vec![d];
                }
                columns[&d.id]
                    .iter()
                    .zip(&types)
                    .map(|(&id, ty)| Definition {
                        id,
                        ty: ty.clone(),
                        span: d.span,
                    })
                    .collect()
            })
            .collect();
        let term = &mut b.terminator.as_mut()?.kind;
        for edge in cse::edges_mut(term) {
            expand(edge);
        }
        if let Exit::Switch {
            value,
            cases: arms,
            default: None,
        } = term
            && reads.contains(value)
            && arms.len() == 2
        {
            let arm = |tag: usize| {
                let mut edge = clone_edge(&arms.iter().find(|a| a.variant.0 == tag).unwrap().edge);
                edge.args.splice(
                    0..0,
                    columns[value][1..1 + cases[tag].fields.len()]
                        .iter()
                        .copied(),
                );
                edge
            };
            *term = Exit::Branch {
                condition: *value,
                then_: arm(1),
                else_: arm(0),
            };
            handled += 1;
        }
        for i in std::mem::take(&mut b.instructions) {
            let v = i.result.id;
            if erase.contains(&v) {
                continue;
            }
            if !columns.contains_key(&v) {
                b.instructions.push(i);
                continue;
            }
            let span = i.result.span;
            for (k, &id) in columns[&v].iter().enumerate() {
                let mut payload = |x: &ValueId| {
                    let (tag, fields) = &constructors[x];
                    if k > 0 && k <= fields.len() {
                        return fields[k - 1];
                    }
                    let zero = match lanes[k] {
                        IrTy::Bool => Literal::Bool(k == 0 && *tag == 1),
                        IrTy::Int => Literal::Int(0),
                        _ => Literal::F64(0),
                    };
                    let id = ValueId(next);
                    next += 1;
                    b.instructions.push(Instruction {
                        result: Definition {
                            id,
                            ty: lanes[k].clone(),
                            span,
                        },
                        op: Op::Literal(zero),
                    });
                    id
                };
                let op = match &i.op {
                    Op::Array(xs) => Op::Array(xs.iter().map(payload).collect()),
                    Op::Push(a, x) => Op::Push(columns[a][k], payload(x)),
                    Op::Index(a, x) => Op::Index(columns[a][k], *x),
                    _ => return None,
                };
                let ty = if arrays.contains(&v) {
                    &types[k]
                } else {
                    &lanes[k]
                };
                b.instructions.push(Instruction {
                    result: Definition {
                        id,
                        ty: ty.clone(),
                        span,
                    },
                    op,
                });
            }
        }
    }
    // Split each dynamic call in place. Keep the original call span on
    // both concrete calls, including when the inliner leaves them intact.
    let mut bi = 0;
    while bi < out.blocks.len() {
        let b = &mut out.blocks[bi];
        let dynamic = b.instructions.iter().position(|i| {
            matches!(i.op, Op::Call {target: Callee::Dyn {receiver, ..}, ..} if reads.contains(&receiver))
        });
        if let Some(pos) = dynamic {
            let mut rest = b.instructions.split_off(pos);
            let call = rest.remove(0);
            let Op::Call {
                target: Callee::Dyn { receiver, method },
                args,
                effects,
            } = call.op
            else {
                return None;
            };
            let (_, slot) = p.functions[method.0].declaration?;
            let span = call.result.span;
            let terminator = b.terminator.take();
            let join = BlockId(out.blocks.len());
            out.blocks.push(BasicBlock {
                span,
                params: vec![call.result],
                instructions: rest,
                terminator,
                unwind: None,
            });
            let mut arms = vec![];
            for case in &cases {
                let mut emit = |ty, op| {
                    let id = ValueId(next);
                    next += 1;
                    Instruction {
                        result: Definition { id, ty, span },
                        op,
                    }
                };
                let fields = (0..case.fields.len())
                    .map(|k| (FieldId(k), columns[&receiver][k + 1]))
                    .collect();
                let object = emit(case.ty.clone(), Op::Record(fields));
                let mut actual = vec![object.result.id];
                actual.extend_from_slice(&args);
                let invoke = emit(
                    out.blocks[join.0].params[0].ty.clone(),
                    Op::Call {
                        target: Callee::Direct(*case.methods.get(slot)?),
                        args: actual,
                        effects: effects.clone(),
                    },
                );
                let edge = Edge {
                    target: join,
                    args: vec![invoke.result.id],
                };
                arms.push(Edge {
                    target: BlockId(out.blocks.len()),
                    args: vec![],
                });
                out.blocks.push(BasicBlock {
                    span,
                    params: vec![],
                    instructions: vec![object, invoke],
                    terminator: Some(Terminator {
                        span,
                        kind: Exit::Jump(edge),
                    }),
                    unwind: None,
                });
            }
            out.finish(
                BlockId(bi),
                span,
                Exit::Branch {
                    condition: receiver,
                    then_: arms.pop()?,
                    else_: arms.pop()?,
                },
            );
            handled += 1;
        }
        bi += 1;
    }
    if handled != reads.len() {
        return None;
    }
    compact_function(&mut out);
    Some(out)
}
