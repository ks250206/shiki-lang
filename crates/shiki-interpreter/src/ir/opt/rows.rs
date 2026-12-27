//! Private storage for nonescaping arrays of small nested scalar records.
//! Keep the logical type at every Index and at every constructor. Only the
//! array and its length-preserving SSA edges see the synthetic flat record.
//! Consequently neither a direct-call signature nor an observable value
//! (including a whole-array comparison, display or depth) changes layout.
use super::*;
use crate::ir::{AdtId, FieldId, IrTy, core::Function};
use std::collections::BTreeSet;

struct Tree {
    ty: IrTy,
    children: Vec<Tree>,
}

impl Tree {
    fn build(adts: &[Adt], ty: &IrTy, depth: usize, fields: &mut Vec<Field>) -> Option<Self> {
        if depth == 8 {
            return None;
        }
        let mut children = Vec::new();
        match ty {
            IrTy::Adt(id, args) if args.is_empty() => {
                let adt = &adts[id.0];
                let Shape::Record(fs) = &adt.shape else {
                    return None;
                };
                if adt.affine
                    || fs.is_empty()
                    || fs.len() > 8
                    || adt.item.name.starts_with(['$', '<'])
                    || adt.item.name == "@Complex"
                    || fs
                        .iter()
                        .any(|f| matches!(f.item.name.as_str(), "0" | "@inner"))
                {
                    return None;
                }
                for f in fs {
                    if !matches!(f.ty, IrTy::Adt(..)) {
                        let mut field = f.clone();
                        field.item.name = format!("lane{}", fields.len());
                        fields.push(field);
                        if fields.len() > 8 {
                            return None;
                        }
                    }
                    children.push(Self::build(adts, &f.ty, depth + 1, fields)?);
                }
            }
            IrTy::Bool | IrTy::Int | IrTy::Char | IrTy::F32 | IrTy::F64 => {}
            _ => return None,
        }
        Some(Self {
            ty: ty.clone(),
            children,
        })
    }

    fn pack(&self, src: ValueId, out: &mut Emit<'_>, lanes: &mut Vec<(FieldId, ValueId)>) {
        if self.children.is_empty() {
            lanes.push((FieldId(lanes.len()), src));
        }
        for (k, child) in self.children.iter().enumerate() {
            let v = out.add(&child.ty, Op::Field(src, FieldId(k)));
            child.pack(v, out, lanes);
        }
    }

    fn unpack(&self, src: ValueId, out: &mut Emit<'_>, lane: &mut usize) -> Op {
        if self.children.is_empty() {
            let k = *lane;
            *lane += 1;
            return Op::Field(src, FieldId(k));
        }
        Op::Record(
            self.children
                .iter()
                .enumerate()
                .map(|(k, child)| {
                    let op = child.unpack(src, out, lane);
                    (FieldId(k), out.add(&child.ty, op))
                })
                .collect(),
        )
    }
}

struct Emit<'a> {
    next: &'a mut usize,
    instructions: &'a mut Vec<Instruction>,
    span: shiki_syntax::Span,
}
impl Emit<'_> {
    fn add(&mut self, ty: &IrTy, op: Op) -> ValueId {
        let id = ValueId(*self.next);
        *self.next += 1;
        let result = Definition {
            id,
            ty: ty.clone(),
            span: self.span,
        };
        self.instructions.push(Instruction { result, op });
        id
    }
}

// Require the complete use set of this array type to be private. Unknown
// producers (including parameters), views and captures stay on ABI v4's
// ordinary materialized path. Edges may only pass arrays to like parameters.
fn private(f: &Function, ty: &IrTy) -> Option<BTreeSet<ValueId>> {
    let array = IrTy::Array(Box::new(ty.clone()));
    if f.blocks[0].params.iter().any(|d| d.ty == array) {
        return None;
    }
    let mut ids = BTreeSet::new();
    for b in &f.blocks {
        ids.extend(b.params.iter().filter(|d| d.ty == array).map(|d| d.id));
        for i in &b.instructions {
            if i.result.ty == array {
                if !matches!(i.op, Op::Array(_) | Op::Push(..) | Op::Update { .. }) {
                    return None;
                }
                ids.insert(i.result.id);
            }
        }
    }
    for b in &f.blocks {
        for i in &b.instructions {
            let mut valid = true;
            visit_op_values(&i.op, |v| {
                if ids.contains(&v)
                    && !matches!(i.op, Op::Index(x, _) | Op::Length(x)
                    | Op::Push(x, _) | Op::Update { source: x, .. } if x == v)
                {
                    valid = false;
                }
            });
            if !valid {
                return None;
            }
        }
        match &b.terminator.as_ref()?.kind {
            Exit::Return(v) if ids.contains(v) => return None,
            Exit::TailJump(_) => return None,
            Exit::Switch { cases, .. } => {
                for case in cases {
                    let edge = &case.edge;
                    let params = &f.blocks[edge.target.0].params;
                    if params[..params.len() - edge.args.len()]
                        .iter()
                        .any(|d| ids.contains(&d.id))
                    {
                        return None;
                    }
                }
            }
            _ => {}
        }
    }
    (!ids.is_empty()).then_some(ids)
}

fn rewrite(f: &mut Function, tree: &Tree, flat: IrTy, ids: &BTreeSet<ValueId>) {
    let mut next = dce::compute_use_counts(&f.blocks).len();
    let array = IrTy::Array(Box::new(flat.clone()));
    for b in &mut f.blocks {
        for d in &mut b.params {
            if ids.contains(&d.id) {
                d.ty = array.clone();
            }
        }
        for mut i in std::mem::take(&mut b.instructions) {
            let mut out = Emit {
                next: &mut next,
                instructions: &mut b.instructions,
                span: i.result.span,
            };
            if ids.contains(&i.result.id) {
                i.result.ty = array.clone();
                let values = match &mut i.op {
                    Op::Array(vs) => vs.as_mut_slice(),
                    Op::Push(_, v) | Op::Update { value: v, .. } => std::slice::from_mut(v),
                    _ => unreachable!(),
                };
                for v in values {
                    let mut lanes = vec![];
                    tree.pack(*v, &mut out, &mut lanes);
                    *v = out.add(&flat, Op::Record(lanes));
                }
            } else if matches!(i.op, Op::Index(a, _) if ids.contains(&a)) {
                let row = out.add(&flat, i.op);
                i.op = tree.unpack(row, &mut out, &mut 0);
            }
            b.instructions.push(i);
        }
    }
    // Cancel projections of known constructors, even across blocks. Keep
    // every constructor whose result escapes, e.g. returning p.pos.
    fn collect(t: &Tree, types: &mut BTreeSet<IrTy>) {
        types.insert(t.ty.clone());
        for child in &t.children {
            collect(child, types);
        }
    }
    let mut types = BTreeSet::new();
    collect(tree, &mut types);
    let mut records = BTreeMap::new();
    for i in f.blocks.iter().flat_map(|b| &b.instructions) {
        if let Op::Record(fields) = &i.op
            && types.contains(&i.result.ty)
        {
            for &(k, v) in fields {
                records.insert((i.result.id, k), v);
            }
        }
    }
    let mut aliases = BTreeMap::new();
    for _ in 0..8 {
        let before = aliases.len();
        for i in f.blocks.iter().flat_map(|b| &b.instructions) {
            if let Op::Field(mut v, k) = i.op {
                while let Some(&src) = aliases.get(&v) {
                    v = src;
                }
                if let Some(&src) = records.get(&(v, k)) {
                    aliases.insert(i.result.id, src);
                }
            }
        }
        if aliases.len() == before {
            break;
        }
    }
    let resolve = |v: &mut ValueId| {
        while let Some(&src) = aliases.get(v) {
            *v = src;
        }
    };
    for b in &mut f.blocks {
        b.instructions
            .retain(|i| !aliases.contains_key(&i.result.id));
        for i in &mut b.instructions {
            visit_op_values_mut(&mut i.op, resolve);
        }
        visit_exit_values_mut(&mut b.terminator.as_mut().unwrap().kind, resolve);
    }
    for _ in 0..8 {
        let uses = dce::compute_use_counts(&f.blocks);
        for b in &mut f.blocks {
            b.instructions.retain(|i| {
                uses[i.result.id.0] != 0
                    || !matches!(i.op, Op::Record(_) | Op::Field(..))
                    || !types.contains(&i.result.ty)
            });
        }
    }
    compact_function(f);
}

pub(super) fn flatten(p: &mut Program<Function>) -> bool {
    let mut layouts = BTreeMap::new();
    for f in &mut p.functions {
        let candidates: BTreeSet<_> = f
            .blocks
            .iter()
            .flat_map(|b| &b.instructions)
            .filter_map(|i| match (&i.op, &i.result.ty) {
                (Op::Index(..), IrTy::Adt(id, args)) if args.is_empty() => Some(*id),
                _ => None,
            })
            .collect();
        for id in candidates.into_iter().take(8) {
            let ty = IrTy::Adt(id, vec![]);
            let mut fields = vec![];
            let Some(tree) = Tree::build(&p.adts, &ty, 0, &mut fields) else {
                continue;
            };
            if !tree.children.iter().any(|c| !c.children.is_empty())
                || dce::reachable_blocks(f).contains(&false)
            {
                continue;
            }
            let Some(ids) = private(f, &ty) else { continue };
            let flat = *layouts.entry(id).or_insert_with(|| {
                let mut adt = p.adts[id.0].clone();
                adt.item.name = format!("FlatRow{}", id.0);
                adt.shape = Shape::Record(fields);
                let flat = AdtId(p.adts.len());
                p.adts.push(adt);
                flat
            });
            rewrite(f, &tree, IrTy::Adt(flat, vec![]), &ids);
        }
    }
    !layouts.is_empty()
}
