//! The owners of `Wit.call` sessions (ADR 0364, section 6). The record of the
//! `Session` type of a generated module ends its session when nothing holds it
//! any more. A move therefore takes it out of the variable, and what a scope
//! still owns ends with the frame of the scope.
use super::*;

#[derive(Default)]
#[cfg_attr(target_family = "wasm", allow(dead_code))]
pub(super) struct Owners {
    /// Sessions that this machine opened and no record owns yet.
    opened: Vec<i64>,
    /// Owners without a name, from which the running statement borrows.
    kept: Vec<Value>,
}

impl Vm<'_> {
    #[inline(always)]
    pub(super) fn kept(&self) -> usize {
        self.owners.kept.len()
    }

    /// The end of the statement or expression that borrowed from these.
    #[inline(always)]
    pub(super) fn settle(&mut self, mark: usize) {
        self.owners.kept.truncate(mark);
    }
}

/// There is no `Wit.call` in WebAssembly.
#[cfg(target_family = "wasm")]
impl Vm<'_> {
    #[inline(always)]
    pub(super) fn owning(&self) -> bool {
        false
    }

    pub(super) fn own(&mut self, _: &mut Value) {}

    pub(super) fn take_owner(&self, _: &mut Env, _: &Name) -> Option<Value> {
        None
    }

    pub(super) fn owned_field(
        &mut self,
        _: &Expr,
        _: &Name,
        _: &mut Env,
    ) -> Result<Option<Value>, Exit> {
        Ok(None)
    }

    pub(super) fn keep_shadowed(&self, _: &ScopeFrame, _: &mut ScopeFrame) {}
}

/// Whether `v` owns a session. Only an affine type can, or an Option, Result
/// or tuple around one.
#[cfg(not(target_family = "wasm"))]
fn owns(globals: &Globals, v: &Value) -> bool {
    match v {
        Value::Record(name, fields, _) => {
            fields.owns()
                || globals.affine.contains(name.as_str())
                    && fields.values().any(|v| owns(globals, v))
        }
        Value::Variant(tag, items, _) => {
            (matches!(tag.as_str(), "Some" | "Ok" | "Err")
                || tag == TUPLE
                || globals
                    .variant_owner(tag.as_str())
                    .is_some_and(|owner| globals.affine.contains(owner)))
                && items.iter().any(|v| owns(globals, v))
        }
        _ => false,
    }
}

#[cfg(not(target_family = "wasm"))]
impl Vm<'_> {
    /// Whether the policy allows components at all.
    #[inline(always)]
    pub(super) fn owning(&self) -> bool {
        self.policy.grants_components()
    }

    pub(super) fn opened(&self) -> usize {
        self.owners.opened.len()
    }

    /// The task was cancelled before the program had these sessions.
    pub(super) fn abandon(&mut self, mark: usize) {
        for session in self.owners.opened.drain(mark..) {
            self.policy.wit_sessions.release(session);
        }
    }

    pub(super) fn open(&mut self, function: &Value, result: &Value) {
        if let Value::Lit(Literal::String(name)) = function
            && name.as_str() == shiki_wit::OPEN
            && let Value::Record(_, fields, _) = result
            && let Some(Value::Lit(Literal::Int(session))) = fields.get("session")
        {
            self.owners.opened.push(*session);
        }
    }

    /// `Session { handle }` takes the session that this machine has opened.
    /// `sessions` of owners.shiki looks for the same types.
    #[inline(never)]
    pub(super) fn own(&mut self, value: &mut Value) {
        if let Value::Record(name, fields, _) = value
            && self.globals.affine.contains(name.as_str())
            && fields.len() == 1
            && let Some(Value::Record(_, handle, _)) = fields.get("handle")
            && handle.len() == 1
            && let Some(Value::Lit(Literal::Int(session))) = handle.get("session")
            && let Some(i) = self.owners.opened.iter().position(|s| s == session)
            && let Some(fields) = Arc::get_mut(fields)
        {
            let session = self.owners.opened.swap_remove(i);
            fields.own(Arc::new(self.policy.wit_sessions.owner(session)));
        }
    }

    /// Reading an owner as a value moves it, also where a loop assigns the
    /// variable again.
    #[inline(never)]
    pub(super) fn take_owner(&self, env: &mut Env, name: &Name) -> Option<Value> {
        let slot = env.iter_mut().rev().find_map(|s| s.get_mut(&name.text))?;
        owns(self.globals, slot).then(|| std::mem::replace(slot, UNIT))
    }

    /// `base.field` if `base` owns a session. Reading another owner out of it
    /// moves the whole value. Any other read borrows from it.
    #[inline(never)]
    pub(super) fn owned_field(
        &mut self,
        base: &Expr,
        field: &Name,
        env: &mut Env,
    ) -> Result<Option<Value>, Exit> {
        if let ExprKind::Var(name) = &base.kind {
            let slot = env.iter_mut().rev().find_map(|s| s.get_mut(&name.text));
            let Some(slot) = slot.filter(|slot| owns(self.globals, slot)) else {
                return Ok(None);
            };
            let part = slot.field(&field.text);
            if owns(self.globals, &part) {
                *slot = UNIT;
            }
            return Ok(Some(part));
        }
        let value = self.expr(base, env)?;
        if !owns(self.globals, &value) {
            return Ok(Some(value.into_field(&field.text)));
        }
        let part = value.field(&field.text);
        if !owns(self.globals, &part) {
            self.owners.kept.push(value);
        }
        Ok(Some(part))
    }

    /// A new variable hides an older one of the same scope, which still owns
    /// its value.
    #[inline(never)]
    pub(super) fn keep_shadowed(&self, new: &ScopeFrame, frame: &mut ScopeFrame) {
        let mut names = Vec::new();
        new.for_each(|name, _| names.push(name.to_owned()));
        for name in names {
            let Some(slot) = frame.get_mut(&name) else {
                continue;
            };
            if !owns(self.globals, slot) {
                continue;
            }
            let old = std::mem::replace(slot, UNIT);
            // No name of a program has this form.
            let mut hidden = format!("{name}@");
            while frame.get(&hidden).is_some() {
                hidden.push('@');
            }
            frame.insert(hidden, old);
        }
    }
}
