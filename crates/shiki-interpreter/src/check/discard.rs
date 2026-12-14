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
            || e.any(&mut |e| controls(e) || traps(e))
        {
            return;
        }
        let local = |name: &str| self.locals.iter().rev().find(|(n, ..)| n == name);
        let type_at = |span: Span| {
            (self.types.iter().rev())
                .find(|(s, _)| *s == span)
                .map(|(_, t)| self.inf.resolve(t))
        };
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
                } || self.globals.traits.iter().any(|(name, t)| {
                    !STANDARD.contains(&name.as_str()) && t.methods.contains_key(&method.text)
                });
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

/// Control flow and updates of local bindings make a statement useful even
/// when its value is discarded.
fn controls(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Try(_)
        | ExprKind::Return(_)
        | ExprKind::Break(..)
        | ExprKind::Continue(_)
        | ExprKind::While(..)
        | ExprKind::For(..) => true,
        ExprKind::Unary(op, _) => matches!(op.as_str(), "await" | "yield" | "defer"),
        ExprKind::Block(statements, _) => statements
            .iter()
            .any(|s| matches!(s, Statement::Assign(..) | Statement::Assert(_))),
        _ => false,
    }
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
