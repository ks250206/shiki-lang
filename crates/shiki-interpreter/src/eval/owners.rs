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
    /// Owners without a name, from which the running expression borrows.
    kept: Vec<Value>,
    /// What each field read does, by its span, if every call agrees on it.
    reads: crate::types::SpanMap<Read>,
}

/// What reading a field does to the owner that it is read from. The type
/// decides, as in `owned_field` of lower.shiki: an empty Option moves too.
#[derive(Clone, Copy, PartialEq)]
#[cfg_attr(target_family = "wasm", allow(dead_code))]
enum Read {
    /// The field can own a session, so the read takes the whole value apart.
    Move,
    /// The field is a handle, which needs the session that it came from.
    Borrow,
    Copy,
}

impl Vm<'_> {
    #[inline(always)]
    pub(super) fn kept(&self) -> usize {
        self.owners.kept.len()
    }

    /// The end of the expression that borrowed from these.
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
        _: Span,
        _: &mut Env,
    ) -> Result<Option<Value>, Exit> {
        Ok(None)
    }

    pub(super) fn keep_shadowed(&self, _: &ScopeFrame, _: &mut ScopeFrame) {}

    pub(super) fn keep_borrowed(&mut self, _: usize, _: &mut ScopeFrame) {}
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

/// The number of distinct types that `holds` looks into. Native code has the
/// same limit, and refuses a program with a larger type.
#[cfg(not(target_family = "wasm"))]
const BREADTH: usize = 256;

/// The type of the only field of a record.
#[cfg(not(target_family = "wasm"))]
fn only<'g>(globals: &'g Globals, record: &str, field: &str) -> Option<&'g crate::Ty> {
    let fields = globals.records.get(record).filter(|f| f.len() == 1)?;
    fields.get(field)
}

/// The handle of the sessions that `owner` owns, if it is the `Session` type
/// of a generated module. Only such a module has a function that opens one.
#[cfg(not(target_family = "wasm"))]
fn handle<'g>(globals: &'g Globals, owner: &crate::Ty) -> Option<&'g crate::Ty> {
    let crate::Ty::Named(name, args) = owner else {
        return None;
    };
    if !args.is_empty() || !globals.affine.contains(name) {
        return None;
    }
    let handle = only(globals, name, "handle")?;
    let crate::Ty::Named(reference, _) = handle else {
        return None;
    };
    let number = only(globals, reference, "session")?;
    let opens = |f: &crate::types::Signature| {
        f.params.is_empty()
            && matches!(&f.result, crate::Ty::Result(t, e) if **t == *owner && **e == crate::Ty::String)
    };
    (*number == crate::Ty::Int && globals.functions.values().any(opens)).then_some(handle)
}

/// Whether `ty` is the type of the handle of a session.
#[cfg(not(target_family = "wasm"))]
fn borrowed(globals: &Globals, ty: &crate::Ty) -> bool {
    let mut owners = globals.affine.iter();
    owners.any(|name| handle(globals, &crate::Ty::Named(name.clone(), vec![])) == Some(ty))
}

/// Whether the type still depends on the call of a generic function.
#[cfg(not(target_family = "wasm"))]
fn open(ty: &crate::Ty) -> bool {
    let mut found = false;
    ty.substitute(&mut |t| {
        found |= matches!(t, crate::Ty::Param(_) | crate::Ty::Projection(..));
        None
    });
    found
}

/// Whether a value of the type can own a session: `holds` of owners.shiki.
#[cfg(not(target_family = "wasm"))]
fn holds(globals: &Globals, ty: &crate::Ty, seen: &mut Vec<crate::Ty>) -> bool {
    use crate::Ty;
    let (name, args) = match ty {
        Ty::Option(t) => return holds(globals, t, seen),
        Ty::Result(t, e) => return holds(globals, t, seen) || holds(globals, e, seen),
        Ty::Named(name, args) if name == TUPLE => {
            return args.iter().any(|t| holds(globals, t, seen));
        }
        Ty::Named(name, args) if globals.affine.contains(name) => (name, args),
        _ => return false,
    };
    if handle(globals, ty).is_some() {
        return true;
    }
    if seen.len() >= BREADTH || seen.contains(ty) {
        return false;
    }
    seen.push(ty.clone());
    let params = globals.type_parameters(name).unwrap_or_default();
    let mut part = |t: &Ty| {
        let t = t.substitute(&mut |t| match t {
            Ty::Param(p) => args.get(params.iter().position(|q| q == p)?).cloned(),
            _ => None,
        });
        holds(globals, &t, seen)
    };
    if let Some(fields) = globals.records.get(name) {
        return fields.values().any(part);
    }
    let tags = globals.enums.get(name).into_iter().flatten();
    let payloads = tags.filter_map(|tag| globals.variants.get(tag));
    payloads.flat_map(|(_, ts)| ts).any(&mut part)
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

    /// `value` is what the field at `span` has now.
    fn read(&mut self, span: Span, value: &Value) -> Read {
        if let Some(read) = self.owners.reads.get(&span) {
            return *read;
        }
        let ty = self.types.get(&span);
        let read = match ty {
            Some(ty) if holds(self.globals, ty, &mut Vec::new()) => Read::Move,
            Some(ty) if borrowed(self.globals, ty) => Read::Borrow,
            Some(ty) if !open(ty) => Read::Copy,
            // Calls of a generic function share this span, and each has types
            // of its own, so only the value tells what this one needs. An
            // empty value hides nothing: the checker lets no owner stand for
            // a type parameter of a function.
            _ if owns(self.globals, value) => return Read::Move,
            _ => {
                let handle = matches!(value, Value::Record(name, ..)
                    if borrowed(self.globals, &crate::Ty::Named(name.to_string(), vec![])));
                return if handle { Read::Borrow } else { Read::Copy };
            }
        };
        self.owners.reads.insert(span, read);
        read
    }

    /// `base.field` if `base` owns a session. Reading a part that can own one
    /// moves the whole value. Any other read leaves it to its variable, and a
    /// value without a name ends, unless the result borrows from it.
    #[inline(never)]
    pub(super) fn owned_field(
        &mut self,
        base: &Expr,
        field: &Name,
        span: Span,
        env: &mut Env,
    ) -> Result<Option<Value>, Exit> {
        if let ExprKind::Var(name) = &base.kind {
            let slot = env.iter_mut().rev().find_map(|s| s.get_mut(&name.text));
            let Some(slot) = slot.filter(|slot| owns(self.globals, slot)) else {
                return Ok(None);
            };
            let part = slot.field(&field.text);
            if self.read(span, &part) == Read::Move {
                *slot = UNIT;
            }
            return Ok(Some(part));
        }
        let value = self.expr(base, env)?;
        if !owns(self.globals, &value) {
            return Ok(Some(value.into_field(&field.text)));
        }
        let part = value.field(&field.text);
        if self.read(span, &part) == Read::Borrow {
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
            hide(frame, &name, old);
        }
    }

    /// The statement has borrowed from these for a variable, as in
    /// `let h = open()?.handle`. They end with the scope.
    #[inline(always)]
    pub(super) fn keep_borrowed(&mut self, mark: usize, frame: &mut ScopeFrame) {
        for owner in self.owners.kept.drain(mark..) {
            hide(frame, "", owner);
        }
    }
}

/// Leaves `owner` to the scope under a name that no program can have.
#[cfg(not(target_family = "wasm"))]
fn hide(frame: &mut ScopeFrame, name: &str, owner: Value) {
    let mut hidden = format!("{name}@");
    while frame.get(&hidden).is_some() {
        hidden.push('@');
    }
    frame.insert(hidden, owner);
}
