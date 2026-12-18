//! `Cell[T]` (ADR 0148): an explicit shared mutable cell. Every operation
//! performs the State effect. The checker rewrites `Cell.new(v)` and the
//! methods of a cell into the runtime intrinsic `@cell(op, ...)`, which
//! every backend lowers the same way.
use super::*;

/// The methods of a cell.
const METHODS: &[&str] = &["get", "set", "replace", "update"];

fn string(text: &str, span: Span) -> Expr {
    Expr {
        span: traits::at_end(span),
        kind: ExprKind::Lit(Literal::String(text.into())),
    }
}

fn state() -> EffectRow {
    EffectRow {
        labels: Effects::from(["State".to_owned()]),
        ..EffectRow::default()
    }
}

pub(super) fn cell(payload: Ty) -> Ty {
    Ty::Shared("Cell", Box::new(payload))
}

impl Checker<'_> {
    /// `Cell.new(v)` and `Cell.new[T](v)`.
    pub(super) fn cell_new(
        &mut self,
        n: &Callee,
        args: &[Expr],
        hint: Option<&Ty>,
        here: Option<(usize, Span)>,
    ) -> Fallible<Ty> {
        let payload = match n.type_args.as_slice() {
            [] => match hint.map(|h| self.inf.resolve(h)) {
                Some(Ty::Shared("Cell", t)) => *t,
                _ => self.inf.fresh(),
            },
            [t] => self.globals.argument(t, false, self.scope)?,
            _ => {
                return Err(Diagnostic::new(
                    "SHK-T002",
                    n.span,
                    "Cell.new expects one type argument, the type of the value",
                ));
            }
        };
        let signature = Ty::Function(vec![payload.clone()], Box::new(cell(payload)), state());
        let result = self.adopted(signature, hint, |c, ty| c.apply(&n.name, ty, args))?;
        let span = here.map_or(n.span, |(_, s)| s);
        let mut values = vec![string("new", span)];
        values.extend(self.elaborated_all(args));
        if let Some((site, _)) = here {
            self.rewrites
                .insert(site, traits::call("@cell", span, values));
        }
        Ok(result)
    }

    /// `c.get()`, `c.set(v)`, `c.replace(v)` and `c.update(f)` on a cell.
    pub(super) fn cell_method(
        &mut self,
        base: &Expr,
        payload: Ty,
        name: &Name,
        args: &[Expr],
        here: Option<(usize, Span)>,
    ) -> Fallible<Ty> {
        let t = payload;
        let (params, result) = match name.text.as_str() {
            "get" => (vec![], t),
            "set" => (vec![t], Ty::Unit),
            "replace" => (vec![t.clone()], t),
            "update" => (vec![Ty::pure_fn(vec![t.clone()], Box::new(t))], Ty::Unit),
            _ => {
                let names = METHODS.iter().copied();
                let hint = shiki_syntax::suggest::did_you_mean(&name.text, names);
                let hint = if hint.is_empty() {
                    "; a Cell has the methods get, set, replace and update".to_owned()
                } else {
                    hint
                };
                return Err(Diagnostic::new(
                    "SHK-N001",
                    name.span,
                    format!("no method '{}' on Cell{hint}", name.text),
                ));
            }
        };
        let signature = Ty::Function(params, Box::new(result), state());
        let result = self.apply(name, signature, args)?;
        let span = here.map_or(name.span, |(_, s)| s);
        let mut values = vec![string(&name.text, span), self.elaborated(base)];
        values.extend(self.elaborated_all(args));
        if let Some((site, _)) = here {
            self.rewrites
                .insert(site, traits::call("@cell", span, values));
        }
        Ok(result)
    }
}

impl Globals<'_> {
    /// Why `ty` cannot be the payload of a cell: a cell holds data only, so
    /// values never refer back to a cell and the heap stays acyclic.
    pub(super) fn cell_payload(&self, ty: &Ty, bounds: &[(Name, Name)]) -> Option<String> {
        // Queues hold data like arrays; only functions, iterators, cells,
        // trait objects and host handles make a value non-transferable here.
        fn data(ty: &Ty) -> Ty {
            match ty {
                Ty::Deque(t) | Ty::BinaryHeap(t) => Ty::Array(Box::new(data(t))),
                Ty::Shared("Cell", _) => {
                    Ty::Function(vec![], Box::new(Ty::Unit), EffectRow::default())
                }
                Ty::Shared(k, t) => Ty::Shared(k, Box::new(data(t))),
                Ty::Named(n, args) => Ty::Named(n.clone(), args.iter().map(data).collect()),
                Ty::Option(t) => Ty::Option(Box::new(data(t))),
                Ty::Array(t) => Ty::Array(Box::new(data(t))),
                Ty::Set(t) => Ty::Set(Box::new(data(t))),
                Ty::Result(a, b) => Ty::Result(Box::new(data(a)), Box::new(data(b))),
                Ty::Map(a, b) => Ty::Map(Box::new(data(a)), Box::new(data(b))),
                other => other.clone(),
            }
        }
        if matches!(ty, Ty::Var(_)) || self.transfer(&data(ty), "Send", bounds) {
            return None;
        }
        if let Ty::Param(p) = ty {
            return Some(format!(
                "a Cell holds data only; add the bound {}: Send",
                display_name(p)
            ));
        }
        Some(format!(
            "a Cell holds data only; {ty} is or contains a function, iterator, view, Cell, trait object or host handle"
        ))
    }
}
