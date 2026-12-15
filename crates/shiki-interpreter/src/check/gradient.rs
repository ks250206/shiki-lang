//! `grad`, `value_and_grad` and `hvp` on a struct or tuple of parameters
//! (ADR 0164). Its leaves are `F64`, `Array[F64]` and tensors, possibly in
//! nested structs and tuples; the gradient has the same type.
use super::*;

impl Checker<'_> {
    /// The signature of a differentiation method on a struct or tuple, or
    /// `None` when `name` is not one or `ty` is not a struct or tuple.
    pub(super) fn parameter_gradient(&self, ty: &Ty, name: &Name) -> Fallible<Option<Ty>> {
        if !matches!(name.text.as_str(), "grad" | "value_and_grad" | "hvp") {
            return Ok(None);
        }
        let ty = self.inf.resolve(ty);
        let Ty::Named(record, _) = &ty else {
            return Ok(None);
        };
        // A field of that name is called like any other function field.
        if record != TUPLE
            && self
                .globals
                .records
                .get(record)
                .is_none_or(|fields| fields.contains_key(&name.text))
        {
            return Ok(None);
        }
        self.differentiable(&ty, &ty, name)?;
        let loss = Ty::pure_fn(vec![ty.clone()], Box::new(Ty::F64));
        let result = if name.text == "value_and_grad" {
            Ty::Named(TUPLE.into(), vec![Ty::F64, ty.clone()])
        } else {
            ty.clone()
        };
        let params = if name.text == "hvp" {
            vec![loss, ty.clone()]
        } else {
            vec![loss]
        };
        Ok(Some(Ty::Function(
            params,
            Box::new(Ty::Result(Box::new(result), Box::new(Ty::String))),
            EffectRow::default(),
        )))
    }

    /// Check that every leaf of `part` is differentiable. The gradient is a
    /// new value of each struct, so each must be one the call site could
    /// build with a literal: no invariant, not affine, every field visible.
    fn differentiable(&self, whole: &Ty, part: &Ty, name: &Name) -> Fallible<()> {
        let reject = |why: String| {
            Err(Diagnostic::new(
                "SHK-T009",
                name.span,
                format!(
                    "'{}' needs a struct or tuple whose fields are F64, Array[F64], tensors or such structs and tuples; {why}",
                    name.text
                ),
            ))
        };
        match part {
            Ty::F64 | Ty::Numeric(Numeric::Tensor(..)) | Ty::Shape(..) => Ok(()),
            Ty::Array(t) if **t == Ty::F64 => Ok(()),
            Ty::Named(n, args) if n == TUPLE => args
                .iter()
                .try_for_each(|t| self.differentiable(whole, t, name)),
            Ty::Named(record, _) if self.globals.records.contains_key(record) => {
                let shown = display_name(record);
                if self.globals.guarded(record) {
                    return reject(format!(
                        "{shown} has an invariant that a gradient need not satisfy"
                    ));
                }
                if self.globals.affine.contains(record) {
                    return reject(format!("{shown} is affine"));
                }
                let mut fields: Vec<_> = self.globals.records[record].iter().collect();
                fields.sort_by(|a, b| a.0.cmp(b.0));
                for (field, template) in fields {
                    if self.globals.private_field(record, field, name.span) {
                        return reject(format!("field '{field}' of {shown} is private here"));
                    }
                    let t = self.globals.specialize(part, template);
                    self.differentiable(whole, &t, name)?;
                }
                Ok(())
            }
            other => reject(format!("{whole} contains {other}")),
        }
    }
}
