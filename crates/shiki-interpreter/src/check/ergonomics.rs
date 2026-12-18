//! Phase 0 syntax ergonomics elaboration (#447, #448):
//! - Implicit dot enum variants (`.Variant`, `.Variant(...)`, `.Variant { ... }`)
//! - Optional chaining (`?.`) and lazy nullish coalescing (`??`)
use super::{
    Checker, Fallible, arity,
    traits::{self, at_end, call, name},
    unique,
};
use crate::types::{Ty, display_name};
use shiki_syntax::{
    Arm, Callee, Diagnostic, EffectRow, Expr, ExprKind, Name, PatKind, Pattern, Span, TUPLE,
};
use std::collections::HashSet;

pub(crate) fn pattern_site(pat: &Pattern) -> usize {
    std::ptr::from_ref(pat) as usize
}

/// Whether `expr` is an implicit dot variant expression (`.Pending`,
/// `.Running(n)`, `.Rect { w: 1.0 }`).
pub(super) fn is_implicit_dot(expr: &Expr) -> bool {
    match &expr.kind {
        ExprKind::Var(n) => n.text.starts_with('.'),
        ExprKind::Call(c, _) | ExprKind::Struct(c, _) => c.name.text.starts_with('.'),
        ExprKind::Block(_, Some(tail)) => is_implicit_dot(tail),
        ExprKind::If(_, yes, Some(no)) => is_implicit_dot(yes) || is_implicit_dot(no),
        ExprKind::Match(_, arms) => arms.iter().any(|a| is_implicit_dot(&a.body)),
        _ => false,
    }
}

fn is_struct_variant_payload(fields: &[Ty]) -> Option<&str> {
    if fields.len() == 1
        && let Ty::Named(rec, _) = &fields[0]
        && rec != TUPLE
        && rec.rsplit("::").next().is_some_and(|s| s.contains('@'))
    {
        Some(rec.as_str())
    } else {
        None
    }
}

impl<'a> Checker<'a> {
    /// The elaborated form of `pat` with any implicit dot variant patterns
    /// resolved to their canonical qualified variant names.
    pub(super) fn elaborated_pattern(&self, pat: &Pattern) -> Pattern {
        if let Some(rewritten) = self.pattern_rewrites.get(&pattern_site(pat)) {
            return rewritten.clone();
        }
        let kind = match &pat.kind {
            PatKind::Wild | PatKind::Bind(_) | PatKind::Lit(_) => pat.kind.clone(),
            PatKind::Variant(n, args) => PatKind::Variant(
                n.clone(),
                args.iter().map(|a| self.elaborated_pattern(a)).collect(),
            ),
            PatKind::Or(alts) => {
                PatKind::Or(alts.iter().map(|a| self.elaborated_pattern(a)).collect())
            }
            PatKind::Struct(n, fields, rest) => PatKind::Struct(
                n.clone(),
                fields
                    .iter()
                    .map(|(k, p)| (k.clone(), self.elaborated_pattern(p)))
                    .collect(),
                *rest,
            ),
            PatKind::At(n, inner) => {
                PatKind::At(n.clone(), Box::new(self.elaborated_pattern(inner)))
            }
            PatKind::Slice(pre, rest, suf) => PatKind::Slice(
                pre.iter().map(|p| self.elaborated_pattern(p)).collect(),
                rest.as_ref().map(|r| Box::new(self.elaborated_pattern(r))),
                suf.iter().map(|p| self.elaborated_pattern(p)).collect(),
            ),
            PatKind::StrPrefix(prefix, rest) => {
                PatKind::StrPrefix(prefix.clone(), Box::new(self.elaborated_pattern(rest)))
            }
            PatKind::Range(lo, hi, inc) => PatKind::Range(
                Box::new(self.elaborated_pattern(lo)),
                Box::new(self.elaborated_pattern(hi)),
                *inc,
            ),
        };
        Pattern {
            span: pat.span,
            kind,
        }
    }

    /// Resolve `.Short` against an expected enum, `Option`, or `Result` type.
    pub(super) fn resolve_implicit_variant(
        &mut self,
        short: &str,
        hint: Option<&Ty>,
        span: Span,
    ) -> Fallible<(String, Ty, Vec<Ty>)> {
        let Some(expected) = hint.map(|h| self.inf.resolve(h)) else {
            return Err(Diagnostic::new(
                "SHK-T003",
                span,
                format!(
                    "cannot infer enum type for '.{short}'; add a type annotation or write the enum name"
                ),
            ));
        };
        match &expected {
            Ty::Option(t) => match short {
                "Some" => Ok(("Some".into(), Ty::Option(t.clone()), vec![*t.clone()])),
                "None" => Ok(("None".into(), Ty::Option(t.clone()), vec![])),
                _ => Err(Diagnostic::new(
                    "SHK-N001",
                    span,
                    format!("enum Option has no variant '{short}'"),
                )),
            },
            Ty::Result(t, e) => match short {
                "Ok" => Ok((
                    "Ok".into(),
                    Ty::Result(t.clone(), e.clone()),
                    vec![*t.clone()],
                )),
                "Err" => Ok((
                    "Err".into(),
                    Ty::Result(t.clone(), e.clone()),
                    vec![*e.clone()],
                )),
                _ => Err(Diagnostic::new(
                    "SHK-N001",
                    span,
                    format!("enum Result has no variant '{short}'"),
                )),
            },
            Ty::Named(enum_name, _) if self.globals.enums.contains_key(enum_name) => {
                let tags = &self.globals.enums[enum_name];
                let Some(tag_key) = tags
                    .iter()
                    .find(|k| k.rsplit("::").next().unwrap().rsplit('@').next().unwrap() == short)
                else {
                    return Err(Diagnostic::new(
                        "SHK-N001",
                        span,
                        format!("enum {} has no variant '{short}'", display_name(enum_name)),
                    ));
                };
                let owner = self.globals.instantiate(enum_name, &mut self.inf);
                self.inf.try_unify(&expected, &owner);
                self.globals.check_constructor(&owner, span)?;
                let (_, raw_params) = &self.globals.variants[tag_key];
                let params = raw_params
                    .iter()
                    .map(|p| self.globals.specialize(&owner, p))
                    .collect();
                Ok((tag_key.clone(), owner, params))
            }
            _ => Err(Diagnostic::new(
                "SHK-T003",
                span,
                format!(
                    "cannot infer enum type for '.{short}'; expected {expected}, which is not an enum"
                ),
            )),
        }
    }

    /// `.Pending` in expression position (#447).
    pub(super) fn implicit_dot_var(
        &mut self,
        expr: &Expr,
        n: &Name,
        hint: Option<&Ty>,
    ) -> Fallible<Ty> {
        let short = &n.text[1..];
        let (tag_key, owner, fields) = self.resolve_implicit_variant(short, hint, n.span)?;
        let resolved = Name {
            text: tag_key,
            ..n.clone()
        };
        self.record_layouts.constructor(&resolved);
        self.rewrites.insert(
            traits::site(expr),
            Expr {
                span: expr.span,
                kind: ExprKind::Var(resolved),
            },
        );
        if fields.is_empty() {
            Ok(self.inf.resolve(&owner))
        } else if is_struct_variant_payload(&fields).is_some() {
            arity(n, fields.len(), 0)?;
            Ok(self.inf.resolve(&owner))
        } else {
            self.record_layouts.ctor_values.insert(n.span);
            Ok(Ty::Function(
                fields,
                Box::new(self.inf.resolve(&owner)),
                EffectRow::default(),
            ))
        }
    }

    /// `.Running(n)` in expression position (#447).
    pub(super) fn implicit_dot_call(
        &mut self,
        callee: &Callee,
        args: &[Expr],
        hint: Option<&Ty>,
        here: Option<(usize, Span)>,
    ) -> Fallible<Ty> {
        let short = &callee.name.text[1..];
        let (tag_key, owner, params) =
            self.resolve_implicit_variant(short, hint, callee.name.span)?;
        arity(&callee.name, params.len(), args.len())?;
        let mut diverges = false;
        for (arg, param) in args.iter().zip(&params) {
            let expected = self.inf.resolve(param);
            diverges |= self.expect(arg, &expected)? == Ty::Never;
        }
        let resolved = Name {
            text: tag_key,
            ..callee.name.clone()
        };
        self.record_layouts.constructor(&resolved);
        let span = here.map_or(callee.span, |(_, s)| s);
        let replacement = Expr {
            span,
            kind: ExprKind::Call(
                Callee {
                    name: resolved,
                    type_args: vec![],
                },
                self.elaborated_all(args),
            ),
        };
        if let Some((site, _)) = here {
            self.rewrites.insert(site, replacement);
        }
        if diverges {
            Ok(Ty::Never)
        } else {
            Ok(self.inf.resolve(&owner))
        }
    }

    /// `.Rect { w: 1.0, h: 2.0 }` in expression position (#447).
    pub(super) fn implicit_dot_struct(
        &mut self,
        expr: &Expr,
        callee: &Callee,
        fields: &[(Name, Expr)],
        hint: Option<&Ty>,
    ) -> Fallible<Ty> {
        let short = &callee.name.text[1..];
        let (tag_key, owner, params) =
            self.resolve_implicit_variant(short, hint, callee.name.span)?;
        let Some(payload_rec) = is_struct_variant_payload(&params).map(str::to_owned) else {
            return Err(Diagnostic::new(
                "SHK-T001",
                callee.name.span,
                format!("variant '.{short}' does not have named fields"),
            ));
        };
        let payload_ty = params[0].clone();
        let record = self
            .globals
            .records
            .get(&payload_rec)
            .ok_or_else(|| crate::types::unknown(&callee.name))?;
        let mut seen = HashSet::new();
        let mut diverges = false;
        let mut elaborated_fields = Vec::with_capacity(fields.len());
        for (field, value) in fields {
            unique(&mut seen, field)?;
            let expected = self.field_type(&payload_ty, field)?;
            self.field_reference(&payload_ty, field, &expected);
            diverges |= self.expect(value, &expected)? == Ty::Never;
            elaborated_fields.push((field.clone(), self.elaborated(value)));
        }
        if let Some(missing) = record.keys().filter(|k| !seen.contains(*k)).min() {
            return Err(Diagnostic::new(
                "SHK-T002",
                expr.span,
                format!("missing field '{missing}'"),
            ));
        }
        let payload_name = Name {
            text: payload_rec.clone(),
            ..callee.name.clone()
        };
        let payload_callee = Callee {
            name: payload_name,
            type_args: vec![],
        };
        self.record_obligations(&payload_rec, &payload_ty, callee.name.span);
        self.record_layouts.add(&payload_callee, fields);
        let resolved_tag = Name {
            text: tag_key,
            ..callee.name.clone()
        };
        self.record_layouts.constructor(&resolved_tag);
        let payload_expr = Expr {
            span: expr.span,
            kind: ExprKind::Struct(payload_callee, elaborated_fields),
        };
        self.rewrites.insert(
            traits::site(expr),
            Expr {
                span: expr.span,
                kind: ExprKind::Call(
                    Callee {
                        name: resolved_tag,
                        type_args: vec![],
                    },
                    vec![payload_expr],
                ),
            },
        );
        if diverges {
            Ok(Ty::Never)
        } else {
            Ok(self.inf.resolve(&owner))
        }
    }

    /// `.Pending` or `.Running(n)` in pattern position (#447).
    pub(super) fn implicit_dot_pattern_variant(
        &mut self,
        pat: &Pattern,
        n: &Name,
        fields: &[Pattern],
        ty: &Ty,
        names: &mut HashSet<String>,
    ) -> Fallible<()> {
        let short = &n.text[1..];
        let expected = self.inf.resolve(ty);
        let (tag_key, owner, params) =
            self.resolve_implicit_variant(short, Some(&expected), n.span)?;
        self.inf.unify(ty, &owner, pat.span)?;
        arity(n, params.len(), fields.len())?;
        for (p, t) in fields.iter().zip(params) {
            self.pattern(p, &self.inf.resolve(&t), names)?;
        }
        let resolved = Name {
            text: tag_key,
            ..n.clone()
        };
        let elaborated_args = fields.iter().map(|f| self.elaborated_pattern(f)).collect();
        self.pattern_rewrites.insert(
            pattern_site(pat),
            Pattern {
                span: pat.span,
                kind: PatKind::Variant(resolved, elaborated_args),
            },
        );
        Ok(())
    }

    /// `.Rect { w, h, .. }` in pattern position (#447).
    pub(super) fn implicit_dot_pattern_struct(
        &mut self,
        pat: &Pattern,
        n: &Name,
        fields: &[(Name, Pattern)],
        rest: bool,
        ty: &Ty,
        names: &mut HashSet<String>,
    ) -> Fallible<()> {
        let short = &n.text[1..];
        let expected = self.inf.resolve(ty);
        let (tag_key, owner, params) =
            self.resolve_implicit_variant(short, Some(&expected), n.span)?;
        let Some(payload_rec) = is_struct_variant_payload(&params).map(str::to_owned) else {
            return Err(Diagnostic::new(
                "SHK-T001",
                n.span,
                format!("variant '.{short}' does not have named fields"),
            ));
        };
        self.inf.unify(ty, &owner, pat.span)?;
        let payload_name = Name {
            text: payload_rec,
            ..n.clone()
        };
        self.struct_pattern(&payload_name, fields, rest, &params[0], names)?;
        let elaborated_fields = fields
            .iter()
            .map(|(k, p)| (k.clone(), self.elaborated_pattern(p)))
            .collect();
        let resolved = Name {
            text: tag_key,
            ..n.clone()
        };
        self.pattern_rewrites.insert(
            pattern_site(pat),
            Pattern {
                span: pat.span,
                kind: PatKind::Variant(
                    resolved,
                    vec![Pattern {
                        span: pat.span,
                        kind: PatKind::Struct(payload_name, elaborated_fields, rest),
                    }],
                ),
            },
        );
        Ok(())
    }

    /// Whether `opt?.field` / `opt?.method(...)` should be treated as optional
    /// chaining rather than early-return try (`(opt?).member`).
    pub(super) fn should_optional_chain(&self) -> bool {
        !matches!(self.inf.resolve(&self.result), Ty::Option(_)) || self.in_optional_chain
    }

    /// Build `match scrutinee { Some(@opt) => some_body, None => None }`.
    fn option_match(scrutinee: Expr, bind: Name, some_body: Expr, span: Span) -> Expr {
        let at = at_end(span);
        let pattern = |kind| Pattern { span: at, kind };
        let arms = vec![
            Arm {
                implicit: false,
                let_else: false,
                pattern: pattern(PatKind::Variant(
                    name("Some", at),
                    vec![pattern(PatKind::Bind(bind))],
                )),
                guard: None,
                body: some_body,
            },
            Arm {
                implicit: false,
                let_else: false,
                pattern: pattern(PatKind::Variant(name("None", at), vec![])),
                guard: None,
                body: Expr {
                    span: at,
                    kind: ExprKind::Var(name("None", at)),
                },
            },
        ];
        Expr {
            span,
            kind: ExprKind::Match(Box::new(scrutinee), arms),
        }
    }

    /// `opt?.field` when `opt` is `Option[T]` in optional-chaining position (#447).
    /// Returns `Ok(Some(result_ty))` if handled as optional chaining, or
    /// `Ok(None)` if it should fall through as standard try + field access
    /// (passing back the already-checked unwrapped type so `inner` is never
    /// checked twice).
    pub(super) fn optional_field(
        &mut self,
        expr: &Expr,
        try_expr: &Expr,
        inner: &Expr,
        field: &Name,
    ) -> Fallible<Result<Ty, Ty>> {
        let chain = self.should_optional_chain();
        let prev = std::mem::replace(&mut self.in_optional_chain, chain);
        let inner_ty = self.expr(inner);
        self.in_optional_chain = prev;
        let inner_ty = self.inf.resolve(&inner_ty?);
        if chain && let Ty::Option(t) = inner_ty {
            let t = self.inf.resolve(&t);
            let field_ty = self
                .field_type(&t, field)
                .map_err(|d| self.module_hint(d, expr))?;
            self.field_reference(&t, field, &field_ty);
            let field_ty = self.inf.resolve(&field_ty);
            let at = at_end(expr.span);
            let opt_bind = name("@opt", at);
            let access = Expr {
                span: expr.span,
                kind: ExprKind::Field(
                    Box::new(Expr {
                        span: at,
                        kind: ExprKind::Var(opt_bind.clone()),
                    }),
                    field.clone(),
                ),
            };
            let (body, result_ty) = if matches!(field_ty, Ty::Option(_)) {
                (access, field_ty)
            } else {
                (
                    call("Some", at, vec![access]),
                    Ty::Option(Box::new(field_ty)),
                )
            };
            let replacement = Self::option_match(self.elaborated(inner), opt_bind, body, expr.span);
            self.rewrites.insert(traits::site(expr), replacement);
            return Ok(Ok(result_ty));
        }
        // Standard try + field access (`Result?.field` or `Option?.field` in try mode).
        let unwrapped = self.try_operator_checked(try_expr, inner, inner_ty, try_expr.span)?;
        self.types.push((try_expr.span, unwrapped.clone()));
        Ok(Err(unwrapped))
    }

    /// `opt?.method(args)` when `opt` is `Option[T]` in optional-chaining position (#447).
    /// Returns `Ok(Ok(result_ty))` if handled as optional chaining, or
    /// `Ok(Err(unwrapped_ty))` if handled as standard try + method call.
    pub(super) fn optional_method(
        &mut self,
        try_expr: &Expr,
        inner: &Expr,
        method_name: &Name,
        args: &[Expr],
        here: Option<(usize, Span)>,
    ) -> Fallible<Result<Ty, Ty>> {
        let chain = self.should_optional_chain();
        let prev = std::mem::replace(&mut self.in_optional_chain, chain);
        let inner_ty = self.expr(inner);
        self.in_optional_chain = prev;
        let inner_ty = self.inf.resolve(&inner_ty?);
        if chain && let Ty::Option(t) = inner_ty {
            let t = self.inf.resolve(&t);
            let span = here.map_or(method_name.span, |(_, s)| s);
            let at = at_end(span);
            let opt_bind = name("@opt", at);
            let opt_var = Expr {
                span: at,
                kind: ExprKind::Var(opt_bind.clone()),
            };
            let saved_locals = self.locals.len();
            let skipped = self.moved.clone();
            self.locals.push((opt_bind.text.clone(), t, false, at));
            let synth_call = Expr {
                span,
                kind: ExprKind::Method(
                    Box::new(opt_var.clone()),
                    method_name.clone(),
                    args.to_vec(),
                ),
            };
            let synth_site = traits::site(&synth_call);
            self.site = Some((synth_site, span));
            let prev_chain = std::mem::replace(&mut self.in_optional_chain, false);
            let res = self.method(&opt_var, method_name, args, None);
            self.in_optional_chain = prev_chain;
            self.locals.truncate(saved_locals);
            self.moved.extend(skipped);
            let res_ty = self.inf.resolve(&res?);
            let call_expr = self.rewrites.remove(&synth_site).unwrap_or_else(|| Expr {
                span,
                kind: ExprKind::Method(
                    Box::new(opt_var),
                    method_name.clone(),
                    self.elaborated_all(args),
                ),
            });
            let (body, result_ty) = if matches!(res_ty, Ty::Option(_)) {
                (call_expr, res_ty)
            } else {
                (
                    call("Some", at, vec![call_expr]),
                    Ty::Option(Box::new(res_ty)),
                )
            };
            let replacement = Self::option_match(self.elaborated(inner), opt_bind, body, span);
            if let Some((site, _)) = here {
                self.rewrites.insert(site, replacement);
            }
            return Ok(Ok(result_ty));
        }
        let unwrapped = self.try_operator_checked(try_expr, inner, inner_ty, try_expr.span)?;
        self.types.push((try_expr.span, unwrapped.clone()));
        Ok(Err(unwrapped))
    }

    /// Lazy nullish coalescing `lhs ?? rhs` (#447).
    pub(super) fn nullish_coalesce(
        &mut self,
        lhs: &Expr,
        rhs: &Expr,
        hint: Option<&Ty>,
        here: Option<(usize, Span)>,
    ) -> Fallible<Ty> {
        let span = here.map_or(
            Span {
                file: lhs.span.file,
                start: lhs.span.start,
                end: rhs.span.end,
            },
            |(_, s)| s,
        );
        let direct_optional_chain = matches!(
            &lhs.kind,
            ExprKind::Field(base, _) | ExprKind::Method(base, _, _)
                if matches!(base.kind, ExprKind::Try(_))
        );
        let prev = std::mem::replace(&mut self.in_optional_chain, direct_optional_chain);
        let lhs_res = self.expr(lhs);
        self.in_optional_chain = prev;
        let lhs_ty = self.inf.resolve(&lhs_res?);
        if lhs_ty == Ty::Never {
            let skipped = self.moved.clone();
            let _ = self.expr(rhs)?;
            self.moved.extend(skipped);
            return Ok(Ty::Never);
        }
        let Ty::Option(inner) = lhs_ty else {
            return Err(Diagnostic::new(
                "SHK-T001",
                lhs.span,
                format!("'??' requires an Option on the left-hand side, found {lhs_ty}"),
            ));
        };
        let t = self.inf.resolve(&inner);
        let skipped = self.moved.clone();
        let rhs_hint = if matches!(hint.map(|h| self.inf.resolve(h)), Some(Ty::Option(_)))
            && !matches!(t, Ty::Option(_))
        {
            hint.cloned()
        } else {
            Some(t.clone())
        };
        self.hint = rhs_hint;
        let rhs_raw = self.expr(rhs)?;
        let rhs_ty = self.inf.resolve(&rhs_raw);
        self.moved.extend(skipped);
        let (wrap_some, result_ty) = if rhs_ty == Ty::Never {
            (false, self.inf.resolve(&t))
        } else if let Ty::Option(rhs_inner) = &rhs_ty
            && !matches!(t, Ty::Option(_))
            && self.inf.try_unify(&t, rhs_inner)
        {
            (true, Ty::Option(Box::new(self.inf.resolve(&t))))
        } else {
            self.inf.unify(&t, &rhs_ty, rhs.span)?;
            (false, self.inf.resolve(&t))
        };
        let at = at_end(span);
        let bind = name("@coalesce", at);
        let var = Expr {
            span: at,
            kind: ExprKind::Var(bind.clone()),
        };
        let some_body = if wrap_some {
            call("Some", at, vec![var])
        } else {
            var
        };
        let pattern = |kind| Pattern { span: at, kind };
        let arms = vec![
            Arm {
                implicit: false,
                let_else: false,
                pattern: pattern(PatKind::Variant(
                    name("Some", at),
                    vec![pattern(PatKind::Bind(bind))],
                )),
                guard: None,
                body: some_body,
            },
            Arm {
                implicit: false,
                let_else: false,
                pattern: pattern(PatKind::Variant(name("None", at), vec![])),
                guard: None,
                body: self.elaborated(rhs),
            },
        ];
        if let Some((site, _)) = here {
            self.rewrites.insert(
                site,
                Expr {
                    span,
                    kind: ExprKind::Match(Box::new(self.elaborated(lhs)), arms),
                },
            );
        }
        Ok(result_ty)
    }

    /// Membership test `lhs in rhs` (#448):
    /// - `c in 'a'..='z'` / `i in 0..<n` -> `(lhs >= lo) && (lhs < hi)` (or `<=`),
    ///   evaluating `lhs` once in left-to-right order.
    /// - `x in arr` / `x in set` / `x in enum_set` / `sub in str` -> `rhs.contains(lhs)`.
    /// - `k in map` -> `rhs.contains_key(lhs)`.
    pub(super) fn membership_in(
        &mut self,
        lhs: &Expr,
        rhs: &Expr,
        here: Option<(usize, Span)>,
    ) -> Fallible<Ty> {
        let span = here.map_or(
            Span {
                file: lhs.span.file,
                start: lhs.span.start,
                end: rhs.span.end,
            },
            |(_, s)| s,
        );
        let at = at_end(span);
        // Range form: `x in lo..<hi` or `x in lo..=hi`.
        if let ExprKind::Binary(rop, lo, hi) = &rhs.kind
            && matches!(rop.as_str(), "..<" | "..=")
        {
            let pure_range_lhs = match &lhs.kind {
                ExprKind::Lit(_) => true,
                ExprKind::Var(n) => self
                    .locals
                    .iter()
                    .rev()
                    .find(|(name, ..)| name == &n.text)
                    .is_none_or(|(_, _, mutable, _)| !*mutable),
                _ => false,
            };
            let a = self.expr(lhs)?;
            let resolved_a = self.inf.resolve(&a);
            let hint_ty = matches!(resolved_a, Ty::Fixed(_)).then(|| resolved_a.clone());
            self.hint.clone_from(&hint_ty);
            let lo_ty = self.expr(lo)?;
            self.hint = hint_ty;
            let hi_ty = self.expr(hi)?;
            let diverges = a == Ty::Never || lo_ty == Ty::Never || hi_ty == Ty::Never;
            let bound_ty = self.join(lo_ty, hi_ty, hi.span)?;
            let elem_ty = self.join(a, bound_ty, rhs.span)?;
            if elem_ty != Ty::Never
                && !matches!(
                    elem_ty,
                    Ty::Int | Ty::Fixed(_) | Ty::F64 | Ty::Narrow(_) | Ty::Char
                )
            {
                return Err(Diagnostic::new(
                    "SHK-T001",
                    rhs.span,
                    format!(
                        "range membership requires Int, Float, fixed-width integer, or Char, found {elem_ty}"
                    ),
                ));
            }
            let upper_op = if rop == "..=" { "<=" } else { "<" };
            let lo_e = self.elaborated(lo);
            let hi_e = self.elaborated(hi);
            let make_cmp = |first_x: Expr, second_x: Expr| {
                let lower = Expr {
                    span,
                    kind: ExprKind::Binary(">=".into(), Box::new(first_x), Box::new(lo_e)),
                };
                let upper = Expr {
                    span,
                    kind: ExprKind::Binary(upper_op.into(), Box::new(second_x), Box::new(hi_e)),
                };
                Expr {
                    span,
                    kind: ExprKind::Binary("&&".into(), Box::new(lower), Box::new(upper)),
                }
            };
            let replacement = if pure_range_lhs {
                let second_x = self.elaborated(lhs);
                let first_x = match &second_x.kind {
                    ExprKind::Var(n) => {
                        let s = Span {
                            file: second_x.span.file,
                            start: second_x.span.start,
                            end: second_x.span.start,
                        };
                        self.types.push((s, elem_ty.clone()));
                        if let Some(&decl) = self.definitions.get(&n.span) {
                            self.definitions.insert(s, decl);
                        }
                        Expr {
                            span: s,
                            kind: ExprKind::Var(Name {
                                span: s,
                                ..n.clone()
                            }),
                        }
                    }
                    _ => second_x.clone(),
                };
                make_cmp(first_x, second_x)
            } else {
                let bind = name(
                    "@in",
                    Span {
                        file: span.file,
                        start: span.end,
                        end: span.end,
                    },
                );
                self.types.push((bind.span, elem_ty.clone()));
                self.types.push((at, elem_ty.clone()));
                let var = Expr {
                    span: bind.span,
                    kind: ExprKind::Var(bind.clone()),
                };
                let first_var = Expr {
                    span: at,
                    kind: ExprKind::Var(Name {
                        span: at,
                        ..bind.clone()
                    }),
                };
                Expr {
                    span,
                    kind: ExprKind::Block(
                        vec![shiki_syntax::Statement::Let {
                            local: false,
                            mutable: false,
                            name: bind,
                            annotation: None,
                            value: self.elaborated(lhs),
                        }],
                        Some(Box::new(make_cmp(first_var, var))),
                    ),
                }
            };
            if let Some((site, _)) = here {
                self.rewrites.insert(site, replacement);
            }
            return Ok(if diverges { Ty::Never } else { Ty::Bool });
        }
        // Container / String form.
        let a = self.expr(lhs)?;
        let resolved_a = self.inf.resolve(&a);
        if matches!(rhs.kind, ExprKind::Array(_)) && resolved_a != Ty::Never {
            self.hint = Some(Ty::Array(Box::new(resolved_a.clone())));
        }
        let b_raw = self.expr(rhs)?;
        let b = self.inf.resolve(&b_raw);
        let diverges = a == Ty::Never || b == Ty::Never;
        let method_name = match &b {
            Ty::Map(k, _) => {
                if a != Ty::Never {
                    self.inf.unify(k, &a, lhs.span)?;
                }
                self.keys.push((lhs.span, *k.clone(), false));
                "contains_key"
            }
            Ty::Set(k) => {
                if a != Ty::Never {
                    self.inf.unify(k, &a, lhs.span)?;
                }
                self.keys.push((lhs.span, *k.clone(), false));
                "contains"
            }
            Ty::Array(t) | Ty::Sized(t, _) => {
                if a != Ty::Never {
                    self.inf.unify(t, &a, lhs.span)?;
                }
                self.comparisons.push((lhs.span, *t.clone()));
                "contains"
            }
            Ty::EnumSet(e) => {
                if a != Ty::Never {
                    self.inf.unify(e, &a, lhs.span)?;
                }
                "contains"
            }
            Ty::String => {
                if a != Ty::Never {
                    self.inf.unify(&Ty::String, &a, lhs.span)?;
                }
                "contains"
            }
            Ty::Never => "contains",
            _ => {
                return Err(Diagnostic::new(
                    "SHK-T001",
                    rhs.span,
                    format!(
                        "'in' requires a range, Array, Set, EnumSet, Map, or String on the right-hand side, found {b}"
                    ),
                ));
            }
        };
        // Always evaluate `lhs` before `rhs` unless `lhs` is a literal, so
        // uniqueness moves in `rhs` (e.g. `name in with_admin(name)` or
        // `a in [a]`) see the exact source evaluation order.
        let replacement = if matches!(lhs.kind, ExprKind::Lit(_)) {
            traits::method(
                self.elaborated(rhs),
                method_name,
                span,
                vec![self.elaborated(lhs)],
            )
        } else {
            let bind = name("@in", at);
            self.types.push((bind.span, self.inf.resolve(&a)));
            let var = Expr {
                span: at,
                kind: ExprKind::Var(bind.clone()),
            };
            Expr {
                span,
                kind: ExprKind::Block(
                    vec![shiki_syntax::Statement::Let {
                        local: false,
                        mutable: false,
                        name: bind,
                        annotation: None,
                        value: self.elaborated(lhs),
                    }],
                    Some(Box::new(traits::method(
                        self.elaborated(rhs),
                        method_name,
                        span,
                        vec![var],
                    ))),
                ),
            }
        };
        if let Some((site, _)) = here {
            self.rewrites.insert(site, replacement);
        }
        Ok(if diverges { Ty::Never } else { Ty::Bool })
    }
}
