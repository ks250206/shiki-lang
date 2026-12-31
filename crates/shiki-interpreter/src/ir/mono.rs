//! Reachable-instance monomorphization and trait-call resolution (ADR 0265).
//!
//! A worklist starts from the roots in their given order. Each closed
//! `(HIR function, type arguments)` pair is registered with its Core
//! [`FnId`] *before* its body is lowered, so direct and mutual recursion
//! reuse the same instance and nothing is emitted twice. Bodies are lowered
//! first-in, first-out, so Core indices follow discovery order: the roots,
//! then each new instance in the order its first call is lowered. Templates
//! that no root reaches are never emitted.
//!
//! Static trait calls (a concrete receiver, or a type parameter bound by
//! the trait) resolve to `Callee::Direct` of the implementing instance.
//! Calls on a trait object stay dynamic: `Callee::Dyn` names the trait's
//! bodiless method declaration, and each coercion becomes `Op::MakeDyn`
//! with the concrete type's method table, one entry per declaration.
use super::lower::{Resolve, Resolved, lower_function, subst, unify};
use super::{FnId, IrTy, Program, Signature, Span, TraitId, Unsupported, core, hir};
use crate::Checked;
use std::collections::{BTreeMap, VecDeque};

type Result<T> = std::result::Result<T, Unsupported>;

fn unsupported(span: Span, feature: &'static str) -> Unsupported {
    Unsupported { span, feature }
}

/// The default roots: free functions without type parameters, in
/// declaration order. Impl methods, default bodies and lifted closures or
/// function items are never roots: they are reached through their uses.
pub fn roots(p: &Program<hir::Function>, traits: &hir::Traits) -> Vec<FnId> {
    (0..p.functions.len())
        .map(FnId)
        .filter(|f| {
            let g = &p.functions[f.0];
            g.type_params.is_empty() && g.lifted.is_none() && !traits.is_method(*f)
        })
        .collect()
}

/// Lower a checked program to Core from the free functions named in
/// `names`, in that order (e.g. `["main"]`). Functions and instances that
/// they do not reach are omitted. An unknown name is unsupported.
pub fn lower_reachable(checked: &Checked<'_>, names: &[&str]) -> Result<Program<core::Function>> {
    lower_reachable_with(checked, names, Default::default())
}

/// Lower only selected exports with target-specific checked extensions.
pub fn lower_reachable_with(
    checked: &Checked<'_>,
    names: &[&str],
    extensions: super::Extensions,
) -> Result<Program<core::Function>> {
    let (hir, traits, deferred) = super::lower::lower_hir(checked, true, extensions)?;
    let candidates = roots(&hir, &traits);
    let roots = names
        .iter()
        .map(|n| {
            // The entry module's names are `@::` qualified once it imports.
            let named = |want: &str| {
                candidates
                    .iter()
                    .copied()
                    .find(|f| hir.functions[f.0].signature.item.name == want)
            };
            named(n)
                .or_else(|| named(&format!("@::{n}")))
                .ok_or(unsupported(Span::default(), "missing root"))
        })
        .collect::<Result<Vec<_>>>()?;
    specialize(&hir, &traits, &roots, &deferred)
}

/// Specialize every instance reachable from `roots` (non-generic HIR
/// functions) into a closed Core program.
pub fn monomorphize(
    p: &Program<hir::Function>,
    traits: &hir::Traits,
    roots: &[FnId],
) -> Result<Program<core::Function>> {
    specialize(p, traits, roots, &Default::default())
}

/// [`monomorphize`], failing with a deferred error of lazy lowering when
/// an instance of that function is reached.
pub(super) fn specialize(
    p: &Program<hir::Function>,
    traits: &hir::Traits,
    roots: &[FnId],
    deferred: &super::lower::Deferred,
) -> Result<Program<core::Function>> {
    // JS imports can mention a wrapper's type parameters (e.g. Channel.send).
    // Only a concrete signature belongs in the verified Core operation table.
    let mut operations = p.operations.clone();
    let mut generic_imports = false;
    for op in &mut operations {
        if op.item.name.starts_with("$js.")
            && let Some((args, ret)) = &op.signature
            && (!closed(ret) || !args.iter().all(closed))
        {
            op.signature = None;
            generic_imports = true;
        }
    }
    let mut m = Mono {
        hir: p,
        traits,
        keys: BTreeMap::new(),
        queue: VecDeque::new(),
        out: Vec::new(),
        declarations: BTreeMap::new(),
    };
    for &r in roots {
        let f = p
            .functions
            .get(r.0)
            .ok_or(unsupported(Span::default(), "missing root"))?;
        if !f.type_params.is_empty() {
            return Err(unsupported(f.signature.item.span, "generic root"));
        }
        m.instance(r, vec![], f.signature.item.span)?;
    }
    while let Some((id, source, types)) = m.queue.pop_front() {
        if let Some(e) = deferred.get(&source) {
            return Err(e.clone());
        }
        let f = &p.functions[source.0];
        let name = m.name(source, &types);
        let mut lowered = lower_function(f, &p.adts, id, &types, name, &mut m)?;
        if !types.is_empty() {
            if generic_imports {
                for i in lowered.blocks.iter_mut().flat_map(|b| &mut b.instructions) {
                    if let core::Op::Intrinsic(super::intrinsic::Intrinsic::Js(op), _) = &mut i.op
                        && operations[op.0].signature.is_none()
                    {
                        let mut instance = p.operations[op.0].clone();
                        let (params, ret) = instance
                            .signature
                            .as_mut()
                            .ok_or(unsupported(i.result.span, "JS import signature"))?;
                        for t in params.iter_mut().chain([ret]) {
                            *t = subst(t, &types);
                        }
                        op.0 = operations.len();
                        operations.push(instance);
                    }
                }
            }
            lowered.instance = Some(core::Instance { source, types });
        }
        m.out[id.0] = Some(lowered);
    }
    Ok(Program {
        source_file_count: p.source_file_count,
        modules: p.modules.clone(),
        traits: p.traits.clone(),
        operations,
        adts: p.adts.clone(),
        functions: m
            .out
            .into_iter()
            .map(|f| f.expect("every registered instance is lowered"))
            .collect(),
        groups: p.groups.clone(),
    })
}

struct Mono<'p> {
    hir: &'p Program<hir::Function>,
    traits: &'p hir::Traits,
    /// Registered instances; the key order never affects Core indices.
    keys: BTreeMap<(FnId, Vec<IrTy>), FnId>,
    queue: VecDeque<(FnId, FnId, Vec<IrTy>)>,
    /// `None` while an instance waits in the queue.
    out: Vec<Option<core::Function>>,
    /// The first Core declaration of each trait used as an object.
    declarations: BTreeMap<TraitId, FnId>,
}

/// Ceilings that make monomorphization terminate on polymorphic recursion
/// such as `grow[T]` calling `grow[fn() -> T]`, which registers a new
/// distinct instance at every step: a type argument may nest at most
/// [`MAX_TYPE_DEPTH`] constructors deep and hold at most [`MAX_TYPE_SIZE`]
/// nodes, and one program at most [`MAX_INSTANCES`] Core functions. The
/// first instance beyond a ceiling is unsupported at the call that asks for
/// it; the worklist order makes that call, and so the error, deterministic.
pub const MAX_TYPE_DEPTH: usize = 32;
pub const MAX_TYPE_SIZE: usize = 256;
pub const MAX_INSTANCES: usize = 8192;

/// (depth, node count) of a type, both saturating past the ceilings.
pub(crate) fn measure(t: &IrTy) -> (usize, usize) {
    let children: Vec<&IrTy> = match t {
        IrTy::Adt(_, ts) | IrTy::Dyn(_, ts) => ts.iter().collect(),
        IrTy::Array(t) | IrTy::Slice(t) => vec![t],
        IrTy::Function(ps, r, _) => ps.iter().chain(std::iter::once(&**r)).collect(),
        _ => vec![],
    };
    let (mut depth, mut size) = (0, 1usize);
    for c in children {
        let (d, n) = measure(c);
        depth = depth.max(d);
        size = size.saturating_add(n).min(MAX_TYPE_SIZE + 1);
    }
    ((depth + 1).min(MAX_TYPE_DEPTH + 1), size)
}

pub(super) fn closed(t: &IrTy) -> bool {
    match t {
        IrTy::Param(_) => false,
        IrTy::Adt(_, ts) | IrTy::Dyn(_, ts) => ts.iter().all(closed),
        IrTy::Array(t) | IrTy::Slice(t) => closed(t),
        IrTy::Function(ps, r, e) => ps.iter().all(closed) && closed(r) && e.tail.is_none(),
        _ => true,
    }
}

/// How the evaluator names a receiver type in a backtrace (`Int.score`).
fn type_name(t: &IrTy) -> String {
    match t {
        IrTy::Unit => "Unit".into(),
        IrTy::Int => "Int".into(),
        IrTy::Bool => "Bool".into(),
        other => super::dump_ty(other),
    }
}

impl Mono<'_> {
    /// The trait method `(trait, slot)` that HIR function `f` implements,
    /// the receiver type at `types`, and whether a blanket impl supplies it.
    fn implements(&self, f: FnId, types: &[IrTy]) -> Option<(TraitId, usize, IrTy, bool)> {
        for imp in &self.traits.impls {
            if let Some(slot) = imp.methods.iter().position(|m| *m == Some(f)) {
                let blanket = matches!(imp.target, IrTy::Param(_));
                return Some((imp.trait_id, slot, subst(&imp.target, types), blanket));
            }
        }
        for (t, tr) in self.traits.traits.iter().enumerate() {
            if let Some(slot) = tr.methods.iter().position(|m| m.default == Some(f)) {
                let receiver = types.first()?.clone();
                let blanket = self
                    .find_impl(TraitId(t), &receiver, 0)
                    .is_some_and(|(i, _)| matches!(self.traits.impls[i].target, IrTy::Param(_)));
                return Some((TraitId(t), slot, receiver, blanket));
            }
        }
        None
    }

    /// Trait methods carry the evaluator's frame name: `Type.method`, or
    /// `Trait.method` for a blanket impl, whose runtime owner is `*`.
    fn name(&self, f: FnId, types: &[IrTy]) -> String {
        match self.implements(f, types) {
            Some((t, slot, receiver, blanket)) => {
                let tr = &self.traits.traits[t.0];
                let owner = if blanket {
                    tr.item.name.clone()
                } else {
                    type_name(&receiver)
                };
                format!("{owner}.{}", tr.methods[slot].signature.item.name)
            }
            None => self.hir.functions[f.0].signature.item.name.clone(),
        }
    }

    /// The impl of `trait_id` for closed `ty`, with the impl's type arguments.
    fn find_impl(&self, trait_id: TraitId, ty: &IrTy, depth: usize) -> Option<(usize, Vec<IrTy>)> {
        if depth > 32 {
            return None;
        }
        self.traits.impls.iter().enumerate().find_map(|(i, imp)| {
            if imp.trait_id != trait_id {
                return None;
            }
            let mut found = vec![None; imp.type_params.len()];
            unify(&imp.target, ty, &mut found);
            let args: Vec<IrTy> = found.into_iter().collect::<Option<_>>()?;
            if subst(&imp.target, &args) != *ty {
                return None;
            }
            let bounds_hold = imp.obligations.iter().all(|o| {
                let receiver = subst(&o.receiver, &args);
                receiver == IrTy::Dyn(o.trait_id, vec![])
                    || self.find_impl(o.trait_id, &receiver, depth + 1).is_some()
            });
            bounds_hold.then_some((i, args))
        })
    }

    /// Register every method declaration of `trait_id` once, contiguously.
    fn declaration(&mut self, trait_id: TraitId, slot: usize, span: Span) -> Result<FnId> {
        if let Some(first) = self.declarations.get(&trait_id) {
            return Ok(FnId(first.0 + slot));
        }
        let object = IrTy::Dyn(trait_id, vec![]);
        let first = FnId(self.out.len());
        for (slot, m) in self.traits.traits[trait_id.0].methods.iter().enumerate() {
            let sig = &m.signature;
            let mentions_self = |t: &IrTy| *t != subst(t, &[IrTy::Unit]);
            if sig.params[1..].iter().any(|p| mentions_self(&p.ty)) || mentions_self(&sig.result) {
                return Err(unsupported(sig.item.span, "object safety"));
            }
            let mut params = sig.params.clone();
            params[0].ty = object.clone();
            let mut f = core::Function::new(Signature {
                module: sig.module,
                item: sig.item.clone(),
                params,
                result: sig.result.clone(),
                effects: sig.effects.clone(),
            });
            f.declaration = Some((trait_id, slot));
            self.out.push(Some(f));
        }
        let _ = span;
        self.declarations.insert(trait_id, first);
        Ok(FnId(first.0 + slot))
    }
}

impl Resolve for Mono<'_> {
    fn instance(&mut self, f: FnId, types: Vec<IrTy>, span: Span) -> Result<FnId> {
        if !types.iter().all(closed) {
            return Err(unsupported(span, "open instance"));
        }
        let arity = self.hir.functions.get(f.0).map(|f| f.type_params.len());
        if arity != Some(types.len()) {
            return Err(unsupported(span, "type arguments"));
        }
        if let Some(id) = self.keys.get(&(f, types.clone())) {
            return Ok(*id);
        }
        for t in &types {
            let (depth, size) = measure(t);
            if depth > MAX_TYPE_DEPTH {
                return Err(unsupported(span, "instance type depth"));
            }
            if size > MAX_TYPE_SIZE {
                return Err(unsupported(span, "instance type size"));
            }
        }
        if self.out.len() >= MAX_INSTANCES {
            return Err(unsupported(span, "instance count"));
        }
        let id = FnId(self.out.len());
        self.out.push(None);
        self.keys.insert((f, types.clone()), id);
        self.queue.push_back((id, f, types));
        Ok(id)
    }

    fn method(
        &mut self,
        trait_id: TraitId,
        slot: usize,
        receiver: &IrTy,
        span: Span,
    ) -> Result<Resolved> {
        if *receiver == IrTy::Dyn(trait_id, vec![]) {
            return self.declaration(trait_id, slot, span).map(Resolved::Dyn);
        }
        let (i, args) = self
            .find_impl(trait_id, receiver, 0)
            .ok_or(unsupported(span, "missing implementation"))?;
        let imp = &self.traits.impls[i];
        let id = match imp.methods.get(slot).copied().flatten() {
            Some(m) => self.instance(m, args, span)?,
            None => {
                let default = self.traits.traits[trait_id.0]
                    .methods
                    .get(slot)
                    .and_then(|m| m.default)
                    .ok_or(unsupported(span, "missing method"))?;
                self.instance(default, vec![receiver.clone()], span)?
            }
        };
        Ok(Resolved::Direct(id))
    }

    fn lifted(&mut self, f: FnId, enclosing: &[IrTy], span: Span) -> Result<FnId> {
        let g = self
            .hir
            .functions
            .get(f.0)
            .filter(|g| g.lifted.is_some())
            .ok_or(unsupported(span, "closure"))?;
        let types = if g.type_params.is_empty() {
            vec![]
        } else {
            enclosing.to_vec()
        };
        self.instance(f, types, span)
    }

    fn table(&mut self, trait_id: TraitId, value: &IrTy, span: Span) -> Result<Vec<FnId>> {
        if matches!(value, IrTy::Dyn(..)) {
            return Err(unsupported(span, "trait object upcast"));
        }
        self.declaration(trait_id, 0, span)?;
        (0..self.traits.traits[trait_id.0].methods.len())
            .map(|slot| match self.method(trait_id, slot, value, span)? {
                Resolved::Direct(f) => Ok(f),
                Resolved::Dyn(_) => Err(unsupported(span, "coercion")),
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ir::TypeParamId;

    #[test]
    fn closed_types_and_receiver_names() {
        assert!(closed(&IrTy::Dyn(TraitId(0), vec![IrTy::Int])));
        assert!(!closed(&IrTy::Array(Box::new(IrTy::Param(TypeParamId(0))))));
        assert_eq!(type_name(&IrTy::Bool), "Bool");
        assert_eq!(type_name(&IrTy::Dyn(TraitId(1), vec![])), "dyn tr1");
    }
}
