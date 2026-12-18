//! Standard traits in expressions (ADR 0104). The checker resolves each use
//! of a standard trait and records a replacement expression made only of
//! existing forms: a method call under a hook name (`p.@cmp(q)`), a call of
//! a static impl method (`P.@default()`) or of a runtime intrinsic
//! (`@static`, `@iterate`). Every backend lowers the replacement instead of
//! the source expression, so dispatch is identical on all targets.
use super::*;
use std::sync::Arc;

pub(super) fn site(e: &Expr) -> usize {
    std::ptr::from_ref(e) as usize
}

/// Whether `f` takes at least one hidden `@T` type-witness parameter.
pub(super) fn has_witness(f: &shiki_syntax::Function) -> bool {
    f.params.iter().any(|(p, _)| p.text.starts_with('@'))
}

/// Placeholder prefix of a witness decided at the end of a function.
const WITNESS: char = '\u{0}';
/// Starts the placeholder of a conversion's witness (ADR 0204).
const CODEC_WITNESS: char = '\u{1}';

/// The witness of a type parameter that has none of its own, passed to an
/// operator bound only (ADR 0163). It names no type, so the operator hooks
/// dispatch on the values.
const OPAQUE: &str = "?";

pub(super) fn name(text: &str, span: Span) -> Name {
    Name {
        public: false,
        text: text.into(),
        span,
    }
}

/// A span with no recorded type, for a synthesized wrapper whose type
/// differs from the expression it wraps.
pub(super) fn at_end(span: Span) -> Span {
    Span {
        start: span.end,
        ..span
    }
}

pub(super) fn call(text: &str, span: Span, args: Vec<Expr>) -> Expr {
    Expr {
        span,
        kind: ExprKind::Call(name(text, span).into(), args),
    }
}

pub(super) fn method(receiver: Expr, text: &str, span: Span, args: Vec<Expr>) -> Expr {
    Expr {
        span,
        kind: ExprKind::Method(Box::new(receiver), name(text, span), args),
    }
}

fn string(text: &str, span: Span) -> Expr {
    Expr {
        span,
        kind: ExprKind::Lit(Literal::String(text.into())),
    }
}

/// A deep copy in which `replace` may substitute any subexpression.
pub(super) fn rebuild(e: &Expr, replace: &dyn Fn(&Expr) -> Option<Expr>) -> Expr {
    use ExprKind::*;
    if let Some(r) = replace(e) {
        return r;
    }
    let sub = |x: &Expr| rebuild(x, replace);
    let boxed = |x: &Expr| Box::new(rebuild(x, replace));
    let all = |xs: &[Expr]| xs.iter().map(|x| rebuild(x, replace)).collect::<Vec<_>>();
    let fields = |fs: &[(Name, Expr)]| {
        fs.iter()
            .map(|(n, v)| (n.clone(), rebuild(v, replace)))
            .collect::<Vec<_>>()
    };
    let spec = |s: &LoopSpec| LoopSpec {
        form: s.form.clone(),
        label: s.label.clone(),
        invariants: s.invariants.iter().map(|x| rebuild(x, replace)).collect(),
        decreases: s.decreases.as_ref().map(|x| rebuild(x, replace)),
    };
    let kind = match &e.kind {
        Break(l, v) => Break(l.clone(), v.as_deref().map(boxed)),
        Continue(_) | Lit(_) | Var(_) | Return(None) => e.kind.clone(),
        Construct(n, v, csv) => Construct(n.clone(), boxed(v), *csv),
        Call(c, args) => Call(c.clone(), all(args)),
        Apply(f, args) => Apply(boxed(f), all(args)),
        Closure(c) => Closure(Arc::new(shiki_syntax::Closure {
            effects: c.effects.clone(),
            params: c.params.clone(),
            result: c.result.clone(),
            body: sub(&c.body),
            from_use: c.from_use,
        })),
        Array(xs) => Array(all(xs)),
        Index(a, b) => Index(boxed(a), boxed(b)),
        Method(v, n, args) => Method(boxed(v), n.clone(), all(args)),
        Struct(c, fs) => Struct(c.clone(), fields(fs)),
        Validated(c, fs) => Validated(c.clone(), fields(fs)),
        DefaultStruct(c, fs) => DefaultStruct(c.clone(), fields(fs)),
        Update(c, fs, base) => Update(c.clone(), fields(fs), boxed(base)),
        Field(v, n) => Field(boxed(v), n.clone()),
        Unary(op, v) => Unary(op.clone(), boxed(v)),
        Binary(op, a, b) => Binary(op.clone(), boxed(a), boxed(b)),
        Block(stmts, tail) => Block(
            stmts
                .iter()
                .map(|s| match s {
                    Statement::Bind(p, t, v) => Statement::Bind(p.clone(), t.clone(), sub(v)),
                    Statement::Let {
                        mutable,
                        local,
                        name,
                        annotation,
                        value,
                    } => Statement::Let {
                        mutable: *mutable,
                        local: *local,
                        name: name.clone(),
                        annotation: annotation.clone(),
                        value: sub(value),
                    },
                    Statement::Assign(n, places, op, v) => Statement::Assign(
                        n.clone(),
                        places
                            .iter()
                            .map(|p| match p {
                                Place::Field(f) => Place::Field(f.clone()),
                                Place::Index(i) => Place::Index(sub(i)),
                            })
                            .collect(),
                        op.clone(),
                        sub(v),
                    ),
                    Statement::Assert(v) => Statement::Assert(sub(v)),
                    Statement::Discard(v) => Statement::Discard(sub(v)),
                })
                .collect(),
            tail.as_deref().map(boxed),
        ),
        If(c, y, n) => If(boxed(c), boxed(y), n.as_deref().map(boxed)),
        While(c, s, body) => While(boxed(c), Box::new(spec(s)), boxed(body)),
        For(p, items, s, body) => For(p.clone(), boxed(items), Box::new(spec(s)), boxed(body)),
        Match(v, arms) => Match(
            boxed(v),
            arms.iter()
                .map(|a| Arm {
                    implicit: a.implicit,
                    let_else: a.let_else,
                    pattern: a.pattern.clone(),
                    guard: a.guard.as_ref().map(sub),
                    body: sub(&a.body),
                })
                .collect(),
        ),
        Try(v) => Try(boxed(v)),
        Return(Some(v)) => Return(Some(boxed(v))),
        Quantifier(b, n, t, body) => Quantifier(*b, n.clone(), t.clone(), boxed(body)),
    };
    Expr { span: e.span, kind }
}

/// A built-in type that a static call names: also a narrow float, as in
/// `F32.from(h)` (ADR 0206).
fn static_target(owner: &str) -> Option<Ty> {
    builtin_target(owner).or_else(|| Dtype::named(owner).map(Ty::Narrow))
}

/// What a standard trait made of a method call.
pub(super) enum Resolved {
    /// Not a standard-trait method: continue with the ordinary lookup.
    No,
    /// Checked and elaborated, with this result type.
    Done(Ty),
    /// A custom iterator used as `Iterator[T]`: continue with this receiver.
    Receiver(Ty),
}

pub(super) fn user(ty: &Ty) -> bool {
    match ty {
        Ty::Param(_) => true,
        Ty::Named(n, _) => n != TUPLE && crate::value::exact_kind(n).is_none(),
        _ => false,
    }
}

impl Checker<'_> {
    /// A copy of `e` with every rewrite recorded inside it applied.
    pub(super) fn elaborated(&self, e: &Expr) -> Expr {
        if self.rewrites.is_empty() {
            return e.clone();
        }
        rebuild(e, &|x| self.rewrites.get(&site(x)).cloned())
    }

    pub(super) fn elaborated_all(&self, args: &[Expr]) -> Vec<Expr> {
        args.iter().map(|a| self.elaborated(a)).collect()
    }

    fn record(&mut self, here: Option<(usize, Span)>, e: Expr) {
        if let Some((site, _)) = here {
            self.rewrites.insert(site, e);
        }
    }

    fn standard_bound(&self, param: &str, interface: &str) -> bool {
        self.globals.standard(interface)
            && self.bounds.iter().any(|(p, b)| {
                p.text == param && self.globals.standard(&b.text) && b.text == interface
            })
    }

    /// The witness descriptor of `ty` for a static trait call.
    fn witness(&mut self, ty: &Ty, span: Span) -> Fallible<Expr> {
        self.witness_of(ty, span, false)
    }

    /// The witness of `ty`. One that only serves operator bounds (ADR 0163)
    /// may describe a type parameter without a witness of its own, such as
    /// one of an async function or an impl: none of them is a fixed-width
    /// integer, so the operators dispatch on the values.
    fn witness_of(&mut self, ty: &Ty, span: Span, operators: bool) -> Fallible<Expr> {
        let ty = self.inf.resolve(ty);
        if !ty.ambiguous() {
            return self.described_for(&ty, span, operators);
        }
        // Decided at the end of the function. A closure that may need it
        // captures every witness in scope now, while its frame is open.
        if !self.closures.is_empty() {
            let locals: Vec<String> = self
                .locals
                .iter()
                .filter(|(n, ..)| n.starts_with('@'))
                .map(|(n, ..)| n.clone())
                .collect();
            for local in locals {
                self.lookup(&name(&local, span))?;
            }
        }
        let key = format!("{WITNESS}{}", self.witnesses.len());
        self.witnesses.push((key.clone(), ty, span, operators));
        Ok(string(&key, at_end(span)))
    }

    /// [`Checker::described`], with the leniency of [`Checker::witness_of`].
    fn described_for(&mut self, ty: &Ty, span: Span, operators: bool) -> Fallible<Expr> {
        if operators
            && let Ty::Param(p) = ty
            && self.lookup(&name(&format!("@{p}"), span))?.is_none()
        {
            return Ok(string(OPAQUE, at_end(span)));
        }
        self.described(ty, span)
    }

    /// The witness of type parameter `p` in scope, if its function takes one.
    fn operator_witness(&mut self, p: &str, span: Span) -> Fallible<Option<Expr>> {
        let local = format!("@{p}");
        let span = at_end(span);
        Ok(self.lookup(&name(&local, span))?.map(|_| Expr {
            span,
            kind: ExprKind::Var(name(&local, span)),
        }))
    }

    /// `a op b` or `-a` through an operator bound on `p`: the hook dispatches
    /// on the witness of `p` when its function takes one, so a fixed-width
    /// integer keeps its width's overflow rule (ADR 0163).
    fn operator_call(
        &mut self,
        p: &str,
        hook_name: &str,
        span: Span,
        operands: Vec<Expr>,
    ) -> Fallible<Expr> {
        let Some(witness) = self.operator_witness(p, span)? else {
            let mut operands = operands.into_iter();
            let receiver = operands.next().expect("an operand");
            return Ok(method(receiver, hook_name, span, operands.collect()));
        };
        let mut args = vec![witness, string(hook_name, at_end(span))];
        args.extend(operands);
        Ok(call("@static", span, args))
    }

    /// A descriptor expression: a literal, or a concatenation that reads the
    /// witnesses of the enclosing function's type parameters.
    fn described(&mut self, ty: &Ty, span: Span) -> Fallible<Expr> {
        let span = at_end(span);
        if let Some(d) = descriptor(ty) {
            return Ok(string(&d, span));
        }
        let concat = |a: Expr, b: Expr| Expr {
            span,
            kind: ExprKind::Binary("+".into(), Box::new(a), Box::new(b)),
        };
        let (head, args): (&str, Vec<&Ty>) = match ty {
            Ty::Param(p) => {
                let local = format!("@{p}");
                if self.lookup(&name(&local, span))?.is_none() {
                    return Err(Diagnostic::new(
                        "SHK-T007",
                        span,
                        format!(
                            "a static trait call through {} needs a bound on the function (Default, Parse, Codec or a trait that declares the associated function)",
                            display_name(p)
                        ),
                    ));
                }
                return Ok(Expr {
                    span,
                    kind: ExprKind::Var(name(&local, span)),
                });
            }
            Ty::Named(n, args) if n == TUPLE => ("@tuple", args.iter().collect()),
            Ty::Named(n, args) => (n.as_str(), args.iter().collect()),
            Ty::Array(t) => ("Array", vec![t]),
            Ty::Option(t) => ("Option", vec![t]),
            Ty::Set(t) => ("Set", vec![t]),
            Ty::Deque(t) => ("Deque", vec![t]),
            Ty::Result(a, b) => ("Result", vec![a, b]),
            Ty::Map(a, b) => ("Map", vec![a, b]),
            Ty::EnumSet(t) => ("EnumSet", vec![t]),
            Ty::EnumMap(a, b) => ("EnumMap", vec![a, b]),
            _ => {
                return Err(Diagnostic::new(
                    "SHK-T003",
                    span,
                    format!("cannot infer {ty} for a static trait call; add a type annotation"),
                ));
            }
        };
        let mut out = string(&format!("{head}["), span);
        for (i, arg) in args.into_iter().enumerate() {
            if i > 0 {
                out = concat(out, string(",", span));
            }
            let part = self.described(arg, span)?;
            out = concat(out, part);
        }
        Ok(concat(out, string("]", span)))
    }

    /// A placeholder for the witness of a conversion's data type, which
    /// [`Checker::witness_codecs`] settles once the type is known.
    pub(super) fn codec_witness(&mut self, callee: &Name, data: &Ty) -> Expr {
        let key = format!("{CODEC_WITNESS}{}", self.generic_codecs.len());
        let enclosing = self.closures.iter().map(|&(s, _)| s).collect();
        self.generic_codecs
            .push((callee.clone(), data.clone(), enclosing));
        string(&key, at_end(callee.span))
    }

    /// Settle the witness each Json, Toml or Yaml conversion in a function
    /// with a `Codec` bound passes as its last argument (ADR 0204). The
    /// returned calls convert a type parameter, through the shape their
    /// witness names at run time; the others ignore the witness.
    pub(super) fn witness_codecs(&mut self) -> Fallible<HashSet<Span>> {
        let mut witnessed = HashSet::new();
        if self.generic_codecs.is_empty() {
            return Ok(witnessed);
        }
        let mut settled = HashMap::new();
        for (i, (callee, data, enclosing)) in std::mem::take(&mut self.generic_codecs)
            .into_iter()
            .enumerate()
        {
            let ty = self.inf.resolve(&data);
            let span = at_end(callee.span);
            let mut params = vec![];
            ty.substitute(&mut |t| {
                if let Ty::Param(p) = t
                    && !params.contains(p)
                {
                    params.push(p.clone());
                }
                None
            });
            let codec = |p: &String| {
                self.bounds
                    .iter()
                    .any(|(q, b)| q.text == *p && b.text == "Codec")
            };
            // Without the bound the conversion reports the parameter.
            let witness = if params.is_empty() || !params.iter().all(codec) {
                string(&descriptor(&ty).unwrap_or_default(), span)
            } else {
                for p in &params {
                    let hidden = format!("@{p}");
                    if self.lookup(&name(&hidden, span))?.is_none() {
                        return Err(Diagnostic::new(
                            "SHK-T007",
                            callee.span,
                            format!(
                                "{} on {} needs its type at run time, which only a top-level generic function with the bound {}: Codec receives; move the conversion into one, as in fn decode[{}: Codec](s: String) -> Result[{}, String]",
                                callee.text,
                                display_name(p),
                                display_name(p),
                                display_name(p),
                                display_name(p)
                            ),
                        ));
                    }
                    // Forward the witness through every enclosing closure so
                    // conversions inside sync/async closures can read `@p`.
                    for &closure_span in &enclosing {
                        self.captures
                            .entry(closure_span)
                            .or_default()
                            .insert(hidden.clone());
                    }
                }
                witnessed.insert(callee.span);
                self.described(&ty, span)?
            };
            settled.insert(format!("{CODEC_WITNESS}{i}"), witness);
        }
        for v in self.rewrites.values_mut() {
            *v = rebuild(v, &|x| match &x.kind {
                ExprKind::Lit(Literal::String(s))
                    if x.span.start == x.span.end && s.starts_with(CODEC_WITNESS) =>
                {
                    settled.get(s.as_ref()).cloned()
                }
                _ => None,
            });
        }
        Ok(witnessed)
    }

    /// Replace each deferred witness and hand over this function's rewrites.
    pub(super) fn finish_rewrites(&mut self) -> Fallible<HashMap<usize, Expr>> {
        let mut rewrites = std::mem::take(&mut self.rewrites);
        if self.witnesses.is_empty() {
            return Ok(rewrites);
        }
        let mut descriptors = HashMap::new();
        for (key, ty, span, operators) in std::mem::take(&mut self.witnesses) {
            let ty = self.inf.resolve(&ty);
            descriptors.insert(key, self.described_for(&ty, span, operators));
        }
        let error: std::cell::RefCell<Option<Diagnostic>> = std::cell::RefCell::new(None);
        for v in rewrites.values_mut() {
            *v = rebuild(v, &|x| match &x.kind {
                ExprKind::Lit(Literal::String(s))
                    if x.span.start == x.span.end && s.starts_with(WITNESS) =>
                {
                    match descriptors.get(s.as_str())? {
                        Ok(e) => Some(e.clone()),
                        Err(d) => {
                            let mut slot = error.borrow_mut();
                            if slot.is_none() {
                                *slot = Some(Diagnostic::new(d.code, d.span, d.message.clone()));
                            }
                            None
                        }
                    }
                }
                _ => None,
            });
        }
        match error.into_inner() {
            Some(d) => Err(d),
            None => Ok(rewrites),
        }
    }

    /// Whether `ty` already answers `name` without a standard trait.
    fn has_method(&self, ty: &Ty, method: &str) -> bool {
        match ty {
            Ty::Named(n, _) if n != TUPLE => {
                self.globals
                    .methods
                    .get(n)
                    .is_some_and(|m| m.contains_key(method))
                    // A source trait's method kept under its qualified name
                    // because another type also has one of that name
                    // (ADR 0160).
                    || !self.globals.qualified_members(n, method).is_empty()
                    || self
                        .globals
                        .records
                        .get(n)
                        .and_then(|f| f.get(method))
                        .is_some_and(|t| matches!(self.globals.specialize(ty, t), Ty::Function(..)))
            }
            Ty::Param(p) => self.bounds.iter().any(|(q, b)| {
                q.text == *p
                    && !self.globals.standard(&b.text)
                    && self
                        .globals
                        .traits
                        .get(&b.text)
                        .is_some_and(|t| t.methods.contains_key(method))
            }),
            Ty::Dyn(..) | Ty::Var(_) | Ty::Never | Ty::Numeric(_) | Ty::Shape(..) => true,
            Ty::Resource(_) | Ty::Shared(..) => true,
            _ => {
                crate::prelude::signature(ty, method, |_| Ty::Unit).is_some()
                    || super::builtin_special(ty, method)
            }
        }
    }

    /// An associated type of a standard trait implemented by `ty`.
    fn item(&mut self, ty: &Ty, interface: &str, item: &str, span: Span) -> Ty {
        let ty = self.inf.resolve(ty);
        match &ty {
            Ty::Param(p) => Ty::Projection(p.clone(), interface.into(), item.into()),
            Ty::Named(n, _) if n != TUPLE => {
                if let Some(resolved) = self.globals.slot_item(&ty, n, interface, item) {
                    return self.inf.resolve(&resolved);
                }
                self.inf.project(ty, interface, item, span)
            }
            _ => {
                if let Some(resolved) = self.globals.builtin_item(&ty, interface, item) {
                    return resolved;
                }
                self.inf.project(ty, interface, item, span)
            }
        }
    }

    /// A method call that a standard trait answers (ADR 0104).
    pub(super) fn trait_method(
        &mut self,
        base: &Expr,
        ty: &Ty,
        method_name: &Name,
        args: &[Expr],
        hint: Option<&Ty>,
        here: Option<(usize, Span)>,
    ) -> Fallible<Resolved> {
        let ty = self.inf.resolve(ty);
        let text = method_name.text.as_str();
        // Synthesized `@cmp` from `@derive(Ord)` bypasses inherent `cmp`
        // methods and record fields named `cmp` (ADR 0104).
        if text == "@cmp" && self.globals.standard("Ord") {
            arity(method_name, 1, args.len())?;
            let other = self.expr(&args[0])?;
            self.inf.unify(&ty, &other, args[0].span)?;
            if !self.globals.head_implements(&ty, "Ord", self.bounds) {
                return Err(Diagnostic::new(
                    "SHK-T007",
                    method_name.span,
                    format!("{ty} does not implement Ord"),
                ));
            }
            self.inf
                .obligations
                .push((ty.clone(), "Ord".into(), method_name.span));
            let span = here.map_or(method_name.span, |(_, s)| s);
            let replacement = method(
                self.elaborated(base),
                "@cmp",
                span,
                self.elaborated_all(args),
            );
            self.record(here, replacement);
            return Ok(Resolved::Done(Ty::Int));
        }
        if matches!(text, "into" | "try_into") && args.is_empty() && !self.has_method(&ty, text) {
            let value = self.elaborated(base);
            let span = here.map_or(method_name.span, |(_, s)| s);
            let result = self.conversion(value, &ty, text == "try_into", None, hint, span, here)?;
            return Ok(Resolved::Done(result));
        }
        // Quantities, complex numbers and tensors display like println
        // (ADR 0123).
        // So do compound values whose components lack Display: the
        // structural display needs no Display of the elements (ADR 0123).
        let structural = text == "to_string"
            && args.is_empty()
            && match &ty {
                // A cell shows as `<Cell>` without reading it (ADR 0148).
                Ty::Numeric(_) | Ty::Shared("Cell", _) => true,
                Ty::Array(_)
                | Ty::Sized(..)
                | Ty::Option(_)
                | Ty::Result(..)
                | Ty::Map(..)
                | Ty::Set(_)
                | Ty::Named(..) => {
                    !self.has_method(&ty, text)
                        && !ty.ambiguous()
                        && self.globals.standard("Display")
                        && !self.globals.implements(&ty, "Display", self.bounds)
                }
                _ => false,
            };
        if structural {
            let span = here.map_or(method_name.span, |(_, s)| s);
            let replacement = method(self.elaborated(base), "@to_string", span, vec![]);
            self.record(here, replacement);
            return Ok(Resolved::Done(Ty::String));
        }
        if self.has_method(&ty, text) {
            return Ok(Resolved::No);
        }
        // Ordering helpers on elements (including tuples) that implement Ord.
        match (&ty, text) {
            (Ty::Array(t), "sorted" | "is_sorted") | (Ty::Iterator(t), "min" | "max")
                if !self.inf.resolve(t).ordered() && self.globals.standard("Ord") =>
            {
                arity(method_name, 0, args.len())?;
                let t = self.inf.resolve(t);
                if !self.globals.head_implements(&t, "Ord", self.bounds) {
                    return Err(super::unordered(method_name.span, &format!("'{text}'"), &t));
                }
                self.inf
                    .obligations
                    .push((t.clone(), "Ord".into(), method_name.span));
                return Ok(Resolved::Done(if text == "sorted" {
                    ty.clone()
                } else if text == "is_sorted" {
                    Ty::Bool
                } else {
                    Ty::Option(Box::new(t))
                }));
            }
            _ => {}
        }
        let candidates: Vec<&str> = STANDARD
            .iter()
            .copied()
            .filter(|t| {
                self.globals.standard(t)
                    && self.globals.traits[*t].methods.contains_key(text)
                    && self.globals.head_implements(&ty, t, self.bounds)
            })
            .collect();
        let interface = match candidates.as_slice() {
            [] => {
                // A custom iterator offers every lazy Iterator method,
                // including flat_map, sum, product, min, max and to_sorted_map.
                if user(&ty) && self.globals.head_implements(&ty, "Iterator", self.bounds) {
                    let element = self.item(&ty, "Iterator", "Item", base.span);
                    let resolved_el = self.inf.resolve(&element);
                    let iterator = Ty::Iterator(Box::new(element.clone()));
                    if matches!(text, "min" | "max")
                        && !resolved_el.ordered()
                        && self.globals.standard("Ord")
                        && self
                            .globals
                            .head_implements(&resolved_el, "Ord", self.bounds)
                    {
                        arity(method_name, 0, args.len())?;
                        self.inf
                            .obligations
                            .push((ty.clone(), "Iterator".into(), base.span));
                        self.inf.obligations.push((
                            resolved_el.clone(),
                            "Ord".into(),
                            method_name.span,
                        ));
                        let iterate =
                            call("@iterate", at_end(base.span), vec![self.elaborated(base)]);
                        self.rewrites.insert(site(base), iterate);
                        return Ok(Resolved::Done(Ty::Option(Box::new(resolved_el))));
                    }
                    if text == "flat_map"
                        || crate::prelude::signature(&iterator, text, |_| Ty::Unit).is_some()
                    {
                        self.inf
                            .obligations
                            .push((ty.clone(), "Iterator".into(), base.span));
                        let iterate =
                            call("@iterate", at_end(base.span), vec![self.elaborated(base)]);
                        self.rewrites.insert(site(base), iterate);
                        return Ok(Resolved::Receiver(iterator));
                    }
                }
                // Every value has the structural display of println, so
                // `to_string()` works without Display too (ADR 0123).
                if text == "to_string"
                    && args.is_empty()
                    && !matches!(ty, Ty::Var(_) | Ty::Never)
                    && crate::prelude::signature(&ty, text, |_| Ty::Unit).is_none()
                    && !(matches!(ty, Ty::Named(..)) && self.field_type(&ty, method_name).is_ok())
                {
                    let span = here.map_or(method_name.span, |(_, s)| s);
                    let replacement = method(self.elaborated(base), "@to_string", span, vec![]);
                    self.record(here, replacement);
                    return Ok(Resolved::Done(Ty::String));
                }
                return Ok(Resolved::No);
            }
            [t] => *t,
            _ => {
                return Err(Diagnostic::new(
                    "SHK-T007",
                    method_name.span,
                    format!(
                        "ambiguous method '{text}' from {}",
                        candidates.join(" and ")
                    ),
                ));
            }
        };
        let globals = self.globals;
        let req = &globals.traits[interface].methods[text];
        if !req.receiver {
            return Err(Diagnostic::new(
                "SHK-T007",
                method_name.span,
                format!("'{text}' is a static method of {interface}; call it as {ty}.{text}(...)"),
            ));
        }
        if trait_arity(interface) == Arity::Required {
            return Err(Diagnostic::new(
                "SHK-T007",
                method_name.span,
                format!("call {interface} through its operator or conversion"),
            ));
        }
        let span = here.map_or(method_name.span, |(_, s)| s);
        let signature = req.instantiate(&ty, &ty, &mut |i, item| self.item(&ty, i, item, span));
        self.inf
            .obligations
            .push((ty.clone(), interface.into(), method_name.span));
        let result = self.adopted(signature, hint, |c, s| {
            c.apply_declared(method_name, s, args)
        })?;
        let replacement = method(
            self.elaborated(base),
            &hook(text, None),
            span,
            self.elaborated_all(args),
        );
        self.record(here, replacement);
        Ok(Resolved::Done(result))
    }

    /// `value.into()`, `value.try_into()` and the explicit `into[T]` forms:
    /// a `From`/`TryFrom` implementation of the target type.
    #[allow(clippy::too_many_arguments)]
    fn conversion(
        &mut self,
        value: Expr,
        source: &Ty,
        fallible: bool,
        target: Option<Ty>,
        hint: Option<&Ty>,
        span: Span,
        here: Option<(usize, Span)>,
    ) -> Fallible<Ty> {
        let method = if fallible { "try_into" } else { "into" };
        let target = match target {
            Some(t) => t,
            None => match hint.map(|h| self.inf.resolve(h)) {
                Some(Ty::Result(t, _)) if fallible && !t.ambiguous() => *t,
                Some(t) if !fallible && !t.ambiguous() => t,
                _ => {
                    return Err(Diagnostic::new(
                        "SHK-T003",
                        span,
                        format!(
                            "cannot infer the target of {method}(); annotate the binding or write value.{method}[T]()"
                        ),
                    ));
                }
            },
        };
        let source = self.inf.resolve(source);
        self.static_conversion(value, &source, &target, fallible, span, here)
    }

    fn static_conversion(
        &mut self,
        value: Expr,
        source: &Ty,
        target: &Ty,
        fallible: bool,
        span: Span,
        here: Option<(usize, Span)>,
    ) -> Fallible<Ty> {
        let (replacement, result) = self.conversion_call(value, source, target, fallible, span)?;
        self.record(here, replacement);
        Ok(result)
    }

    /// The call of the `From`/`TryFrom` implementation that converts
    /// `value` from `source` to `target`, with its result type.
    fn conversion_call(
        &mut self,
        value: Expr,
        source: &Ty,
        target: &Ty,
        fallible: bool,
        span: Span,
    ) -> Fallible<(Expr, Ty)> {
        let interface = if fallible { "TryFrom" } else { "From" };
        let member = if fallible { "try_from" } else { "from" };
        if source.ambiguous() {
            return Err(Diagnostic::new(
                "SHK-T003",
                span,
                format!("cannot infer the type converted by {interface}; add a type annotation"),
            ));
        }
        let wrap = |t: Ty, e: Ty| {
            if fallible {
                Ty::Result(Box::new(t), Box::new(e))
            } else {
                t
            }
        };
        if builtin_conversion(source, target, fallible) && self.globals.standard(interface) {
            let d = descriptor(target).expect("built-in conversion target");
            let replacement = call(
                "@static",
                span,
                vec![
                    string(&d, at_end(span)),
                    string(&format!("@{member}"), at_end(span)),
                    value,
                ],
            );
            return Ok((replacement, wrap(target.clone(), Ty::String)));
        }
        let missing = || {
            Diagnostic::new(
                "SHK-T007",
                span,
                format!("{target} does not implement {interface}[{source}]"),
            )
        };
        if let Ty::Param(p) = target {
            let src_desc = descriptor(source).ok_or_else(missing)?;
            let slot = format!("{interface}#{src_desc}");
            if !self
                .bounds
                .iter()
                .any(|(q, b)| q.text == *p && b.text == slot)
            {
                return Err(missing());
            }
            let witness = self.described(target, span)?;
            let error = if fallible {
                self.inf
                    .equation(p, &slot, "Error")
                    .unwrap_or_else(|| Ty::Projection(p.clone(), slot, "Error".into()))
            } else {
                Ty::Unit
            };
            let replacement = call(
                "@static",
                span,
                vec![
                    witness,
                    string(&format!("@{member}#{src_desc}"), at_end(span)),
                    value,
                ],
            );
            return Ok((replacement, wrap(target.clone(), error)));
        }
        let Some(owner) = self.globals.owner_of(target) else {
            return Err(missing());
        };
        let key = if source == target {
            None
        } else {
            Some(descriptor(source).ok_or_else(missing)?)
        };
        if !self.globals.slots(&owner, interface).contains(&key) {
            return Err(missing());
        }
        let slot = key
            .as_ref()
            .map_or_else(|| interface.to_owned(), |k| format!("{interface}#{k}"));
        if matches!(target, Ty::Named(..)) {
            self.inf
                .obligations
                .push((target.clone(), slot.clone(), span));
        }
        let error = if fallible {
            self.globals
                .slot_item(target, &owner, &slot, "Error")
                .ok_or_else(missing)?
        } else {
            Ty::Unit
        };
        let mut args = vec![value];
        args.extend(self.type_witnesses(target, span)?);
        let function = format!("{owner}.{}", hook(member, key.as_deref()));
        Ok((call(&function, span, args), wrap(target.clone(), error)))
    }

    /// `?` on a `Result[T, E1]` in a function that returns `Result[U, E2]`
    /// converts the error with `From[E1] for E2` (#253): the replacement
    /// `match value { Err(e) => Err(E2.from(e)), r => r }` of the operand,
    /// or `None` when the error types may still be the same.
    pub(super) fn error_conversion(
        &mut self,
        value: &Expr,
        source: &Ty,
        target: &Ty,
        span: Span,
    ) -> Fallible<Option<Expr>> {
        let (source, target) = (self.inf.resolve(source), self.inf.resolve(target));
        if source.ambiguous() || target.ambiguous() || source == target {
            return Ok(None);
        }
        let at = at_end(span);
        let error = name("@error", at);
        let other = name("@result", at);
        let var = |n: &Name| Expr {
            span: at,
            kind: ExprKind::Var(n.clone()),
        };
        let (converted, _) = self
            .conversion_call(var(&error), &source, &target, false, span)
            .map_err(|_| {
                let advice = if self.globals.can_implement_from(&source, &target, span) {
                    format!(
                        "implement From[{source}] for {target}, or convert it with .map_err(...)"
                    )
                } else {
                    "convert it with .map_err(...)".into()
                };
                Diagnostic::new(
                    "SHK-T001",
                    span,
                    format!("'?' cannot convert the error {source} to {target}: {advice}"),
                )
            })?;
        let pattern = |kind| Pattern { span: at, kind };
        let arms = vec![
            Arm {
                implicit: false,
                let_else: false,
                pattern: pattern(PatKind::Variant(
                    name("Err", at),
                    vec![pattern(PatKind::Bind(error))],
                )),
                guard: None,
                body: call("Err", at, vec![converted]),
            },
            Arm {
                implicit: false,
                let_else: false,
                pattern: pattern(PatKind::Bind(other.clone())),
                guard: None,
                body: var(&other),
            },
        ];
        Ok(Some(Expr {
            span: value.span,
            kind: ExprKind::Match(Box::new(self.elaborated(value)), arms),
        }))
    }

    /// The witnesses that a static impl method of `ty` takes: one per
    /// type argument of the receiver, except const arguments.
    fn type_witnesses(&mut self, ty: &Ty, span: Span) -> Fallible<Vec<Expr>> {
        let Ty::Named(_, args) = ty else {
            return Ok(vec![]);
        };
        let mut out = vec![];
        for arg in args {
            if matches!(self.inf.resolve(arg), Ty::Nat(_) | Ty::ConstParam(_)) {
                continue;
            }
            out.push(self.witness(arg, span)?);
        }
        Ok(out)
    }

    /// The type named by `T.default()` and friends: a type parameter, a
    /// built-in type or a nominal type with fresh type arguments.
    fn static_owner(&mut self, owner: &str, span: Span) -> Fallible<Ty> {
        if self
            .scope
            .params
            .iter()
            .any(|p| p.text == owner && !p.constant)
        {
            return Ok(Ty::Param(owner.into()));
        }
        if let Some(params) = self.globals.type_parameters(owner) {
            let args = params.iter().map(|_| self.inf.fresh()).collect();
            return Ok(Ty::Named(owner.into(), args));
        }
        static_target(owner).ok_or_else(|| {
            Diagnostic::new(
                "SHK-N001",
                span,
                format!("unknown type '{}'", display_name(owner)),
            )
        })
    }

    /// `T.default()`, `P.parse(s)`, `P.from(v)`, `P.try_from(v)` and the
    /// synthesized `@default[T]()`, `@parse[T](s)`, `@into[T](v)` forms.
    pub(super) fn static_call(
        &mut self,
        callee: &Callee,
        args: &[Expr],
        here: Option<(usize, Span)>,
    ) -> Fallible<Option<Ty>> {
        let (owner, member) = match callee.text.rsplit_once('@') {
            Some(("", member)) if !callee.type_args.is_empty() => (None, member),
            Some((owner, member)) if !owner.is_empty() => (Some(owner), member),
            _ => return Ok(None),
        };
        if !matches!(
            member,
            "default" | "parse" | "from" | "try_from" | "into" | "try_into"
        ) || (owner.is_some() && matches!(member, "into" | "try_into"))
            || self.globals.functions.contains_key(&callee.text)
        {
            return Ok(None);
        }
        let interface = match member {
            "default" => "Default",
            "parse" => "Parse",
            "from" | "into" => "From",
            _ => "TryFrom",
        };
        if !self.globals.standard(interface) {
            return Ok(None);
        }
        let span = here.map_or(callee.span, |(_, s)| s);
        let ty = match owner {
            Some(owner) => {
                let is_type = self
                    .scope
                    .params
                    .iter()
                    .any(|p| p.text == owner && !p.constant)
                    || self.globals.type_parameters(owner).is_some()
                    || static_target(owner).is_some();
                if !is_type && self.globals.variants.contains_key(owner) {
                    // An unqualified unit enum variant calling an inherent
                    // method (`Fast.parse("x")`): fall back to a method call.
                    let base_expr = Expr {
                        span: at_end(callee.span),
                        kind: ExprKind::Var(name(owner, callee.span)),
                    };
                    let mname = name(member, callee.span);
                    let result = self.method(&base_expr, &mname, args, None)?;
                    let replacement = method(base_expr, member, span, self.elaborated_all(args));
                    self.record(here, replacement);
                    return Ok(Some(result));
                }
                let builtin = crate::prelude::namespace_members(owner);
                if !is_type && !builtin.is_empty() {
                    // A built-in namespace such as `Set` without this member.
                    let mut hint =
                        shiki_syntax::suggest::did_you_mean(member, builtin.iter().copied());
                    if hint.is_empty() && builtin.len() <= 8 {
                        let all: Vec<String> =
                            builtin.iter().map(|m| format!("{owner}.{m}")).collect();
                        let all: Vec<&str> = all.iter().map(String::as_str).collect();
                        hint = format!("; {}", shiki_syntax::suggest::one_of(&all));
                    }
                    return Err(Diagnostic::new(
                        "SHK-N001",
                        callee.span,
                        format!("no associated function '{member}' on {owner}{hint}"),
                    ));
                }
                self.static_owner(owner, callee.span)?
            }
            None => {
                if callee.type_args.len() != 1 {
                    return Err(Diagnostic::new(
                        "SHK-T002",
                        callee.span,
                        "expected one type argument",
                    ));
                }
                self.globals
                    .argument(&callee.type_args[0], false, self.scope)?
            }
        };
        if matches!(member, "into" | "try_into") {
            arity(&callee.name, 1, args.len())?;
            let source = self.expr(&args[0])?;
            let value = self.elaborated(&args[0]);
            let source = self.inf.resolve(&source);
            return self
                .static_conversion(value, &source, &ty, member == "try_into", span, here)
                .map(Some);
        }
        if matches!(member, "from" | "try_from") {
            arity(&callee.name, 1, args.len())?;
            let source = self.expr(&args[0])?;
            let value = self.elaborated(&args[0]);
            let source = self.inf.resolve(&source);
            return self
                .static_conversion(value, &source, &ty, member == "try_from", span, here)
                .map(Some);
        }
        let implemented = match &ty {
            Ty::Param(p) => self.standard_bound(p, interface),
            _ => self.globals.head_implements(&ty, interface, self.bounds),
        };
        if !implemented {
            return Err(Diagnostic::new(
                "SHK-T007",
                callee.span,
                format!("{ty} does not implement {interface}"),
            ));
        }
        self.inf
            .obligations
            .push((ty.clone(), interface.into(), callee.span));
        let mut values = vec![];
        let result = if member == "default" {
            arity(&callee.name, 0, args.len())?;
            ty.clone()
        } else {
            arity(&callee.name, 1, args.len())?;
            self.expect(&args[0], &Ty::String)?;
            values.push(self.elaborated(&args[0]));
            let error = self.item(&ty, "Parse", "Error", span);
            Ty::Result(Box::new(ty.clone()), Box::new(error))
        };
        let hook_name = hook(member, None);
        let replacement = match &ty {
            Ty::Named(n, _) if user(&ty) => {
                values.extend(self.type_witnesses(&ty, span)?);
                call(&format!("{n}.{hook_name}"), span, values)
            }
            _ => {
                let mut all = vec![self.witness(&ty, span)?, string(&hook_name, at_end(span))];
                all.extend(values);
                call("@static", span, all)
            }
        };
        self.record(here, replacement);
        Ok(Some(result))
    }

    /// `Option[T].unwrap_or_default()` and `Result[T, E].unwrap_or_default()`
    /// (#446): require `T: Default` and elaborate to a lazy `match` that only
    /// evaluates `T.default()` on `None` or `Err(_)`.
    pub(super) fn unwrap_or_default(
        &mut self,
        base: &Expr,
        ty: &Ty,
        member: &Name,
        args: &[Expr],
        hint: Option<&Ty>,
        here: Option<(usize, Span)>,
    ) -> Fallible<Option<Ty>> {
        if !args.is_empty() {
            return Ok(None);
        }
        let resolved = self.inf.resolve(ty);
        let (is_option, inner_ty) = match resolved {
            Ty::Option(t) => (true, *t),
            Ty::Result(t, _) => (false, *t),
            _ => return Ok(None),
        };
        if let Some((_, written, _)) = self
            .builtin_type_args
            .take_if(|(span, ..)| *span == member.span)
            && !written.is_empty()
        {
            let owner = format!("method 'unwrap_or_default' on {}", self.inf.resolve(ty));
            return Err(super::type_argument_count(
                &owner,
                0,
                written.len(),
                member.span,
            ));
        }
        if let Some(expected) = hint {
            self.inf.try_unify(&inner_ty, expected);
        }
        let inner = self.inf.resolve(&inner_ty);
        let implemented = match &inner {
            Ty::Var(_) => self.globals.standard("Default"),
            Ty::Param(p) => self.standard_bound(p, "Default"),
            _ => self.globals.head_implements(&inner, "Default", self.bounds),
        };
        if !implemented {
            return Err(Diagnostic::new(
                "SHK-T007",
                member.span,
                format!("{inner} does not implement Default"),
            ));
        }
        self.inf
            .obligations
            .push((inner_ty.clone(), "Default".into(), member.span));
        let span = here.map_or(member.span, |(_, s)| s);
        let at = at_end(span);
        let default_call = match &inner {
            Ty::Named(n, _) if user(&inner) => {
                let values = self.type_witnesses(&inner, span)?;
                call(&format!("{n}.@default"), span, values)
            }
            _ => call(
                "@static",
                span,
                vec![self.witness(&inner_ty, span)?, string("@default", at)],
            ),
        };
        let pattern = |kind| Pattern { span: at, kind };
        let value = name("@value", at);
        let ok_tag = if is_option { "Some" } else { "Ok" };
        let miss_pat = if is_option {
            PatKind::Variant(name("None", at), vec![])
        } else {
            PatKind::Variant(name("Err", at), vec![pattern(PatKind::Wild)])
        };
        let arms = vec![
            Arm {
                implicit: false,
                let_else: false,
                pattern: pattern(PatKind::Variant(
                    name(ok_tag, at),
                    vec![pattern(PatKind::Bind(value.clone()))],
                )),
                guard: None,
                body: Expr {
                    span: at,
                    kind: ExprKind::Var(value),
                },
            },
            Arm {
                implicit: false,
                let_else: false,
                pattern: pattern(miss_pat),
                guard: None,
                body: default_call,
            },
        ];
        let replacement = Expr {
            span,
            kind: ExprKind::Match(Box::new(self.elaborated(base)), arms),
        };
        self.record(here, replacement);
        Ok(Some(self.inf.resolve(&inner_ty)))
    }

    /// `T.zero()` through a bound `T: Zero` whose trait declares the
    /// associated function `fn zero() -> Self`, and `N.zero()` on a type
    /// that implements it (#215). The former dispatches on the witness of
    /// `T` (`@static(@T, "zero")`), the latter calls `N.zero` directly.
    /// `Box[U8].of(200)` or `Pair[String].default()` (ADR 0150). Kept out
    /// of `trait_static`, which every method call passes through, to keep
    /// its frame small.
    #[inline(never)]
    fn typed_owner_call(
        &mut self,
        base: &Expr,
        member: &Name,
        args: &[Expr],
        hint: Option<&Ty>,
        here: Option<(usize, Span)>,
    ) -> Fallible<Option<Ty>> {
        if let ExprKind::Index(inner, index) = &base.kind
            && let ExprKind::Var(owner) = &inner.kind
            && !self.locals.iter().any(|(n, ..)| *n == owner.text)
            && let Some(params) = self.globals.type_parameters(&owner.text)
            && member.text.starts_with(|c: char| c.is_lowercase())
        {
            // `Pair[Int, String].of(1, "a")` (ADR 0169).
            let shown = display_name(&owner.text);
            let Some(written) = written_types(index) else {
                return Err(not_written_types(&shown, index));
            };
            if written.len() != params.len() {
                return Err(type_argument_count(
                    &shown,
                    params.len(),
                    written.len(),
                    index.span,
                ));
            }
            // An inherent associated function is the module function
            // `Box@of` (ADR 0119); a trait's is `Box.of` (ADR 0149).
            let inherent = format!("{}@{}", owner.text, member.text);
            let text = if self.globals.functions.contains_key(&inherent) {
                inherent
            } else {
                format!("{}.{}", owner.text, member.text)
            };
            let declared = self
                .globals
                .functions
                .get(&text)
                .is_some_and(|sig| !sig.function.generics.is_empty());
            let callee = Callee {
                name: Name {
                    public: false,
                    text,
                    span: member.span,
                },
                type_args: written.clone(),
            };
            self.site = here;
            let result = if declared {
                self.call(&callee, args, hint)?
            } else {
                // A standard trait's function such as `Pair[String].default()`
                // returns the type itself.
                let owner_ty = self
                    .globals
                    .ty(&Type::Named(owner.clone(), written), self.scope)?;
                // The parser spells `Pair.default()` as the call `Pair@default`.
                let plain = Callee {
                    name: Name {
                        public: false,
                        text: format!("{}@{}", owner.text, member.text),
                        span: member.span,
                    },
                    type_args: vec![],
                };
                let result = self.call(&plain, args, Some(&owner_ty))?;
                if matches!(self.inf.resolve(&result), Ty::Named(n, _) if n == owner.text) {
                    self.inf.unify(&owner_ty, &result, base.span)?;
                }
                if let Some((site, span)) = here
                    && !self.rewrites.contains_key(&site)
                {
                    let replacement = call(&plain.name.text, span, self.elaborated_all(args));
                    self.rewrites.insert(site, replacement);
                }
                return Ok(Some(result));
            };
            if let Some((site, span)) = here
                && !self.rewrites.contains_key(&site)
            {
                let replacement = call(&callee.name.text, span, self.elaborated_all(args));
                self.rewrites.insert(site, replacement);
            }
            return Ok(Some(result));
        }
        Ok(None)
    }

    /// `Trait.method(x, args...)`: the method of one trait, called with
    /// its receiver first (ADR 0160). It names the trait's method when a
    /// type also has an inherent method or another trait's method of the
    /// same name.
    fn qualified_call(
        &mut self,
        interface: &str,
        member: &Name,
        args: &[Expr],
        hint: Option<&Ty>,
        here: Option<(usize, Span)>,
    ) -> Fallible<Ty> {
        let shown = display_name(interface);
        if !self.globals.trait_visible(interface, member.span) {
            return Err(Diagnostic::new(
                "SHK-N004",
                member.span,
                format!("trait {shown} is private"),
            ));
        }
        let methods = &self.globals.traits[interface].methods;
        let Some(req) = methods.get(&member.text) else {
            let hint = shiki_syntax::suggest::did_you_mean(
                &member.text,
                methods.keys().map(String::as_str),
            );
            return Err(Diagnostic::new(
                "SHK-N001",
                member.span,
                format!("trait {shown} declares no method '{}'{hint}", member.text),
            ));
        };
        if !req.receiver {
            return Err(Diagnostic::new(
                "SHK-T007",
                member.span,
                format!(
                    "'{0}' is an associated function of {shown} without self; call it on a type, as in Sum.{0}(), or through a bound, as in T.{0}()",
                    member.text
                ),
            ));
        }
        let Some((receiver, rest)) = args.split_first() else {
            return Err(Diagnostic::new(
                "SHK-T002",
                member.span,
                format!(
                    "{shown}.{0}(x) takes the receiver as its first argument, as in {shown}.{0}(value)",
                    member.text
                ),
            ));
        };
        let ty = self.expr(receiver)?;
        let resolved = self.inf.resolve(&ty);
        if resolved.ambiguous() {
            return Err(Diagnostic::new(
                "SHK-T003",
                receiver.span,
                format!(
                    "the receiver of {shown}.{} needs a known type; annotate it",
                    member.text
                ),
            ));
        }
        if !self.globals.implements(&resolved, interface, self.bounds) {
            return Err(Diagnostic::new(
                "SHK-T007",
                receiver.span,
                format!(
                    "{resolved} does not implement {shown}, so {shown}.{} does not apply to it",
                    member.text
                ),
            ));
        }
        let runtime = self.globals.trait_method_name(interface, &member.text);
        // A default body inherited by a built-in type dispatches on the
        // value through `Self` (ADR 0174).
        if let Some((owner, _)) = trait_owner(&resolved)
            && self.globals.inherits(&owner, &runtime)
        {
            self.inf
                .obligations
                .push((resolved.clone(), interface.to_owned(), receiver.span));
        }
        let signature = match &resolved {
            Ty::Named(record, _)
                if let Some(sig) = self
                    .globals
                    .methods
                    .get(record)
                    .and_then(|m| m.get(&runtime)) =>
            {
                self.definitions.insert(member.span, sig.function.name.span);
                let Ty::Function(mut params, result, row) =
                    sig.instantiate(&mut self.inf, member.span, &[])
                else {
                    unreachable!()
                };
                self.inf.unify(&params.remove(0), &ty, receiver.span)?;
                Ty::Function(params, result, row)
            }
            _ => self.fresh_method_generics(req, &resolved, member.span),
        };
        let result = self.adopted(signature, hint, |c, ty| c.apply_declared(member, ty, rest))?;
        let span = here.map_or(member.span, |(_, s)| s);
        let replacement = method(
            self.elaborated(receiver),
            &runtime,
            span,
            self.elaborated_all(rest),
        );
        self.record(here, replacement);
        if let Some((site, _)) = here {
            self.source_calls.push((site, Some(interface.to_owned())));
        }
        Ok(result)
    }

    pub(super) fn trait_static(
        &mut self,
        base: &Expr,
        member: &Name,
        args: &[Expr],
        hint: Option<&Ty>,
        here: Option<(usize, Span)>,
    ) -> Fallible<Option<Ty>> {
        // `Conv[String].conv(p)`: the method of one instance of a generic
        // trait (ADR 0161).
        if let ExprKind::Index(inner, index) = &base.kind
            && let ExprKind::Var(owner) = &inner.kind
            && !self.locals.iter().any(|(n, ..)| *n == owner.text)
            && let Some(known) = self.globals.instances.get(&owner.text)
        {
            let shown = display_name(&owner.text);
            // `Conv[String, Int].conv(p)` lists every type argument
            // (ADR 0169).
            let Some(written) = written_types(index) else {
                return Err(not_written_types(&shown, index));
            };
            let tys = written
                .iter()
                .map(|arg| self.globals.ty(arg, self.scope))
                .collect::<Fallible<Vec<_>>>()?;
            let Some((_, instance)) = known.iter().find(|(args, _)| *args == tys) else {
                let listed = tys
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join(", ");
                return Err(Diagnostic::new(
                    "SHK-T007",
                    index.span,
                    format!("no type implements {shown}[{listed}]"),
                ));
            };
            let instance = instance.clone();
            return self
                .qualified_call(&instance, member, args, hint, here)
                .map(Some);
        }
        // `Box[Int].of(3)` calls `Box.of` with the type's arguments
        // (ADR 0150).
        if let ExprKind::Index(..) = &base.kind {
            return self.typed_owner_call(base, member, args, hint, here);
        }
        let ExprKind::Var(owner) = &base.kind else {
            return Ok(None);
        };
        if self.locals.iter().any(|(n, ..)| *n == owner.text) {
            return Ok(None);
        }
        let span = here.map_or(member.span, |(_, s)| s);
        let parameter = self
            .scope
            .params
            .iter()
            .any(|p| p.text == owner.text && !p.constant);
        if !parameter
            && self.globals.type_parameters(&owner.text).is_none()
            && self
                .globals
                .traits
                .get(&owner.text)
                .is_some_and(Interface::source)
        {
            return self
                .qualified_call(&owner.text, member, args, hint, here)
                .map(Some);
        }
        if parameter {
            let mut found = self
                .bounds
                .iter()
                .filter(|(p, _)| p.text == owner.text)
                .filter_map(|(_, b)| {
                    let t = self.globals.traits.get(&b.text)?;
                    t.methods.get(&member.text).filter(|r| !r.receiver)
                });
            let Some(req) = found.next() else {
                // No bound provides it: name the traits that would.
                let traits: Vec<String> = self
                    .globals
                    .traits
                    .iter()
                    .filter(|(_, t)| t.methods.get(&member.text).is_some_and(|r| !r.receiver))
                    .map(|(n, _)| display_name(n))
                    .collect();
                let fix = match traits.as_slice() {
                    [] => format!(
                        "add a bound {}: Trait for a trait that declares fn {}(...) without self",
                        owner.text, member.text
                    ),
                    _ => {
                        let mut traits = traits;
                        traits.sort();
                        format!("add the bound {}: {}", owner.text, traits.join(" or "))
                    }
                };
                return Err(Diagnostic::new(
                    "SHK-T007",
                    member.span,
                    format!(
                        "{}.{}() calls an associated function through the type parameter {}; {fix}",
                        owner.text, member.text, owner.text
                    ),
                ));
            };
            if found.next().is_some() {
                return Err(Diagnostic::new(
                    "SHK-T007",
                    member.span,
                    format!(
                        "ambiguous associated function '{}' in trait bounds",
                        member.text
                    ),
                ));
            }
            let signature =
                self.fresh_method_generics(req, &Ty::Param(owner.text.clone()), member.span);
            let result =
                self.adopted(signature, hint, |c, ty| c.apply_declared(member, ty, args))?;
            let ty = Ty::Param(owner.text.clone());
            let mut values = vec![self.witness(&ty, span)?, string(&member.text, at_end(span))];
            values.extend(self.elaborated_all(args));
            self.record(here, call("@static", span, values));
            return Ok(Some(result));
        }
        let function = format!("{}.{}", owner.text, member.text);
        // `Int.zero()` and `Array.zero()`: the associated function of a
        // source trait implemented for a built-in type (ADR 0174).
        let builtin = self.globals.type_parameters(&owner.text).is_none()
            && (builtin_target(&owner.text).is_some()
                || matches!(
                    owner.text.as_str(),
                    "Array" | "Option" | "Set" | "Map" | "Result"
                ))
            && self.globals.functions.contains_key(&function);
        if self.globals.type_parameters(&owner.text).is_none() && !builtin
            || !member.text.starts_with(|c: char| c.is_lowercase())
        {
            return Ok(None);
        }
        if !self.globals.functions.contains_key(&function) {
            // `N.zeroo()` on a type: suggest its associated functions.
            let prefix = |sep: char| format!("{}{sep}", owner.text);
            let (dot, at) = (prefix('.'), prefix('@'));
            let known: Vec<&str> = self
                .globals
                .functions
                .keys()
                .filter_map(|k| k.strip_prefix(&dot).or_else(|| k.strip_prefix(&at)))
                .filter(|m| !m.starts_with('@'))
                .collect();
            if self.globals.variants.contains_key(&owner.text)
                || known.contains(&member.text.as_str())
            {
                return Ok(None);
            }
            let hint = shiki_syntax::suggest::did_you_mean(&member.text, known.iter().copied());
            return Err(Diagnostic::new(
                "SHK-N001",
                member.span,
                format!(
                    "no associated function '{}' on {}{hint}",
                    member.text,
                    display_name(&owner.text)
                ),
            ));
        }
        let callee = Callee {
            name: Name {
                public: false,
                text: function,
                span: member.span,
            },
            type_args: vec![],
        };
        self.site = here;
        let result = self.call(&callee, args, hint)?;
        if let Some((site, _)) = here
            && !self.rewrites.contains_key(&site)
        {
            let replacement = call(&callee.name.text, span, self.elaborated_all(args));
            self.rewrites.insert(site, replacement);
        }
        Ok(Some(result))
    }

    /// Lower an already-resolved inherent associated constant (`Byte@@const#ZERO`)
    /// to a zero-argument call.
    pub(super) fn associated_const_call(
        &mut self,
        n: &Name,
        hint: Option<&Ty>,
        here: Option<(usize, Span)>,
    ) -> Fallible<Ty> {
        if let Some(sig) = self.globals.functions.get(&n.text)
            && !self
                .globals
                .item_visible(sig.exported, sig.function.name.span, n.span)
        {
            let shown = n
                .text
                .rsplit_once('#')
                .map_or(n.text.as_str(), |(_, cname)| cname);
            return Err(Diagnostic::new(
                "SHK-N004",
                n.span,
                format!("associated constant '{shown}' is private"),
            ));
        }
        let span = here.map_or(n.span, |(_, s)| s);
        let callee = Callee {
            name: n.clone(),
            type_args: vec![],
        };
        self.site = here;
        let result = self.call(&callee, &[], hint)?;
        if let Some((site, _)) = here
            && !self.rewrites.contains_key(&site)
        {
            self.rewrites.insert(site, call(&n.text, span, vec![]));
        }
        Ok(result)
    }

    /// Resolve `Owner.CONST` parsed as a single `Var` (e.g. `Byte.MAX`, `T.MAX`,
    /// `Int.LIMIT`, `geo::Byte.MAX`).
    pub(super) fn associated_const_var(
        &mut self,
        n: &Name,
        hint: Option<&Ty>,
        here: Option<(usize, Span)>,
    ) -> Fallible<Option<Ty>> {
        let Some((owner_text, member_text)) = n.text.rsplit_once('.') else {
            return Ok(None);
        };
        let owner = Name {
            public: false,
            text: owner_text.to_owned(),
            span: n.span,
        };
        let member = Name {
            public: false,
            text: member_text.to_owned(),
            span: n.span,
        };
        self.associated_const(&owner, &member, hint, here)
    }

    /// Resolve an associated constant `Owner.NAME` on a type parameter (`T.MAX`),
    /// an inherent impl (`Byte.ZERO`), or a trait impl (`Byte.MAX`, `Int.LIMIT`).
    pub(super) fn associated_const(
        &mut self,
        owner: &Name,
        member: &Name,
        hint: Option<&Ty>,
        here: Option<(usize, Span)>,
    ) -> Fallible<Option<Ty>> {
        if self.locals.iter().any(|(n, ..)| *n == owner.text) {
            return Ok(None);
        }
        let span = here.map_or(member.span, |(_, s)| s);
        let inherent = format!("{}@@const#{}", owner.text, member.text);
        if self.globals.functions.contains_key(&inherent) {
            let n = Name {
                public: false,
                text: inherent,
                span: member.span,
            };
            return self.associated_const_call(&n, hint, here).map(Some);
        }
        let const_key = format!("@const#{}", member.text);
        let parameter = self
            .scope
            .params
            .iter()
            .any(|p| p.text == owner.text && !p.constant);
        if parameter {
            let mut found = self
                .bounds
                .iter()
                .filter(|(p, _)| p.text == owner.text)
                .filter_map(|(_, b)| {
                    let t = self.globals.traits.get(&b.text)?;
                    t.methods.get(&const_key).filter(|r| !r.receiver)
                });
            let Some(req) = found.next() else {
                let traits: Vec<String> = self
                    .globals
                    .traits
                    .iter()
                    .filter(|(_, t)| t.methods.get(&const_key).is_some_and(|r| !r.receiver))
                    .map(|(n, _)| display_name(n))
                    .collect();
                if traits.is_empty() {
                    return Ok(None);
                }
                let mut traits = traits;
                traits.sort();
                return Err(Diagnostic::new(
                    "SHK-T007",
                    member.span,
                    format!(
                        "{}.{} reads an associated constant through the type parameter {}; add the bound {}: {}",
                        owner.text,
                        member.text,
                        owner.text,
                        owner.text,
                        traits.join(" or ")
                    ),
                ));
            };
            if found.next().is_some() {
                return Err(Diagnostic::new(
                    "SHK-T007",
                    member.span,
                    format!(
                        "ambiguous associated constant '{}' in trait bounds",
                        member.text
                    ),
                ));
            }
            let ty = Ty::Param(owner.text.clone());
            let signature = self.fresh_method_generics(req, &ty, member.span);
            let result = self.adopted(signature, hint, |c, sig_ty| {
                c.apply_declared(member, sig_ty, &[])
            })?;
            let values = vec![self.witness(&ty, span)?, string(&const_key, at_end(span))];
            self.record(here, call("@static", span, values));
            return Ok(Some(result));
        }
        let function = format!("{}.{const_key}", owner.text);
        if self.globals.functions.contains_key(&function) {
            let n = Name {
                public: false,
                text: function,
                span: member.span,
            };
            return self.associated_const_call(&n, hint, here).map(Some);
        }
        Ok(None)
    }

    /// Instantiate a function with hidden witness parameters, check its
    /// declared arguments with `apply`, and record the call rewrite that
    /// appends the type witnesses (ADR 0104).
    fn apply_witnessed_call(
        &mut self,
        callee: &Callee,
        sig: &Signature<'_>,
        args: &[Expr],
        here: Option<(usize, Span)>,
        apply: impl FnOnce(&mut Self, Ty) -> Fallible<Ty>,
    ) -> Fallible<Ty> {
        let hidden: Vec<String> = sig
            .function
            .params
            .iter()
            .filter_map(|(n, _)| n.text.strip_prefix('@').map(str::to_owned))
            .collect();
        let count = sig.generics.len();
        if !callee.type_args.is_empty() && callee.type_args.len() != count {
            return Err(Diagnostic::new(
                "SHK-T002",
                callee.span,
                format!(
                    "expected {count} type arguments, found {}",
                    callee.type_args.len()
                ),
            ));
        }
        let explicit: Vec<Ty> = if callee.type_args.is_empty() {
            sig.generics.iter().map(|_| self.inf.fresh()).collect()
        } else {
            callee
                .type_args
                .iter()
                .zip(sig.generics)
                .map(|(t, param)| self.globals.argument(t, param.constant, self.scope))
                .collect::<Fallible<Vec<_>>>()?
        };
        let start = self.inf.obligations.len();
        let ty = sig.instantiate(&mut self.inf, callee.span, &explicit);
        self.stream_obligations(start);
        let Ty::Function(mut params, result, row) = ty else {
            unreachable!("function signature")
        };
        params.truncate(params.len() - hidden.len());
        let ty = Ty::Function(params, result, row);
        let result = apply(self, ty)?;
        let span = here.map_or(callee.span, |(_, s)| s);
        let mut values = self.elaborated_all(args);
        for g in &hidden {
            let i = sig
                .generics
                .iter()
                .position(|p| p.text == *g)
                .expect("witness of a declared parameter");
            let operators = !sig
                .bounds
                .iter()
                .any(|(p, b)| p.text == *g && self.globals.static_bound(&b.text));
            values.push(self.witness_of(&explicit[i], span, operators)?);
        }
        let replacement = Expr {
            span,
            kind: ExprKind::Call(
                Callee {
                    name: callee.name.clone(),
                    type_args: vec![],
                },
                values,
            ),
        };
        self.record(here, replacement);
        Ok(result)
    }

    /// A call of a synchronous function with static trait bounds: append the
    /// witness of each bounded type parameter (ADR 0104).
    pub(super) fn witnessed_call(
        &mut self,
        callee: &Callee,
        sig: &Signature<'_>,
        args: &[Expr],
        hint: Option<&Ty>,
        here: Option<(usize, Span)>,
    ) -> Fallible<Ty> {
        self.apply_witnessed_call(callee, sig, args, here, |c, ty| {
            c.adopted(ty, hint, |c, ty| c.apply_declared(&callee.name, ty, args))
        })
    }

    /// A direct async call (`await`, `Task.join`, etc.) of an async function
    /// with static or operator trait bounds: append the witness of each
    /// bounded type parameter.
    pub(super) fn witnessed_task_call(
        &mut self,
        callee: &Callee,
        sig: &Signature<'_>,
        args: &[Expr],
        handlers: &[&str],
        here: Option<(usize, Span)>,
    ) -> Fallible<Ty> {
        self.apply_witnessed_call(callee, sig, args, here, |c, ty| {
            c.apply_task(&callee.name, ty, args, handlers)
        })
    }

    /// An inherent method with static or operator trait bounds (#294):
    /// instantiate its type parameters, check the call, and append the witness
    /// of each bounded type parameter.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn witnessed_method(
        &mut self,
        base: &Expr,
        receiver: &Ty,
        name: &Name,
        sig: &Signature<'_>,
        explicit: Option<Vec<Ty>>,
        args: &[Expr],
        hint: Option<&Ty>,
        task: Option<Vec<String>>,
        runtime: Option<&str>,
        here: Option<(usize, Span)>,
    ) -> Fallible<Ty> {
        let hidden: Vec<String> = sig
            .function
            .params
            .iter()
            .filter_map(|(p, _)| p.text.strip_prefix('@').map(str::to_owned))
            .collect();
        let explicit: Vec<Ty> = match explicit {
            Some(v) if v.len() == sig.generics.len() => v,
            _ => sig.generics.iter().map(|_| self.inf.fresh()).collect(),
        };
        let start = self.inf.obligations.len();
        let Ty::Function(mut params, result, row) =
            sig.instantiate(&mut self.inf, name.span, &explicit)
        else {
            unreachable!("method signature")
        };
        self.stream_obligations(start);
        self.inf.unify(&params.remove(0), receiver, base.span)?;
        params.truncate(params.len() - hidden.len());
        let out =
            self.declared_method(name, Ty::Function(params, result, row), hint, args, task)?;
        let span = here.map_or(name.span, |(_, s)| s);
        let mut values = self.elaborated_all(args);
        for g in &hidden {
            let i = sig
                .generics
                .iter()
                .position(|p| p.text == *g)
                .expect("witness of a declared parameter");
            let operators = !sig
                .bounds
                .iter()
                .any(|(p, b)| p.text == *g && self.globals.static_bound(&b.text));
            values.push(self.witness_of(&explicit[i], span, operators)?);
        }
        let replacement = method(
            self.elaborated(base),
            runtime.unwrap_or(&name.text),
            span,
            values,
        );
        self.record(here, replacement);
        Ok(out)
    }

    /// A function with hidden witnesses used as a value: a closure that
    /// forwards its arguments and appends the witnesses of the type
    /// arguments that the value's uses decide (ADR 0163).
    pub(super) fn witnessed_value(
        &mut self,
        n: &Name,
        site: usize,
        explicit: Option<Vec<Ty>>,
    ) -> Fallible<Ty> {
        let sig = &self.globals.functions[&n.text];
        let hidden: Vec<String> = sig
            .function
            .params
            .iter()
            .filter_map(|(p, _)| p.text.strip_prefix('@').map(str::to_owned))
            .collect();
        let explicit: Vec<Ty> =
            explicit.unwrap_or_else(|| sig.generics.iter().map(|_| self.inf.fresh()).collect());
        let generics: Vec<String> = sig.generics.iter().map(|g| g.text.clone()).collect();
        let operators: Vec<bool> = hidden
            .iter()
            .map(|g| {
                !sig.bounds
                    .iter()
                    .any(|(p, b)| p.text == *g && self.globals.static_bound(&b.text))
            })
            .collect();
        let effects = sig.function.effects.clone();
        let Ty::Function(mut params, result, row) =
            sig.instantiate(&mut self.inf, n.span, &explicit)
        else {
            unreachable!("function signature")
        };
        params.truncate(params.len() - hidden.len());
        let span = at_end(n.span);
        // The closure captures every witness in scope: a deferred one may
        // turn out to read any of them.
        let witnesses: Vec<String> = self
            .locals
            .iter()
            .filter(|(l, ..)| l.starts_with('@'))
            .map(|(l, ..)| l.clone())
            .collect();
        for local in witnesses {
            self.lookup(&name(&local, span))?;
            self.captures.entry(n.span).or_default().insert(local);
        }
        let names: Vec<String> = (0..params.len()).map(|i| format!("@{i}")).collect();
        let mut args: Vec<Expr> = names
            .iter()
            .map(|a| Expr {
                span,
                kind: ExprKind::Var(name(a, span)),
            })
            .collect();
        for (g, operators) in hidden.iter().zip(operators) {
            let i = generics
                .iter()
                .position(|p| p == g)
                .expect("declared parameter");
            args.push(self.witness_of(&explicit[i], span, operators)?);
        }
        let closure = shiki_syntax::Closure {
            effects,
            params: names.iter().map(|a| (name(a, span), None)).collect(),
            result: None,
            body: call(&n.text, span, args),
            from_use: false,
        };
        self.rewrites.insert(
            site,
            Expr {
                span: n.span,
                kind: ExprKind::Closure(Arc::new(closure)),
            },
        );
        Ok(Ty::Function(params, result, row))
    }

    /// `a op b` through a standard trait: `<` and friends through `Ord`,
    /// arithmetic through `Add` and the other operator traits.
    pub(super) fn trait_binary(
        &mut self,
        op: &str,
        left: &Expr,
        right: &Expr,
        a: &Ty,
        b: &Ty,
        here: Option<(usize, Span)>,
    ) -> Fallible<Option<Ty>> {
        let (a, b) = (self.inf.resolve(a), self.inf.resolve(b));
        fn ord_via_trait(ty: &Ty) -> bool {
            user(ty)
                || matches!(ty, Ty::Named(n, args) if n == TUPLE && args.iter().any(ord_via_trait))
        }
        let tuple_ord = matches!(op, "<" | "<=" | ">" | ">=") && ord_via_trait(&a);
        if !user(&a) && !user(&b) && !tuple_ord {
            return Ok(None);
        }
        let span = here.map_or(left.span, |(_, s)| s);
        if matches!(op, "<" | "<=" | ">" | ">=") {
            if !tuple_ord || !self.globals.standard("Ord") {
                return Ok(None);
            }
            self.inf.unify(&a, &b, right.span)?;
            let a = self.inf.resolve(&a);
            let implements = match &a {
                Ty::Named(n, _) if n == TUPLE => self.globals.implements(&a, "Ord", self.bounds),
                _ => self.globals.head_implements(&a, "Ord", self.bounds),
            };
            if !implements {
                return Err(Diagnostic::new(
                    "SHK-T001",
                    left.span,
                    format!(
                        "operator '{op}' is not defined for {a}; implement Ord or add @derive(Eq, Ord)"
                    ),
                ));
            }
            self.inf
                .obligations
                .push((a.clone(), "Ord".into(), left.span));
            let hook_name = match op {
                "<" => "@lt",
                "<=" => "@le",
                ">" => "@gt",
                _ => "@ge",
            };
            let replacement = method(
                self.elaborated(left),
                hook_name,
                span,
                vec![self.elaborated(right)],
            );
            self.record(here, replacement);
            return Ok(Some(Ty::Bool));
        }
        let Some(&(_, interface, member)) = OPERATOR_TRAITS.iter().find(|(o, ..)| *o == op) else {
            return Ok(None);
        };
        if !self.globals.standard(interface) {
            return Ok(None);
        }
        if let Ty::Param(p) = &a {
            if !self.standard_bound(p, interface) {
                return Ok(None);
            }
            self.inf.unify(&a, &b, right.span)?;
            let operands = vec![self.elaborated(left), self.elaborated(right)];
            let replacement = self.operator_call(p, &hook(member, None), span, operands)?;
            self.record(here, replacement);
            return Ok(Some(
                self.inf
                    .equation(p, interface, "Output")
                    .unwrap_or_else(|| {
                        Ty::Projection(p.clone(), interface.into(), "Output".into())
                    }),
            ));
        }
        let Some(owner) = self.globals.owner_of(&a) else {
            return Ok(None);
        };
        let slots = self.globals.slots(&owner, interface);
        let same = matches!(&b, Ty::Var(_))
            || match (&a, &b) {
                (Ty::Named(x, _), Ty::Named(y, _)) => x == y,
                _ => a == b,
            };
        let key = if slots.contains(&None) && same {
            self.inf.unify(&a, &b, right.span)?;
            None
        } else if let Some(k) = descriptor(&b).filter(|k| slots.contains(&Some(k.clone()))) {
            Some(k)
        } else {
            return Ok(None);
        };
        let slot = key
            .as_ref()
            .map_or_else(|| interface.to_owned(), |k| format!("{interface}#{k}"));
        if matches!(a, Ty::Named(..)) {
            self.inf
                .obligations
                .push((a.clone(), slot.clone(), left.span));
        }
        let output = self
            .globals
            .slot_item(&a, &owner, &slot, "Output")
            .expect("checked associated type");
        let replacement = method(
            self.elaborated(left),
            &hook(member, key.as_deref()),
            span,
            vec![self.elaborated(right)],
        );
        self.record(here, replacement);
        Ok(Some(output))
    }

    /// `-v` through `Neg`.
    pub(super) fn trait_neg(
        &mut self,
        operand: &Expr,
        ty: &Ty,
        here: Option<(usize, Span)>,
    ) -> Fallible<Option<Ty>> {
        let ty = self.inf.resolve(ty);
        if !user(&ty) || !self.globals.standard("Neg") {
            return Ok(None);
        }
        let output = match &ty {
            Ty::Param(p) if self.standard_bound(p, "Neg") => self
                .inf
                .equation(p, "Neg", "Output")
                .unwrap_or_else(|| Ty::Projection(p.clone(), "Neg".into(), "Output".into())),
            Ty::Named(n, _) if self.globals.slots(n, "Neg").contains(&None) => {
                self.inf
                    .obligations
                    .push((ty.clone(), "Neg".into(), operand.span));
                self.globals
                    .slot_item(&ty, n, "Neg", "Output")
                    .expect("checked associated type")
            }
            _ => return Ok(None),
        };
        let span = here.map_or(operand.span, |(_, s)| s);
        let value = self.elaborated(operand);
        let replacement = match &ty {
            Ty::Param(p) => self.operator_call(p, "@neg", span, vec![value])?,
            _ => method(value, "@neg", span, vec![]),
        };
        self.record(here, replacement);
        Ok(Some(output))
    }

    /// `v[i]` through `Index[Idx]`.
    pub(super) fn trait_index(
        &mut self,
        base: &Expr,
        index: &Expr,
        ty: &Ty,
        here: Option<(usize, Span)>,
    ) -> Fallible<Option<Ty>> {
        let ty = self.inf.resolve(ty);
        let Ty::Named(n, _) = &ty else {
            return Ok(None);
        };
        if !user(&ty) || !self.globals.standard("Index") {
            return Ok(None);
        }
        let slots = self.globals.slots(n, "Index");
        if slots.is_empty() {
            return Ok(None);
        }
        let idx = self.expr(index)?;
        let idx = self.inf.resolve(&idx);
        let key = descriptor(&idx).filter(|k| slots.contains(&Some(k.clone())));
        let key = match key {
            Some(k) => Some(k),
            None if slots.contains(&None) && idx == ty => None,
            None => {
                return Err(Diagnostic::new(
                    "SHK-T007",
                    index.span,
                    format!("{ty} does not implement Index[{idx}]"),
                ));
            }
        };
        let slot = key
            .as_ref()
            .map_or_else(|| "Index".to_owned(), |k| format!("Index#{k}"));
        self.inf
            .obligations
            .push((ty.clone(), slot.clone(), base.span));
        let output = self
            .globals
            .slot_item(&ty, n, &slot, "Output")
            .expect("checked associated type");
        let span = here.map_or(base.span, |(_, s)| s);
        let replacement = method(
            self.elaborated(base),
            &hook("index", key.as_deref()),
            span,
            vec![self.elaborated(index)],
        );
        self.record(here, replacement);
        Ok(Some(output))
    }

    /// The element type of `for x in value` over a custom iterator or a
    /// type implementing `IntoIterator`.
    pub(super) fn trait_iterable(&mut self, items: &Expr, source: &Ty) -> Fallible<Option<Ty>> {
        let source = self.inf.resolve(source);
        if !user(&source) {
            return Ok(None);
        }
        for interface in ["IntoIterator", "Iterator"] {
            if !self
                .globals
                .head_implements(&source, interface, self.bounds)
            {
                continue;
            }
            self.inf
                .obligations
                .push((source.clone(), interface.into(), items.span));
            let element = self.item(&source, interface, "Item", items.span);
            let value = self.elaborated(items);
            let replacement = if interface == "Iterator" {
                call("@iterate", at_end(items.span), vec![value])
            } else {
                method(value, "@into_iter", at_end(items.span), vec![])
            };
            self.rewrites.insert(site(items), replacement);
            return Ok(Some(element));
        }
        Ok(None)
    }

    /// Print a value through its `Display` implementation when it has its
    /// own `to_string` (a derived or empty impl prints structurally).
    pub(super) fn display_argument(&mut self, arg: &Expr, ty: &Ty, always: bool) {
        let ty = self.inf.resolve(ty);
        let custom = match &ty {
            Ty::Named(n, _) if user(&ty) => self
                .globals
                .methods
                .get(n)
                .is_some_and(|m| m.contains_key("@to_string")),
            // A type parameter dispatches on the value, as `x.to_string()`
            // does, so a generic function shows a value as its caller would
            // (ADR 0123).
            Ty::Param(_) => self.globals.standard("Display"),
            Ty::Dyn(t, _) => self.globals.has_display_supertrait(t),
            _ => false,
        };
        if custom || always {
            let replacement = method(self.elaborated(arg), "@to_string", at_end(arg.span), vec![]);
            self.rewrites.insert(site(arg), replacement);
        }
    }
}
