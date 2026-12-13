//! Use native SMT datatypes. Only generated numeric IDs appear in SMT-LIB.
//! Source tags accompany counterexamples as a separate lookup table.
use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Sort {
    Int,
    Bool,
    Text,
    F64,
    Data(usize),
}

impl Sort {
    pub(super) fn name(self) -> String {
        match self {
            Self::Int => "Int".into(),
            Self::Bool => "Bool".into(),
            Self::Text => "String".into(),
            Self::F64 => "(_ FloatingPoint 11 53)".into(),
            Self::Data(i) => format!("D{i}"),
        }
    }
    pub(super) fn domain(self, value: &str) -> Option<String> {
        match self {
            Self::Int => Some(bounded(value)),
            Self::Bool | Self::Text | Self::F64 => None,
            Self::Data(i) => Some(format!("(valid{i} {value})")),
        }
    }
}

pub(super) struct Data {
    ty: Ty,
    fields: Option<Vec<String>>,
    variants: Vec<(String, Vec<Sort>)>,
}

impl Vc<'_> {
    pub(super) fn sort(&mut self, span: Span) -> Result<Sort> {
        let ty = self.checked.type_at(span).ok_or("unresolved type")?;
        self.data_sort(ty, 0)
    }

    pub(super) fn data_sort(&mut self, ty: &Ty, depth: usize) -> Result<Sort> {
        match ty {
            Ty::Int => return Ok(Sort::Int),
            Ty::F64 if depth == 0 => return Ok(Sort::F64),
            Ty::Bool => return Ok(Sort::Bool),
            Ty::String => return Ok(Sort::Text),
            Ty::Dyn(..) => return Err(TRAIT_OBJECTS),
            _ => {}
        }
        if let Some(i) = self.data.iter().position(|entry| &entry.ty == ty) {
            return Ok(Sort::Data(i));
        }
        if depth >= 16 || self.data.len() >= 256 {
            return Err("recursive or excessively large datatype");
        }
        let mut fields = None;
        let constructors = match ty {
            Ty::Option(t) => vec![("None".into(), vec![]), ("Some".into(), vec![*t.clone()])],
            Ty::Result(t, e) => vec![
                ("Ok".into(), vec![*t.clone()]),
                ("Err".into(), vec![*e.clone()]),
            ],
            Ty::Named(n, args) if n == TUPLE => vec![(TUPLE.into(), args.clone())],
            Ty::Named(n, _) => {
                if let Some(variants) = self.checked.enum_variants(ty) {
                    variants
                } else {
                    let record = self
                        .checked
                        .record_fields(ty)
                        .ok_or("expected a plain algebraic type")?;
                    let (names, types) = record.into_iter().unzip();
                    fields = Some(names);
                    vec![(n.clone(), types)]
                }
            }
            _ => return Err("expected Int, Bool, String or a supported algebraic type"),
        };
        if constructors.is_empty() || constructors.len() > 2048 {
            return Err("empty or excessively large datatype");
        }
        // A direct occurrence of this *specialization* can point back to
        // the datatype being declared. All its other dependencies must be
        // declared first. Indirect cycles still hit the expansion limit.
        if constructors.iter().all(|(_, args)| args.contains(ty)) {
            return Err("recursive datatype has no finite base constructor");
        }
        let mut pending = vec![];
        for (tag, params) in constructors {
            let mut payload = vec![];
            for param in params {
                if &param == ty {
                    payload.push(None);
                } else {
                    payload.push(Some(self.data_sort(&param, depth + 1)?));
                }
            }
            pending.push((tag, payload));
        }
        let id = self.data.len();
        let variants: Vec<(String, Vec<Sort>)> = pending
            .into_iter()
            .map(|(tag, args)| {
                let args = args
                    .into_iter()
                    .map(|s| s.unwrap_or(Sort::Data(id)))
                    .collect();
                (tag, args)
            })
            .collect();
        let mut domain = String::from("true");
        write!(self.query.smt, "(declare-datatype D{id} (").unwrap();
        for (k, (tag, fields)) in variants.iter().enumerate() {
            let ctor = format!("c{id}_{k}");
            self.query.constructors.insert(ctor.clone(), tag.clone());
            write!(self.query.smt, "({ctor}").unwrap();
            for (j, &field) in fields.iter().enumerate() {
                let selector = format!("s{id}_{k}_{j}");
                write!(self.query.smt, " ({selector} {})", field.name()).unwrap();
                // Bound each observed node. A recursive SMT predicate here
                // can cause infinite unfolding even on a simple tag test.
                if field != Sort::Data(id)
                    && let Some(test) = field.domain(&format!("({selector} x)"))
                {
                    write!(domain, " (=> ((_ is {ctor}) x) {test})").unwrap();
                }
            }
            self.query.smt.push(')');
        }
        writeln!(
            self.query.smt,
            "))\n(define-fun valid{id} ((x D{id})) Bool (and {domain}))"
        )
        .unwrap();
        self.data.push(Data {
            ty: ty.clone(),
            fields,
            variants,
        });
        Ok(Sort::Data(id))
    }

    fn variant(&self, id: usize, name: &str) -> Result<usize> {
        let tag = name.rsplit('.').next().unwrap();
        self.data[id]
            .variants
            .iter()
            .position(|(n, _)| n == tag)
            .ok_or("unknown constructor")
    }

    pub(super) fn construct(&mut self, span: Span, name: &Name, args: &[Expr]) -> Result<String> {
        let sort = self.sort(span)?;
        let Sort::Data(i) = sort else {
            return Err("unsupported reference");
        };
        let k = self.variant(i, &name.text)?;
        if self.data[i].variants[k].1.len() != args.len() {
            return Err("wrong constructor arity");
        }
        if args.is_empty() {
            return Ok(format!("c{i}_{k}"));
        }
        let mut term = format!("(c{i}_{k}");
        for arg in args {
            write!(term, " {}", self.expr(arg)?).unwrap();
        }
        term.push(')');
        Ok(self.define(term, sort))
    }

    pub(super) fn inspect_tag(&mut self, base: &Expr, method: &str) -> Result<String> {
        let tag = match (self.checked.type_at(base.span), method) {
            (Some(Ty::Option(_)), "is_some") => "Some",
            (Some(Ty::Option(_)), "is_none") => "None",
            (Some(Ty::Result(..)), "is_ok") => "Ok",
            (Some(Ty::Result(..)), "is_err") => "Err",
            _ => return Err("unsupported method"),
        };
        let Sort::Data(i) = self.sort(base.span)? else {
            return Err("expected a datatype");
        };
        let k = self.variant(i, tag)?;
        let t = self.expr(base)?;
        Ok(self.define(format!("((_ is c{i}_{k}) {t})"), Sort::Bool))
    }

    pub(super) fn unwrap_or(&mut self, base: &Expr, default: &Expr) -> Result<String> {
        let tag = match self.checked.type_at(base.span) {
            Some(Ty::Option(_)) => "Some",
            Some(Ty::Result(..)) => "Ok",
            _ => return Err("unsupported unwrap_or method"),
        };
        let Sort::Data(i) = self.sort(base.span)? else {
            return Err("expected a datatype");
        };
        let k = self.variant(i, tag)?;
        let value = self.expr(base)?;
        // unwrap_or evaluates its argument even for Some and Ok.
        let fallback = self.expr(default)?;
        let sort = self.data[i].variants[k].1[0];
        Ok(self.define(
            format!("(ite ((_ is c{i}_{k}) {value}) (s{i}_{k}_0 {value}) {fallback})"),
            sort,
        ))
    }

    pub(super) fn destructure(&mut self, pat: &Pattern, value: &Expr) -> Result<()> {
        let term = self.expr(value)?;
        let sort = self.sort(value.span)?;
        let previous = std::mem::take(&mut self.env);
        let test = self.pattern(pat, &term, sort, "true")?;
        if self
            .env
            .keys()
            .any(|name| previous.contains_key(name) || self.arrays.contains_key(name))
        {
            return Err("shadowing in verification scope");
        }
        self.env.extend(previous);
        self.require(test, pat.span, "irrefutable binding");
        Ok(())
    }

    pub(super) fn record(&mut self, span: Span, fields: &[(Name, Expr)]) -> Result<String> {
        let sort = self.sort(span)?;
        let Sort::Data(i) = sort else {
            return Err("expected a record");
        };
        // Evaluate in source order, then pack in declaration order.
        let mut values = BTreeMap::new();
        for (name, value) in fields {
            values.insert(&name.text, self.expr(value)?);
        }
        let order = self.data[i].fields.as_ref().ok_or("expected a record")?;
        if order.is_empty() {
            return Ok(format!("c{i}_0"));
        }
        let mut term = format!("(c{i}_0");
        for name in order {
            write!(term, " {}", values.get(name).ok_or("missing field")?).unwrap();
        }
        term.push(')');
        Ok(self.define(term, sort))
    }

    /// `S { f: v, ..base }`: the listed fields in source order, then the
    /// base, whose selectors supply the remaining fields.
    pub(super) fn update(
        &mut self,
        span: Span,
        fields: &[(Name, Expr)],
        base: &Expr,
    ) -> Result<String> {
        let sort = self.sort(span)?;
        let Sort::Data(i) = sort else {
            return Err("expected a record");
        };
        let mut values = BTreeMap::new();
        for (name, value) in fields {
            values.insert(name.text.clone(), self.expr(value)?);
        }
        let base = self.expr(base)?;
        let order = self.data[i].fields.clone().ok_or("expected a record")?;
        let parts: Vec<_> = order
            .iter()
            .enumerate()
            .map(|(j, name)| {
                values
                    .remove(name)
                    .unwrap_or_else(|| format!("(s{i}_0_{j} {base})"))
            })
            .collect();
        Ok(self.define(self.rebuild(i, parts), sort))
    }

    /// `p.a.b = v` and `p.a.b += v`: every record on the path is rebuilt
    /// around the new value. Elements of arrays are outside the subset.
    pub(super) fn assign_fields(
        &mut self,
        name: &Name,
        path: &[Place],
        op: &str,
        rhs: &Expr,
    ) -> Result<()> {
        let (root, sort, mutable) = self
            .env
            .get(&name.text)
            .cloned()
            .ok_or("unbound assignment")?;
        if !mutable {
            return Err("assignment to an immutable binding");
        }
        // Validate the path and read the pre-RHS value for compound updates.
        let (mut current, mut current_sort) = (root, sort);
        for step in path {
            let Place::Field(field) = step else {
                return Err("assignments through array elements are unsupported");
            };
            let Sort::Data(i) = current_sort else {
                return Err("expected a record");
            };
            let j = self.data[i]
                .fields
                .as_ref()
                .ok_or("expected a record")?
                .iter()
                .position(|n| n == &field.text)
                .ok_or("missing field")?;
            let field_sort = self.data[i].variants[0].1[j];
            if op != "=" {
                current = self.define(format!("(s{i}_0_{j} {current})"), field_sort);
            }
            current_sort = field_sort;
        }
        let mut new = self.expr(rhs)?;
        // Records exclude floats (see data_sort), so only Int remains.
        if op != "=" {
            if current_sort != Sort::Int {
                return Err("compound assignments require Int or F64");
            }
            new = self.arithmetic(&op[..1], &current, &new, name.span)?;
        }
        // Reload `name` after evaluating `rhs`, because `rhs` may itself have
        // mutated sibling fields or reassigned `name` (matches eval.rs).
        let (reloaded, reloaded_sort, _) = self.env[&name.text].clone();
        let mut outer = vec![];
        let (mut container, mut container_sort) = (reloaded, reloaded_sort);
        for step in path {
            let Place::Field(field) = step else {
                unreachable!("validated field path");
            };
            let Sort::Data(i) = container_sort else {
                return Err("expected a record");
            };
            let j = self.data[i]
                .fields
                .as_ref()
                .ok_or("expected a record")?
                .iter()
                .position(|n| n == &field.text)
                .ok_or("missing field")?;
            let field_sort = self.data[i].variants[0].1[j];
            outer.push((container.clone(), i, j));
            container = self.define(format!("(s{i}_0_{j} {container})"), field_sort);
            container_sort = field_sort;
        }
        for (container, i, j) in outer.into_iter().rev() {
            let parts = (0..self.data[i].variants[0].1.len())
                .map(|k| {
                    if k == j {
                        new.clone()
                    } else {
                        format!("(s{i}_0_{k} {container})")
                    }
                })
                .collect();
            new = self.define(self.rebuild(i, parts), Sort::Data(i));
        }
        self.env.insert(name.text.clone(), (new, sort, mutable));
        Ok(())
    }

    fn rebuild(&self, i: usize, parts: Vec<String>) -> String {
        if parts.is_empty() {
            format!("c{i}_0")
        } else {
            format!("(c{i}_0 {})", parts.join(" "))
        }
    }

    pub(super) fn projection(&mut self, base: &Expr, field: &Name) -> Result<String> {
        let Sort::Data(i) = self.sort(base.span)? else {
            return Err("expected product type");
        };
        let j = if let Some(names) = &self.data[i].fields {
            names
                .iter()
                .position(|n| n == &field.text)
                .ok_or("missing field")?
        } else {
            self.variant(i, TUPLE)?;
            field
                .text
                .parse::<usize>()
                .map_err(|_| "expected a tuple field")?
        };
        let sort = *self.data[i].variants[0].1.get(j).ok_or("missing field")?;
        let term = self.expr(base)?;
        Ok(self.define(format!("(s{i}_0_{j} {term})"), sort))
    }

    fn pattern(
        &mut self,
        pattern: &Pattern,
        term: &str,
        sort: Sort,
        parent: &str,
    ) -> Result<String> {
        match &pattern.kind {
            PatKind::Wild => Ok("true".into()),
            PatKind::Bind(n) => {
                self.env
                    .insert(n.text.clone(), (term.to_string(), sort, false));
                Ok("true".into())
            }
            PatKind::Lit(Literal::Bool(b)) => Ok(format!("(= {term} {b})")),
            PatKind::Lit(Literal::String(s)) => Ok(format!("(= {term} {})", text_literal(s))),
            PatKind::Lit(Literal::Int(n)) => Ok(format!("(= {term} {})", integer(*n))),
            PatKind::Lit(_) => Err("unsupported pattern literal"),
            PatKind::Variant(name, fields) => {
                let Sort::Data(i) = sort else {
                    return Err("expected datatype pattern");
                };
                let k = self.variant(i, &name.text)?;
                let mut test = format!("(and ((_ is c{i}_{k}) {term})");
                if fields.len() != self.data[i].variants[k].1.len() {
                    return Err("wrong pattern arity");
                }
                let active = format!("(and {parent} ((_ is c{i}_{k}) {term}))");
                for (j, field) in fields.iter().enumerate() {
                    let sort = self.data[i].variants[k].1[j];
                    let value = self.define(format!("(s{i}_{k}_{j} {term})"), sort);
                    // Recursive children can only be observed through a
                    // pattern. Constrain the next layer under *all* enclosing
                    // constructor tests, never on an unspecified selector.
                    if sort == Sort::Data(i) {
                        self.assume(&format!("(=> {active} (valid{i} {value}))"));
                    }
                    write!(test, " {}", self.pattern(field, &value, sort, &active)?).unwrap();
                }
                test.push(')');
                Ok(self.define(test, Sort::Bool))
            }
            // Without bindings an or-pattern is the disjunction of its tests.
            PatKind::Or(alternatives) if pattern.bindings().is_empty() => {
                let mut test = String::from("(or");
                for alt in alternatives {
                    write!(test, " {}", self.pattern(alt, term, sort, parent)?).unwrap();
                }
                test.push(')');
                Ok(self.define(test, Sort::Bool))
            }
            PatKind::Or(_) => {
                Err("or-patterns that bind variables are unsupported by the verifier")
            }
        }
    }

    // Pattern selectors are total in SMT but have an unspecified value for
    // other constructors. A guard can only observe them on a matching path.
    pub(super) fn alternatives(&mut self, span: Span, base: &Expr, arms: &[Arm]) -> Result<String> {
        let value = self.expr(base)?;
        let input = self.sort(base.span)?;
        let output = self.result_sort(span)?;
        let mut pending = String::from("true");
        let mut choices = vec![];
        for arm in arms {
            let mut outer = self.env.clone();
            let test = self.pattern(&arm.pattern, &value, input, "true")?;
            let mut take = self.define(format!("(and {pending} {test})"), Sort::Bool);
            if let Some(g) = &arm.guard {
                let guard = self.branch(g, &take)?;
                take = self.define(format!("(and {take} {guard})"), Sort::Bool);
            }
            let body = self.branch(&arm.body, &take)?;
            // Pattern binders are immutable, possibly shadowing a mutable
            // outer name. Discard binders but keep writes to outer slots.
            for (name, binding) in &mut outer {
                let current = &self.env[name];
                if current.2 {
                    binding.0.clone_from(&current.0);
                }
            }
            self.env = outer;
            pending = self.define(format!("(and {pending} (not {take}))"), Sort::Bool);
            choices.push((take, body));
        }
        self.require(format!("(not {pending})"), span, "exhaustive match");
        let (_, mut result) = choices.pop().ok_or("empty match")?;
        for (test, body) in choices.into_iter().rev() {
            result = self.define(format!("(ite {test} {body} {result})"), output);
        }
        Ok(result)
    }
}
