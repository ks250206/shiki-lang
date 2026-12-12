//! Affine values move on every read. Only tuples and the two built-in sums
//! propagate affinity implicitly. Copyable user types cannot hide a handle.
use crate::types::{Globals, Inference, Ty};
use shiki_syntax::{Diagnostic, Fallible, Span, TUPLE};

impl Globals<'_> {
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
