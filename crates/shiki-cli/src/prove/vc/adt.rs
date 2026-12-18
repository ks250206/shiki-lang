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
    /// A fixed-width integer: a bitvector of its width (ADR 0092).
    Bits(Width),
}

impl Sort {
    pub(super) fn name(self) -> String {
        match self {
            Self::Int => "Int".into(),
            Self::Bool => "Bool".into(),
            Self::Text => "String".into(),
            Self::F64 => "(_ FloatingPoint 11 53)".into(),
            Self::Data(i) => format!("D{i}"),
            Self::Bits(w) => format!("(_ BitVec {})", bits::layout(w).0),
        }
    }
    pub(super) fn domain(self, value: &str) -> Option<String> {
        match self {
            Self::Int => Some(bounded(value)),
            // Every character occupies at least one byte: no string that
            // exists has more than Int.MAX characters (ADR 0092). Only real
            // values get this fact: ghost terms are mathematical strings.
            Self::Text => Some(format!("(<= (str.len {value}) 9223372036854775807)")),
            Self::Bool | Self::F64 | Self::Bits(_) => None,
            Self::Data(i) => Some(format!("(valid{i} {value})")),
        }
    }
}

pub(super) struct Data {
    pub(super) ty: Ty,
    pub(super) fields: Option<Vec<String>>,
    pub(super) variants: Vec<(String, Vec<Sort>)>,
    /// The sorts of a map or a set (ADR 0092).
    pub(super) table: Option<tables::Table>,
    /// The sorts of an `EnumSet` or `EnumMap` (ADR 0110).
    pub(super) enum_coll: Option<enums::EnumColl>,
}

impl Data {
    pub(super) fn table(ty: Ty, table: tables::Table) -> Self {
        Self {
            ty,
            fields: None,
            variants: vec![],
            table: Some(table),
            enum_coll: None,
        }
    }

    pub(super) fn enum_coll(ty: Ty, coll: enums::EnumColl) -> Self {
        Self {
            ty,
            fields: None,
            variants: vec![],
            table: None,
            enum_coll: Some(coll),
        }
    }
}

impl<'a> Vc<'a> {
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
            Ty::Fixed(w) => return Ok(Sort::Bits(*w)),
            Ty::Dyn(..) => return Err(TRAIT_OBJECTS),
            _ => {}
        }
        if let Some(i) = self.data.iter().position(|entry| &entry.ty == ty) {
            return Ok(Sort::Data(i));
        }
        if depth >= 16 || self.data.len() >= 256 {
            return Err("recursive or excessively large datatype");
        }
        if matches!(ty, Ty::Map(..) | Ty::Set(_)) {
            return self.table_sort(ty, depth);
        }
        if matches!(ty, Ty::EnumSet(_) | Ty::EnumMap(..)) {
            return self.enum_coll_sort(ty, depth);
        }
        let mut fields: Option<Vec<String>> = None;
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
                    // Records with an invariant and newtypes too: their
                    // values come only from try_from (ADR 0092).
                    let (record, _) = self
                        .checked
                        .binding_record(ty)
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
        if let Some(names) = &fields {
            (self.query.fields).insert(format!("c{id}_0"), names.clone());
        }
        self.data.push(Data {
            ty: ty.clone(),
            fields,
            variants,
            table: None,
            enum_coll: None,
        });
        Ok(Sort::Data(id))
    }

    pub(super) fn variant(&self, id: usize, name: &str) -> Result<usize> {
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
            let term = format!("c{i}_{k}");
            self.size(i, k, &term, &[]);
            return Ok(term);
        }
        let mut term = format!("(c{i}_{k}");
        let mut fields = vec![];
        for arg in args {
            let field = self.expr(arg)?;
            write!(term, " {field}").unwrap();
            fields.push(field);
        }
        term.push(')');
        let value = self.define(term, sort);
        self.size(i, k, &value, &fields);
        Ok(value)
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
        let term = self.define(term, sort);
        self.built_invariant(&term, i, span)?;
        Ok(term)
    }

    /// `S { f: v, .. }` (ADR 0111): listed fields in source order, then omitted
    /// fields from their synthesized `S@default$f` helper bodies.
    pub(super) fn default_record(
        &mut self,
        span: Span,
        callee: &Callee,
        fields: &[(Name, Expr)],
    ) -> Result<String> {
        let sort = self.sort(span)?;
        let Sort::Data(i) = sort else {
            return Err("expected a record");
        };
        let mut values = BTreeMap::new();
        for (name, value) in fields {
            values.insert(name.text.clone(), self.expr(value)?);
        }
        let order = self.data[i].fields.clone().ok_or("expected a record")?;
        if order.is_empty() {
            return Ok(format!("c{i}_0"));
        }
        let mut term = format!("(c{i}_0");
        for name in &order {
            let arg = if let Some(val) = values.remove(name) {
                val
            } else {
                let helper = format!("{}@default${name}", callee.text);
                let f = self
                    .program
                    .functions
                    .iter()
                    .find(|f| f.name.text == helper)
                    .ok_or("missing default field helper")?;
                if self.callers.iter().any(|c| std::ptr::eq(*c, f)) {
                    return Err("cyclic default field value");
                }
                if self.callers.len() >= 16 || self.calls >= 128 {
                    return Err("verification call limit");
                }
                if f.body.any(&mut |e| matches!(e.kind, ExprKind::Return(_))) {
                    return Err("early return in default field value is unsupported");
                }
                self.erased(f)?;
                self.calls += 1;
                let outer_env = std::mem::take(&mut self.env);
                let outer_arrays = std::mem::take(&mut self.arrays);
                let was_spec = std::mem::replace(&mut self.in_spec, false);
                let caller_measure = self.measure.take();
                self.callers.push(self.f);
                self.f = f;
                let val = self.expr(&f.body);
                self.env = outer_env;
                self.arrays = outer_arrays;
                self.f = self.callers.pop().unwrap();
                self.in_spec = was_spec;
                self.measure = caller_measure;
                val?
            };
            write!(term, " {arg}").unwrap();
        }
        term.push(')');
        let term = self.define(term, sort);
        self.built_invariant(&term, i, span)?;
        Ok(term)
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
        let term = self.define(self.rebuild(i, parts), sort);
        self.built_invariant(&term, i, span)?;
        Ok(term)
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
        // Records exclude floats (see data_sort): Int, fixed-width
        // integers and strings remain.
        if op != "=" {
            new = self.compound(op, &current, &new, current_sort, name.span)?;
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

    pub(super) fn rebuild(&self, i: usize, parts: Vec<String>) -> String {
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
            PatKind::Lit(Literal::String(s)) => Ok(format!("(= {term} {})", text::literal(s)?)),
            PatKind::Lit(Literal::Int(n)) => match sort {
                Sort::Bits(w) => Ok(format!("(= {term} {})", self.fixed_int(*n, w)?)),
                _ => Ok(format!("(= {term} {})", integer(*n))),
            },
            PatKind::Lit(Literal::Fixed(n)) => {
                Ok(format!("(= {term} {})", bits::fixed_literal(n)?))
            }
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
                let mut values = vec![];
                for (j, field) in fields.iter().enumerate() {
                    let sort = self.data[i].variants[k].1[j];
                    let value = self.define(format!("(s{i}_{k}_{j} {term})"), sort);
                    // Recursive children can only be observed through a
                    // pattern. Constrain the next layer under *all* enclosing
                    // constructor tests, never on an unspecified selector.
                    // Only values of the executed body are real: a contract
                    // or ghost term may hold unexecuted, unbounded fields.
                    if sort == Sort::Data(i) && self.executed() {
                        self.assume(&format!("(=> {active} (valid{i} {value}))"));
                    }
                    write!(test, " {}", self.pattern(field, &value, sort, &active)?).unwrap();
                    values.push(value);
                }
                // A matched value is one constructor larger than its
                // children of the same type (ADR 0089).
                self.size(i, k, term, &values);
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
            PatKind::Range(..) => match (pattern.kind.range(), sort) {
                (Some((Literal::Int(lo), Literal::Int(hi), inclusive)), Sort::Int) => {
                    let upper = if inclusive { "<=" } else { "<" };
                    Ok(self.define(
                        format!(
                            "(and (<= {} {term}) ({upper} {term} {}))",
                            integer(*lo),
                            integer(*hi)
                        ),
                        Sort::Bool,
                    ))
                }
                _ => Err("range patterns other than Int ranges are unsupported by the verifier"),
            },
            PatKind::At(n, inner) => {
                self.env
                    .insert(n.text.clone(), (term.to_string(), sort, false));
                self.pattern(inner, term, sort, parent)
            }
            PatKind::Struct(..) | PatKind::Slice(..) | PatKind::StrPrefix(..) => {
                Err("struct, slice, and string prefix patterns are unsupported by the verifier")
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
            let pat = self
                .checked
                .pattern_rewrite(&arm.pattern)
                .unwrap_or(&arm.pattern);
            let test = self.pattern(pat, &value, input, "true")?;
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

    /// `o.unwrap()` and `o.expect(m)` on an Option or a Result: the value
    /// must be `Some` or `Ok`, otherwise the runtime traps (SHK-R003).
    pub(super) fn unwrap(&mut self, base: &Expr, args: &[Expr], span: Span) -> Result<String> {
        let tag = match self.checked.type_at(base.span) {
            Some(Ty::Option(_)) => "Some",
            Some(Ty::Result(..)) => "Ok",
            _ => return Err("unsupported unwrap method"),
        };
        let Sort::Data(i) = self.sort(base.span)? else {
            return Err("expected a datatype");
        };
        let k = self.variant(i, tag)?;
        let value = self.expr(base)?;
        // The message of expect is evaluated before the test.
        for arg in args {
            self.expr(arg)?;
        }
        self.require(format!("((_ is c{i}_{k}) {value})"), span, "unwrap");
        let sort = self.data[i].variants[k].1[0];
        Ok(self.define(format!("(s{i}_{k}_0 {value})"), sort))
    }

    /// The body of `S.try_from(...)` for a record or newtype with an
    /// invariant (ADR 0092): `Ok(S { .. })` when the predicate holds and
    /// `Err(message)` otherwise. The parser generates the body with one span
    /// for every node, so the sorts come from the call site, never from the
    /// generated nodes. The parameters are bound in the environment.
    pub(super) fn validated(&mut self, callee: &Function, site: Span) -> Result<Option<String>> {
        if !self.checked.is_invariant_ctor(callee) {
            return Ok(None);
        }
        let ExprKind::If(predicate, ok, Some(err)) = &callee.body.kind else {
            return Err("unsupported validated constructor");
        };
        let (ExprKind::Call(ok_name, ok_args), ExprKind::Call(err_name, err_args)) =
            (&ok.kind, &err.kind)
        else {
            return Err("unsupported validated constructor");
        };
        let ([record], [message]) = (ok_args.as_slice(), err_args.as_slice()) else {
            return Err("unsupported validated constructor");
        };
        let (ExprKind::Validated(_, values), ExprKind::Lit(Literal::String(message))) =
            (&record.kind, &message.kind)
        else {
            return Err("unsupported validated constructor");
        };
        if ok_name.name.text != "Ok" || err_name.name.text != "Err" {
            return Err("unsupported validated constructor");
        }
        let Sort::Data(r) = self.result_sort(site)? else {
            return Err("expected a Result");
        };
        let (ok, err) = (self.variant(r, "Ok")?, self.variant(r, "Err")?);
        let Sort::Data(a) = self.data[r].variants[ok].1[0] else {
            return Err("expected a record");
        };
        let test = self.expr(predicate)?;
        let mut fields = BTreeMap::new();
        for (name, value) in values {
            fields.insert(name.text.clone(), self.expr(value)?);
        }
        let order = self.data[a].fields.clone().ok_or("expected a record")?;
        let parts = order
            .iter()
            .map(|name| fields.remove(name).ok_or("missing field"))
            .collect::<Result<Vec<_>>>()?;
        let record = self.rebuild(a, parts);
        let message = text::literal(message)?;
        Ok(Some(self.define(
            format!("(ite {test} (c{r}_{ok} {record}) (c{r}_{err} {message}))"),
            Sort::Data(r),
        )))
    }

    /// The generated `try_from` of a record or newtype with an invariant.
    pub(super) fn guard_of(&self, i: usize) -> Option<&'a Function> {
        let Ty::Named(name, _) = &self.data[i].ty else {
            return None;
        };
        if !self.checked.has_invariant_ctor(name) {
            return None;
        }
        let ctor = format!("{name}@try_from");
        self.program
            .functions
            .iter()
            .find(|f| f.name.text == ctor && self.checked.is_invariant_ctor(f))
    }

    /// A literal or `..` update of a record with an invariant runs its
    /// checked constructor and traps (SHK-R004) when the predicate is false
    /// (ADR 0166): the predicate over the built fields is an obligation, and
    /// its own trap checks are obligations too.
    pub(super) fn built_invariant(&mut self, term: &str, i: usize, span: Span) -> Result<()> {
        let Some(ctor) = self.guard_of(i) else {
            return Ok(());
        };
        let unsupported = "a literal of a record with this invariant";
        let ExprKind::If(predicate, ok, _) = &ctor.body.kind else {
            return Err(unsupported);
        };
        let ExprKind::Call(_, args) = &ok.kind else {
            return Err(unsupported);
        };
        let Some(ExprKind::Validated(_, values)) = args.first().map(|e| &e.kind) else {
            return Err(unsupported);
        };
        if !ctor.generics.is_empty() {
            return Err("a literal of a generic record with an invariant");
        }
        let order = self.data[i].fields.clone().ok_or("expected a record")?;
        let mut env = Env::new();
        for (field, value) in values {
            let (ExprKind::Var(param), Some(j)) =
                (&value.kind, order.iter().position(|n| n == &field.text))
            else {
                return Err(unsupported);
            };
            let sort = self.data[i].variants[0].1[j];
            env.insert(
                param.text.clone(),
                (format!("(s{i}_0_{j} {term})"), sort, false),
            );
        }
        let env = std::mem::replace(&mut self.env, env);
        let arrays = std::mem::take(&mut self.arrays);
        let measure = self.measure.take();
        self.callers.push(self.f);
        self.f = ctor;
        let test = self.expr(predicate);
        self.f = self.callers.pop().expect("caller");
        (self.env, self.arrays, self.measure) = (env, arrays, measure);
        self.require(test?, span, "invariant");
        Ok(())
    }

    /// Assume the invariant of an opaque value of a guarded type: every
    /// such value was built by a `try_from` that returned `Ok`, so its
    /// predicate evaluated to true without trapping. Only its runtime trap
    /// checks are facts: a callee contract or any other obligation is not
    /// established by that run (ghost clauses are erased), so such a
    /// predicate is never assumed. Returns false when it cannot be stated.
    pub(super) fn assume_invariant(&mut self, term: &str, i: usize) -> bool {
        let Some(ctor) = self.guard_of(i) else {
            return true;
        };
        let ExprKind::If(predicate, ok, _) = &ctor.body.kind else {
            return false;
        };
        let ExprKind::Call(_, args) = &ok.kind else {
            return false;
        };
        let Some(ExprKind::Validated(_, values)) = args.first().map(|e| &e.kind) else {
            return false;
        };
        if self.invariant || !ctor.generics.is_empty() {
            return false;
        }
        let Some(order) = self.data[i].fields.clone() else {
            return false;
        };
        // Parameters of try_from name the fields through `Validated`.
        let mut env = Env::new();
        for (field, value) in values {
            let (ExprKind::Var(param), Some(j)) =
                (&value.kind, order.iter().position(|n| n == &field.text))
            else {
                return false;
            };
            let sort = self.data[i].variants[0].1[j];
            env.insert(
                param.text.clone(),
                (format!("(s{i}_0_{j} {term})"), sort, false),
            );
        }
        let saved = (
            std::mem::replace(&mut self.env, env),
            std::mem::take(&mut self.arrays),
            std::mem::replace(&mut self.in_spec, true),
            std::mem::replace(&mut self.summary, false),
            std::mem::replace(&mut self.unexecuted, false),
            self.measure.take(),
            self.path.clone(),
            self.failure,
        );
        self.invariant = true;
        self.untrusted = false;
        self.callers.push(self.f);
        self.f = ctor;
        let test = self.expr(predicate).and_then(|test| {
            if self.untrusted {
                Err("an invariant whose checks are not runtime traps")
            } else {
                Ok(test)
            }
        });
        self.f = self.callers.pop().expect("caller");
        self.invariant = false;
        self.untrusted = false;
        let (env, arrays, in_spec, summary, unexecuted, measure, path, failure) = saved;
        (
            self.env,
            self.arrays,
            self.in_spec,
            self.summary,
            self.unexecuted,
            self.measure,
        ) = (env, arrays, in_spec, summary, unexecuted, measure);
        match test {
            Ok(test) => {
                self.assume(&test);
                self.assumed_invariants = true;
                true
            }
            Err(_) => {
                // Forget facts of a partial translation.
                self.path = path;
                self.failure = failure;
                false
            }
        }
    }

    /// `n.value()` of a newtype: its only field.
    pub(super) fn newtype_value(&mut self, base: &Expr) -> Result<String> {
        let Sort::Data(i) = self.sort(base.span)? else {
            return Err("unsupported method");
        };
        if self.data[i].fields.as_deref() != Some(&["@inner".to_string()][..]) {
            return Err("unsupported method");
        }
        let sort = self.data[i].variants[0].1[0];
        let term = self.expr(base)?;
        Ok(self.define(format!("(s{i}_0_0 {term})"), sort))
    }
}
