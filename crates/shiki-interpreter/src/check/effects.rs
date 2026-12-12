//! Rank-one effect rows. A declaration binds its tail. In its body the
//! same variable is rigid, including when a callback is stored or forwarded.
use super::*;

impl Checker<'_> {
    pub(super) fn apply_declared(&mut self, name: &Name, ty: Ty, args: &[Expr]) -> Fallible<Ty> {
        self.apply_rows(name, ty, args, true)
    }

    pub(super) fn apply(&mut self, name: &Name, ty: Ty, args: &[Expr]) -> Fallible<Ty> {
        self.apply_rows(name, ty, args, false)
    }

    fn apply_rows(
        &mut self,
        name: &Name,
        ty: Ty,
        args: &[Expr],
        declaration: bool,
    ) -> Fallible<Ty> {
        let Ty::Function(params, result, mut row) = ty else {
            return Err(Diagnostic::new(
                "SHK-T001",
                name.span,
                format!("{ty} is not callable"),
            ));
        };
        arity(name, params.len(), args.len())?;
        let variable = if declaration { row.tail.take() } else { None };
        let mut diverges = false;
        for (arg, param) in args.iter().zip(params) {
            let mut actual = self.expr(arg)?;
            if actual == Ty::Never {
                diverges = true;
                continue;
            }
            if let Ty::Function(_, _, limit) = &param
                && let Ty::Function(_, _, supplied) = &mut actual
            {
                if variable.is_some() && limit.tail == variable {
                    // Least solution of all callback subset constraints.
                    // Only the fixed part of this particular callback is
                    // discharged. A forwarded tail stays symbolic.
                    row.labels
                        .extend(supplied.labels.difference(&limit.labels).cloned());
                    if let Some(tail) = &supplied.tail {
                        row.tail = Some(tail.clone());
                    }
                } else if !supplied.labels.is_subset(&limit.labels)
                    || (supplied.tail.is_some() && supplied.tail != limit.tail)
                {
                    return Err(Diagnostic::new(
                        "SHK-E001",
                        arg.span,
                        format!("expected callback {param}, found {actual}"),
                    ));
                }
                // Widen just this argument, never the type of its binding
                // or any nested function type.
                *supplied = limit.clone();
            }
            self.inf.unify(&param, &actual, arg.span)?;
        }
        for label in &row.labels {
            self.require(label, name.span)?;
        }
        if let Some(tail) = &row.tail
            && (self.contract || row.tail != self.effects.tail)
        {
            return Err(Diagnostic::new(
                "SHK-E001",
                name.span,
                format!("call requires the effect row '| {tail}'"),
            ));
        }
        self.inf.solve_items(self.globals)?;
        let result = self.inf.resolve(&result);
        result.check_shapes(name.span)?;
        Ok(if diverges { Ty::Never } else { result })
    }

    // capture : (fn() -> T ! {Console | e}) -> (T, String) ! e
    // handle  : (fn() -> T ! {Console | e}, fn(String) -> Unit ! e) -> T ! e
    pub(super) fn console_handler(&mut self, name: &Name, args: &[Expr]) -> Fallible<Ty> {
        let result = self.inf.fresh();
        let row = EffectRow {
            labels: Effects::new(),
            tail: Some("e".into()),
        };
        let mut handled = row.clone();
        handled.labels.insert("Console".into());
        let mut params = vec![Ty::Function(vec![], Box::new(result.clone()), handled)];
        let output = if name.text == "Console.capture" {
            Ty::Named(TUPLE.into(), vec![result, Ty::String])
        } else {
            params.push(Ty::Function(
                vec![Ty::String],
                Box::new(Ty::Unit),
                row.clone(),
            ));
            result
        };
        self.apply_declared(name, Ty::Function(params, Box::new(output), row), args)
    }
}
