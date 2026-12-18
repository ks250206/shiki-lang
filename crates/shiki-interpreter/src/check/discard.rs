//! Discarded values of expressions without effects (ADR 0122). Values
//! never change in place, so `xs.push(2)` as a statement does nothing.
use super::*;

impl Checker<'_> {
    /// Record that an effectful operation was checked, handled or not.
    pub(super) fn performs(&self) {
        self.performed.set(self.performed.get() + 1);
    }

    /// Report the statement `e` of type `ty` when it performed no effect:
    /// its value is the only thing it computes. Calls of declared functions
    /// and methods stay allowed: their bodies may check contracts and
    /// assertions, as a test does with `f(0)`.
    pub(super) fn discarded(&mut self, e: &Expr, ty: &Ty) {
        let ty = self.inf.resolve(ty);
        if matches!(ty, Ty::Unit | Ty::Never | Ty::Var(_))
            || e.span.is_synthetic()
            || self.ghost
            || self.proof
        {
            return;
        }
        let local = |name: &str| self.locals.iter().rev().find(|(n, ..)| n == name);
        let type_at = |span: Span| {
            (self.types.iter().rev())
                .find(|(s, _)| *s == span)
                .map(|(_, t)| self.inf.resolve(t))
        };
        let method_info = if let ExprKind::Method(receiver, method, _) = &e.kind {
            let receiver_ty = type_at(receiver.span);
            let declared = match &receiver_ty {
                // A field holding a function is called like a method.
                Some(Ty::Named(record, _)) => {
                    self.globals
                        .methods
                        .get(record)
                        .is_some_and(|m| m.contains_key(&method.text))
                        || self
                            .globals
                            .records
                            .get(record)
                            .is_some_and(|f| f.contains_key(&method.text))
                }
                Some(Ty::Param(_) | Ty::Dyn(..)) | None => true,
                _ => false,
            } || receiver_ty.as_ref().is_some_and(|rty| {
                self.globals.traits.iter().any(|(name, t)| {
                    !STANDARD.contains(&name.as_str())
                        && t.methods.contains_key(&method.text)
                        && self.globals.implements(rty, name, self.bounds)
                })
            });
            Some((receiver_ty, declared))
        } else {
            None
        };
        let same_type_pure_method = match (&e.kind, &method_info) {
            (ExprKind::Method(_, method, _), Some((receiver_ty, false))) => {
                !matches!(
                    method.text.as_str(),
                    "unwrap" | "expect" | "unwrap_err" | "expect_err"
                ) && receiver_ty.as_ref() == Some(&ty)
            }
            _ => false,
        };
        if same_type_pure_method {
            if e.any(&mut diverges_or_assigns) {
                return;
            }
        } else if e.any(&mut |e| controls(e) || traps(e)) {
            return;
        }
        let message = match &e.kind {
            ExprKind::Call(name, _)
                if local(&name.text).is_some()
                    || self.globals.functions.contains_key(&name.text)
                    || self.globals.operations.contains_key(&name.text) =>
            {
                return;
            }
            ExprKind::Apply(..) => return,
            ExprKind::Method(receiver, method, _) => {
                let Some((receiver_ty, declared)) = method_info else {
                    unreachable!("method_info populated for ExprKind::Method");
                };
                if declared {
                    return;
                }
                match &receiver.kind {
                    ExprKind::Var(name) if receiver_ty.as_ref() == Some(&ty) => {
                        let mutable = local(&name.text).is_some_and(|(_, _, m, _)| *m);
                        let (x, m) = (&name.text, &method.text);
                        let fix = if mutable {
                            format!("write `{x} = {x}.{m}(...)` to keep it")
                        } else {
                            format!(
                                "declare `let mut {x}` and write `{x} = {x}.{m}(...)` to keep it"
                            )
                        };
                        format!(
                            "the result of {x}.{m}(...) is discarded: {m} returns a new {ty} and does not change {x}; {fix}"
                        )
                    }
                    _ => format!(
                        "the result of .{}(...) is discarded: it returns a value of type {ty} and has no effect; use the value, or write `let _ = ...` to discard it",
                        method.text
                    ),
                }
            }
            _ => format!(
                "this expression has no effect: its value of type {ty} is discarded; use the value, or write `let _ = ...` to discard it"
            ),
        };
        self.discards
            .push(Diagnostic::new("SHK-T015", e.span, message));
    }
}

/// Control flow other than `?` (which still returns normally on `Ok`/`Some`)
/// and local updates inside an argument of a discarded value-returning method.
fn diverges_or_assigns(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Return(_)
        | ExprKind::Break(..)
        | ExprKind::Continue(_)
        | ExprKind::While(..)
        | ExprKind::For(..) => true,
        ExprKind::Unary(op, _) => matches!(op.as_str(), "await" | "yield" | "defer" | "errdefer"),
        ExprKind::Block(statements, _) => statements
            .iter()
            .any(|s| matches!(s, Statement::Assign(..) | Statement::Assert(_))),
        _ => false,
    }
}

/// Control flow and updates of local bindings make a statement useful even
/// when its value is discarded.
fn controls(e: &Expr) -> bool {
    matches!(e.kind, ExprKind::Try(_)) || diverges_or_assigns(e)
}

/// Operations that stop the program on a bad value: a statement such as
/// `o.unwrap()` or `xs[i]` checks that value, so its result may be dropped.
fn traps(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Index(..) => true,
        ExprKind::Binary(op, _, divisor) => {
            matches!(op.as_str(), "/" | "%") && !matches!(divisor.kind, ExprKind::Lit(_))
        }
        ExprKind::Method(_, method, _) => matches!(
            method.text.as_str(),
            "unwrap" | "expect" | "unwrap_err" | "expect_err"
        ),
        _ => false,
    }
}
