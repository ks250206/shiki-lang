//! Affine values move on every read. User containers opt in explicitly.
//! Copyable user types and reusable collections cannot hide a handle.
use crate::types::{Globals, Inference, Ty, TypeScope};
use shiki_syntax::{Diagnostic, Fallible, Program, Span, TUPLE, TypeParam};
use std::collections::HashMap;

impl Globals<'_> {
    // Slots used in reusable storage must stay copyable, even when a
    // constructor leaves them empty. Propagate these restrictions backward
    // along parameter forwarding edges, including mutually recursive types.
    pub(crate) fn collect_copy_slots(&mut self, program: &Program) -> Fallible<()> {
        type Slot<'a> = (&'a str, usize);
        #[derive(Clone, Copy)]
        enum Context<'a> {
            Move,
            Copy,
            Forward(Slot<'a>),
        }
        struct Uses<'a> {
            required: Vec<Slot<'a>>,
            edges: HashMap<Slot<'a>, Vec<Slot<'a>>>,
        }
        impl<'a> Uses<'a> {
            fn visit(
                &mut self,
                g: &Globals<'_>,
                owner: &'a str,
                params: &[TypeParam],
                field: &'a Ty,
                context: Context<'a>,
            ) {
                let mut child = |ty: &'a Ty, slot| self.visit(g, owner, params, ty, slot);
                match field {
                    Ty::Param(n) => {
                        if let Some(i) = params.iter().position(|p| p.text == *n) {
                            match context {
                                Context::Move => {}
                                Context::Copy => self.required.push((owner, i)),
                                Context::Forward(slot) => {
                                    self.edges.entry(slot).or_default().push((owner, i))
                                }
                            }
                        }
                    }
                    Ty::Named(name, args) => {
                        for (i, arg) in args.iter().enumerate() {
                            let next = if name == TUPLE {
                                context
                            } else if g.affine.contains(name) {
                                Context::Forward((name, i))
                            } else {
                                Context::Copy
                            };
                            child(arg, next);
                        }
                    }
                    Ty::Function(args, result, _) => {
                        for arg in args.iter().chain([result.as_ref()]) {
                            child(arg, Context::Move);
                        }
                    }
                    Ty::Option(t) => child(t, context),
                    Ty::Result(t, e) => {
                        child(t, context);
                        child(e, context);
                    }
                    Ty::Shared("Mutex" | "Cell", t)
                    | Ty::Map(_, t)
                    | Ty::EnumMap(_, t)
                    | Ty::Deque(t)
                    | Ty::BinaryHeap(t)
                    | Ty::Soa(t)
                    | Ty::Slice(t)
                    | Ty::Set(t)
                    | Ty::EnumSet(t)
                    | Ty::Array(t)
                    | Ty::Sized(t, _)
                    | Ty::Iterator(t) => child(t, Context::Copy),
                    _ => {}
                }
            }
        }
        // Visit normalized types so an alias for Option[T] can move T, while
        // an alias for Array[T] still requires a reusable element.
        let mut fields = vec![];
        for s in program.structs.iter().filter(|s| s.affine) {
            for (_, ty) in &s.fields {
                fields.push((
                    &s.name.text,
                    &s.generics,
                    self.ty(ty, TypeScope::plain(&s.generics))?,
                ));
            }
        }
        for e in program.enums.iter().filter(|e| e.affine) {
            for ty in e.variants.iter().flat_map(|(_, args)| args) {
                fields.push((
                    &e.name.text,
                    &e.generics,
                    self.ty(ty, TypeScope::plain(&e.generics))?,
                ));
            }
        }
        let mut uses = Uses {
            required: vec![],
            edges: HashMap::new(),
        };
        for (name, params, ty) in &fields {
            uses.visit(self, name, params, ty, Context::Move);
        }
        while let Some((name, index)) = uses.required.pop() {
            if self
                .copy_slots
                .entry(name.into())
                .or_default()
                .insert(index)
            {
                uses.required
                    .extend(uses.edges.remove(&(name, index)).unwrap_or_default());
            }
        }
        Ok(())
    }

    pub(crate) fn check_constructor(&self, owner: &Ty, span: Span) -> Fallible<()> {
        if let Ty::Named(name, _) = owner
            && self.affine.contains(name)
            && !self.owns(name, span)
        {
            return Err(Diagnostic::new(
                "SHK-N004",
                span,
                "only the defining module can construct an affine value",
            ));
        }
        Ok(())
    }

    pub(crate) fn is_affine(&self, ty: &Ty) -> bool {
        match ty {
            Ty::Named(n, fields) if n == TUPLE => fields.iter().any(|t| self.is_affine(t)),
            Ty::Named(n, _) => self.affine.contains(n),
            Ty::Option(t) => self.is_affine(t),
            Ty::Result(t, e) => self.is_affine(t) || self.is_affine(e),
            _ => false,
        }
    }

    pub(crate) fn copyable(&self, ty: &Ty, span: Span, reason: &str) -> Fallible<()> {
        if self.is_affine(ty) {
            return Err(Diagnostic::new(
                "SHK-T013",
                span,
                format!("{reason}: {ty} is affine"),
            ));
        }
        Ok(())
    }

    // Check inferred types as well as annotations. A closure is copyable:
    // capture of an affine binding is rejected independently at lookup.
    pub(crate) fn storage(&self, ty: &Ty, span: Span) -> Fallible<()> {
        if self.affine.is_empty() {
            return Ok(());
        }
        let reusable = |t: &Ty| {
            self.copyable(t, span, "type argument must be copyable")?;
            self.storage(t, span)
        };
        match ty {
            Ty::Named(n, fields) if n == TUPLE => {
                fields.iter().try_for_each(|t| self.storage(t, span))
            }
            Ty::Named(n, args) if self.affine.contains(n) => {
                let slots = self.copy_slots.get(n);
                args.iter().enumerate().try_for_each(|(i, t)| {
                    if slots.is_some_and(|s| s.contains(&i)) {
                        reusable(t)
                    } else {
                        self.storage(t, span)
                    }
                })
            }
            Ty::Named(_, args) => args.iter().try_for_each(reusable),
            Ty::Shared("Mutex" | "Cell", t)
            | Ty::Array(t)
            | Ty::Sized(t, _)
            | Ty::Iterator(t)
            | Ty::Deque(t)
            | Ty::BinaryHeap(t)
            | Ty::Soa(t)
            | Ty::Slice(t)
            | Ty::Set(t)
            | Ty::EnumSet(t)
            | Ty::Map(_, t)
            | Ty::EnumMap(_, t) => reusable(t),
            Ty::Function(params, r, _) => {
                for p in params {
                    self.storage(p, span)?;
                }
                self.storage(r, span)
            }
            Ty::Shared(_, t) | Ty::Option(t) => self.storage(t, span),
            Ty::Result(t, e) => {
                self.storage(t, span)?;
                self.storage(e, span)
            }
            _ => Ok(()),
        }
    }
}

impl Inference {
    // Bindings such as None may only become affine after a later use.
    pub(crate) fn check_moves(&self, g: &Globals<'_>) -> Fallible<()> {
        if g.affine.is_empty() {
            return Ok(());
        }
        for (ty, span, reason) in &self.copy_required {
            g.copyable(&self.resolve(ty), *span, reason)?;
        }
        Ok(())
    }
}
