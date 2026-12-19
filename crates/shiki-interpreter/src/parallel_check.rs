//! Host-side counterpart of infer.parallel_array for explicit Stage 0
//! and commands handed off before the self-hosted checker runs.
use crate::{Checked, Ty, parallel};
use shiki_syntax::{Diagnostic, ExprKind, Fallible};

impl Checked<'_> {
    pub fn has_parallel_arrays(&self) -> bool {
        self.program
            .functions
            .iter()
            .any(|f| parallel::operation(&f.name.text).is_some())
    }

    pub fn check_parallel_arrays(&self) -> Fallible<()> {
        if !self.has_parallel_arrays() {
            return Ok(());
        }
        let functions = self
            .program
            .functions
            .iter()
            .chain(self.program.impls.iter().flat_map(|item| &item.methods))
            .chain(self.program.traits.iter().flat_map(|item| &item.defaults));
        for f in functions {
            let mut error = None;
            f.body.any(&mut |e| {
                let ExprKind::Call(name, args) = &e.kind else {
                    return false;
                };
                if parallel::operation(&name.text).is_none() {
                    return false;
                }
                let Some(cb) = args.last() else { return false };
                let send = |ty| self.globals.transfer(ty, "Send", &f.bounds);
                let valid = match self.type_at(cb.span) {
                    Some(Ty::Function(params, result, _)) => {
                        params.iter().all(|p| send(p) && !self.globals.is_affine(p))
                            && send(result)
                    }
                    _ => false,
                };
                let captures = match &cb.kind {
                    ExprKind::Var(n) => self.globals.functions.contains_key(&n.text),
                    ExprKind::Closure(_) => !cb.any(&mut |expr| {
                        let name = match &expr.kind {
                            ExprKind::Var(n) => n,
                            ExprKind::Call(c, _) => &c.name,
                            _ => return false,
                        };
                        self.closure_captures(cb.span).any(|v| v == name.text)
                            && self.definition(name.span).is_some_and(|d| {
                                d.start < cb.span.start && self.type_at(d).is_some_and(|ty| !send(ty))
                            })
                    }),
                    _ => false,
                };
                if !valid || !captures {
                    error = Some(Diagnostic::new(
                        "SHK-T007",
                        cb.span,
                        "parallel callbacks require reusable Send inputs, Send results and Send captures",
                    ));
                }
                error.is_some()
            });
            if let Some(d) = error {
                return Err(d);
            }
        }
        Ok(())
    }
}
