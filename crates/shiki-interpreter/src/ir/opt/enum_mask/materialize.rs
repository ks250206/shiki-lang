//! Lazily build one materializer per concrete set type. A bounded recursive
//! helper constructs a balanced tree bottom up with the prelude's own node
//! constructor, so no intermediate AVL search paths or rotations are needed.
use super::*;
use crate::ir::{Effects, FieldId, FnId, Named, Param, Signature, VariantId};

#[derive(Default)]
struct Constructors {
    empty: Option<FnId>,
    node: Option<(FnId, IrTy)>,
    can_set_bits: bool,
    helper: Option<FnId>,
}

pub(super) struct Helpers<'a> {
    adts: &'a [Adt],
    first: usize,
    types: BTreeMap<IrTy, Constructors>,
    pub functions: Vec<core::Function>,
}

impl<'a> Helpers<'a> {
    pub fn new(adts: &'a [Adt], functions: &[core::Function], names: &[&str]) -> Self {
        let mut types = BTreeMap::<IrTy, Constructors>::new();
        let mut nodes = BTreeMap::new();
        for (i, (f, name)) in functions.iter().zip(names).enumerate() {
            let sig = &f.signature;
            if f.prelude_item() == Some(("<prelude>", "node"))
                && f.lifted.is_none()
                && sig.effects == Effects::default()
                && let [key, value, left, right] = sig.params.as_slice()
                && value.ty == IrTy::Bool
                && left.ty == sig.result
                && right.ty == sig.result
            {
                nodes.insert((&key.ty, &sig.result), FnId(i));
            }
            if !small(&sig.result, adts) {
                continue;
            }
            let entry = types.entry(sig.result.clone()).or_default();
            match *name {
                "empty" => entry.empty = Some(FnId(i)),
                "insert" | "single" | "from_array" => entry.can_set_bits = true,
                _ => {}
            }
        }
        for (ty, c) in &mut types {
            let IrTy::Adt(set, args) = ty else {
                unreachable!()
            };
            if let Shape::Record(fields) = &adts[set.0].shape
                && let [root] = fields.as_slice()
            {
                let tree = crate::ir::subst(&root.ty, args);
                if let Some(&node) = nodes.get(&(&args[0], &tree)) {
                    c.node = Some((node, tree));
                }
            }
        }
        Self {
            adts,
            first: functions.len(),
            types,
            functions: vec![],
        }
    }

    pub fn available(&self, ty: &IrTy) -> bool {
        // single and from_array transitively request the node constructor.
        // With only empty/remove even a loop can only produce zero.
        self.types
            .get(ty)
            .is_some_and(|c| c.empty.is_some() && (!c.can_set_bits || c.node.is_some()))
    }

    pub fn call(&mut self, ty: &IrTy, mask: ValueId) -> Op {
        let c = self.types.get_mut(ty).unwrap();
        let empty = c.empty.unwrap();
        if !c.can_set_bits {
            return call(empty, vec![]);
        }
        let id = *c.helper.get_or_insert_with(|| {
            let id = FnId(self.first + self.functions.len());
            let (node, tree) = c.node.as_ref().unwrap();
            self.functions
                .extend(build(self.adts, ty, id, empty, *node, tree));
            id
        });
        call(id, vec![mask])
    }
}

fn call(id: FnId, args: Vec<ValueId>) -> Op {
    Op::Call {
        target: Callee::Direct(id),
        args,
        effects: Effects::default(),
    }
}

fn build(
    adts: &[Adt],
    ty: &IrTy,
    id: FnId,
    empty: FnId,
    node: FnId,
    tree: &IrTy,
) -> [core::Function; 2] {
    let IrTy::Adt(set, args) = ty else {
        unreachable!()
    };
    let key = &args[0];
    let n = sroa::unit_enum_len(key, adts).unwrap();
    let span = adts[set.0].item.span;
    let function = |name: &str, params: Vec<(&str, IrTy)>, result: IrTy| {
        core::Function::new(Signature {
            module: adts[set.0].module,
            item: Named {
                name: format!("$enumset_{name}_{}", id.0),
                span,
            },
            params: params
                .into_iter()
                .map(|(name, ty)| Param {
                    item: Named {
                        name: name.into(),
                        span,
                    },
                    ty,
                    local: false,
                })
                .collect(),
            result,
            effects: Effects::default(),
        })
    };
    let mut f = function("materialize", vec![("mask", IrTy::Int)], ty.clone());
    let entry = f.block(span, [(span, IrTy::Int)]);
    let tags = (0..n)
        .map(|i| f.emit(entry, span, key.clone(), Op::Variant(VariantId(i), vec![])))
        .collect();
    let array = IrTy::Array(Box::new(key.clone()));
    let keys = f.emit(entry, span, array.clone(), Op::Array(tags));
    let initial = f.emit(entry, span, ty.clone(), call(empty, vec![]));
    let nil = f.emit(entry, span, tree.clone(), Op::Field(initial, FieldId(0)));
    let subtree = FnId(id.0 + 1);
    let root = f.emit(
        entry,
        span,
        tree.clone(),
        call(subtree, vec![f.param(entry, 0), keys, nil]),
    );
    let result = f.emit(
        entry,
        span,
        ty.clone(),
        Op::Record(vec![(FieldId(0), root)]),
    );
    f.finish(entry, span, Exit::Return(result));

    // Split at the median occupied ordinal. Each side has at most half
    // the keys, so there are at most seven nonempty levels for 64 tags.
    let mut g = function(
        "subtree",
        vec![
            ("bits", IrTy::Int),
            ("keys", array.clone()),
            ("nil", tree.clone()),
        ],
        tree.clone(),
    );
    let start = g.block(
        span,
        [(span, IrTy::Int), (span, array), (span, tree.clone())],
    );
    let done = g.block(span, []);
    let head = g.block(span, [(span, IrTy::Int), (span, IrTy::Int)]);
    let step = g.block(span, []);
    let join = g.block(span, []);
    let bits = g.param(start, 0);
    let keys = g.param(start, 1);
    let nil = g.param(start, 2);
    let zero = g.emit(start, span, IrTy::Int, Op::Literal(Literal::Int(0)));
    let one = g.emit(start, span, IrTy::Int, Op::Literal(Literal::Int(1)));
    let size = g.emit(start, span, IrTy::Int, Op::Intrinsic(IntPopcnt, vec![bits]));
    let half = g.emit(
        start,
        span,
        IrTy::Int,
        Op::Intrinsic(IntUshr, vec![size, one]),
    );
    let empty = g.emit(
        start,
        span,
        IrTy::Bool,
        Op::Compare(Compare::Eq, bits, zero),
    );
    let edge = |target, args| Edge { target, args };
    g.finish(
        start,
        span,
        Exit::Branch {
            condition: empty,
            then_: edge(done, vec![]),
            else_: edge(head, vec![bits, half]),
        },
    );
    g.finish(done, span, Exit::Return(nil));

    let upper = g.param(head, 0);
    let skip = g.param(head, 1);
    // Clear the low bit, with wrapping subtraction for i64::MIN.
    let prev = g.emit(
        head,
        span,
        IrTy::Int,
        Op::Intrinsic(IntWrappingSub, vec![upper, one]),
    );
    let rest = g.emit(
        head,
        span,
        IrTy::Int,
        Op::Intrinsic(IntBitAnd, vec![upper, prev]),
    );
    let ready = g.emit(head, span, IrTy::Bool, Op::Compare(Compare::Eq, skip, zero));
    g.finish(
        head,
        span,
        Exit::Branch {
            condition: ready,
            then_: edge(join, vec![]),
            else_: edge(step, vec![]),
        },
    );
    let next = g.emit(
        step,
        span,
        IrTy::Int,
        Op::Intrinsic(IntWrappingSub, vec![skip, one]),
    );
    g.finish(step, span, Exit::Jump(edge(head, vec![rest, next])));

    let lower = g.emit(
        join,
        span,
        IrTy::Int,
        Op::Intrinsic(IntBitXor, vec![bits, upper]),
    );
    let below = g.emit(
        join,
        span,
        IrTy::Int,
        Op::Intrinsic(IntBitXor, vec![prev, rest]),
    );
    let index = g.emit(join, span, IrTy::Int, Op::Intrinsic(IntPopcnt, vec![below]));
    let tag = g.emit(join, span, key.clone(), Op::Index(keys, index));
    let yes = g.emit(join, span, IrTy::Bool, Op::Literal(Literal::Bool(true)));
    let left = g.emit(
        join,
        span,
        tree.clone(),
        call(subtree, vec![lower, keys, nil]),
    );
    let right = g.emit(
        join,
        span,
        tree.clone(),
        call(subtree, vec![rest, keys, nil]),
    );
    let result = g.emit(
        join,
        span,
        tree.clone(),
        call(node, vec![tag, yes, left, right]),
    );
    g.finish(join, span, Exit::Return(result));
    [f, g]
}
