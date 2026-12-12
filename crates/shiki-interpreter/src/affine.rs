//! Affine values move on every read. User containers opt in explicitly.
//! Copyable user types and reusable collections cannot hide a handle.
use crate::types::{Globals, Inference, Ty};
use shiki_syntax::{Diagnostic, Fallible, Name, Program, Span, TUPLE, Type};
use std::collections::HashMap;

impl Globals<'_> {
    // Slots used in reusable storage must stay copyable, even when a
    // constructor leaves them empty. Propagate these restrictions backward
    // along parameter forwarding edges, including mutually recursive types.
    pub(crate) fn collect_copy_slots(&mut self, program: &Program) {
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
                params: &[Name],
                field: &'a Type,
                context: Context<'a>,
            ) {
                match field {
                    Type::Named(n, args) => {
                        if let Some(i) = params.iter().position(|p| p.text == n.text) {
                            match context {
                                Context::Move => {}
                                Context::Copy => self.required.push((owner, i)),
                                Context::Forward(slot) => {
                                    self.edges.entry(slot).or_default().push((owner, i))
                                }
                            }
                        }
                        for (i, arg) in args.iter().enumerate() {
                            let next = match n.text.as_str() {
                                TUPLE | "Option" | "Result" => context,
                                name if g.affine.contains(name) => Context::Forward((name, i)),
                                _ => Context::Copy,
                            };
                            self.visit(g, owner, params, arg, next);
                        }
                    }
                    Type::Function(args, result) => {
                        // A pure function can be reused even when its inputs
                        // move. Its input/output storage must still be legal.
                        for arg in args.iter().chain([result.as_ref()]) {
                            self.visit(g, owner, params, arg, Context::Move);
                        }
                    }
                    Type::Numeric(_) => {}
                }
            }
        }
        let mut uses = Uses {
            required: vec![],
            edges: HashMap::new(),
        };
        for s in program.structs.iter().filter(|s| s.affine) {
            for (_, ty) in &s.fields {
                uses.visit(self, &s.name.text, &s.generics, ty, Context::Move);
            }
        }
        for e in program.enums.iter().filter(|e| e.affine) {
            for ty in e.variants.iter().flat_map(|(_, args)| args) {
                uses.visit(self, &e.name.text, &e.generics, ty, Context::Move);
            }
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
            Ty::Array(t) | Ty::Iterator(t) | Ty::Set(t) | Ty::Map(_, t) => reusable(t),
            Ty::Function(params, r) => {
                for p in params {
                    self.storage(p, span)?;
                }
                self.storage(r, span)
            }
            Ty::Option(t) => self.storage(t, span),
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
