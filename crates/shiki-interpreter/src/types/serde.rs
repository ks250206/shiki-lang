//! Declaration-time checking of `@serde(...)`, `@json(...)`, and `@csv(...)`
//! attributes (ADR 0078, ADR 0112).
use super::*;
use crate::codec::{EnumTagging, EnumWire, Fallback, FormatKind, UnitSpec, UnknownFields, Wire};
use std::collections::{BTreeMap, BTreeSet};

/// Checked `@serde(with / serialize / deserialize)` adapter on one struct field.
#[derive(Clone, Debug)]
pub struct CustomFieldSpec {
    pub wire_ty: Ty,
    pub encode: String,
    pub decode: String,
    pub encode_result: bool,
    pub decode_result: bool,
}

fn has_type_param(ty: &Ty) -> bool {
    match ty {
        Ty::Param(_) | Ty::ConstParam(_) => true,
        Ty::Array(t)
        | Ty::Option(t)
        | Ty::Deque(t)
        | Ty::BinaryHeap(t)
        | Ty::Set(t)
        | Ty::Iterator(t)
        | Ty::Shared(_, t) => has_type_param(t),
        Ty::Map(a, b) | Ty::Result(a, b) => has_type_param(a) || has_type_param(b),
        Ty::Named(_, args) | Ty::Shape(_, args) => args.iter().any(has_type_param),
        Ty::Function(args, r, _) => args.iter().any(has_type_param) || has_type_param(r),
        _ => false,
    }
}

fn quantity_dim(ty: &Ty) -> Option<Dimension> {
    match ty {
        Ty::Numeric(Numeric::Quantity(d)) => Some(*d),
        Ty::Option(inner) | Ty::Array(inner) => match inner.as_ref() {
            Ty::Numeric(Numeric::Quantity(d)) => Some(*d),
            _ => None,
        },
        _ => None,
    }
}

fn default_descriptor(ty: &Ty) -> Option<String> {
    match ty {
        Ty::Array(_) => Some("Array".into()),
        Ty::Option(_) => Some("Option".into()),
        Ty::Map(..) => Some("Map".into()),
        Ty::Set(..) => Some("Set".into()),
        Ty::Named(n, args) if n == TUPLE => {
            let parts = args
                .iter()
                .map(default_descriptor)
                .collect::<Option<Vec<_>>>()?;
            Some(format!("@tuple[{}]", parts.join(",")))
        }
        _ => descriptor(ty),
    }
}

pub(crate) fn default_fallback(ty: &Ty) -> Option<Fallback> {
    match ty {
        Ty::Array(_) => Some(Fallback::Empty),
        Ty::Option(_) => Some(Fallback::NoneVal),
        Ty::Map(..) => Some(Fallback::DefaultTrait("Map".into())),
        Ty::Set(..) => Some(Fallback::DefaultTrait("Set".into())),
        _ => default_descriptor(ty).map(Fallback::DefaultTrait),
    }
}

impl<'a> Globals<'a> {
    /// Validate `@serde`, `@json`, and `@csv` on every struct and enum in the
    /// program, once all types, impls (`Default`), and function signatures are known.
    pub(super) fn collect_serde(&mut self, program: &'a Program) -> Fallible<()> {
        for s in &program.structs {
            let wire = self.build_struct_wire(s)?;
            self.json_wire.insert(s.name.text.clone(), wire);
        }
        // Pass 2: validate recursive `@serde(flatten)` cycles, key collisions,
        // and at-most-one flattened Map[String, V].
        for s in &program.structs {
            if self.json_wire[&s.name.text].flatten.is_empty() {
                continue;
            }
            self.validate_struct_flatten(s)?;
        }
        // Pass 3: validate enums (may inspect struct wires for internal tagging).
        for e in &program.enums {
            let ewire = self.build_enum_wire(e)?;
            self.enum_wire.insert(e.name.text.clone(), ewire);
        }
        Ok(())
    }

    fn build_struct_wire(&mut self, s: &'a Struct) -> Fallible<Wire> {
        let error = |span, msg: String| Diagnostic::new("SHK-T011", span, msg);
        let types = &self.records[&s.name.text];
        let mut rename_all: Option<SerdeCase> = None;
        let mut unknown = UnknownFields::Default;
        let mut has_serde = false;

        if let Some(st) = &s.serde {
            has_serde = true;
            if let Some((_, span)) = &st.tag {
                return Err(error(
                    *span,
                    "@serde(tag = ...) is only valid on an enum".into(),
                ));
            }
            if let Some((_, span)) = &st.content {
                return Err(error(
                    *span,
                    "@serde(content = ...) is only valid on an enum".into(),
                ));
            }
            if let Some(span) = st.untagged {
                return Err(error(
                    span,
                    "@serde(untagged) is only valid on an enum".into(),
                ));
            }
            if let Some((_, span)) = &st.unit {
                return Err(error(
                    *span,
                    "@serde(unit = ...) at type level is only valid on an enum".into(),
                ));
            }
            if st.deny_unknown_fields.is_some() && st.allow_unknown_fields.is_some() {
                return Err(error(
                    st.span,
                    "cannot combine @serde(deny_unknown_fields) and @serde(allow_unknown_fields)"
                        .into(),
                ));
            }
            if st.deny_unknown_fields.is_some() {
                unknown = UnknownFields::Deny;
            } else if st.allow_unknown_fields.is_some() {
                unknown = UnknownFields::Allow;
            }
            if let Some((case_name, span)) = &st.rename_all {
                rename_all = Some(SerdeCase::parse(case_name).ok_or_else(|| {
                    error(
                        *span,
                        format!(
                            "unknown @serde(rename_all = {case_name:?}); expected one of snake_case, camelCase, PascalCase, kebab-case, SCREAMING_SNAKE_CASE"
                        ),
                    )
                })?);
            }
        }

        let mut serde_keys = HashSet::new();
        let mut json_keys = HashSet::new();
        let mut csv_keys = HashSet::new();

        let mut serde_rename = BTreeMap::new();
        let mut json_rename = BTreeMap::new();
        let mut csv_rename = BTreeMap::new();
        let mut serde_default = BTreeMap::new();
        let mut json_default = BTreeMap::new();
        let mut skip = BTreeSet::new();
        let mut skip_if_none = BTreeSet::new();
        let mut flatten = BTreeSet::new();

        for (field, _) in &s.fields {
            let fname = &field.text;
            let fty = &types[fname];
            let sf = s.serde_fields.get(fname);
            let jf = s.json.get(fname);
            let cf = s.csv_names.get(fname);

            if sf.is_some() {
                has_serde = true;
            }

            let is_skip = sf.and_then(|a| a.skip).is_some();
            let is_flatten = sf.and_then(|a| a.flatten).is_some();
            let is_skip_if_none = sf.and_then(|a| a.skip_if_none).is_some();

            if is_skip {
                let sp = sf.unwrap().skip.unwrap();
                if is_flatten {
                    return Err(error(
                        sp,
                        "@serde(skip) cannot be combined with flatten".into(),
                    ));
                }
                if is_skip_if_none {
                    return Err(error(
                        sp,
                        "@serde(skip) cannot be combined with skip_if_none".into(),
                    ));
                }
                if sf.unwrap().rename.is_some()
                    || jf.and_then(|a| a.rename.as_ref()).is_some()
                    || cf.is_some()
                {
                    return Err(error(
                        sp,
                        "@serde(skip) field cannot have a rename or @csv alias".into(),
                    ));
                }
                if sf.unwrap().unit.is_some() {
                    return Err(error(
                        sp,
                        "@serde(skip) cannot be combined with unit".into(),
                    ));
                }
                if sf.unwrap().with.is_some()
                    || sf.unwrap().serialize.is_some()
                    || sf.unwrap().deserialize.is_some()
                {
                    return Err(error(
                        sp,
                        "@serde(skip) cannot be combined with with/serialize/deserialize".into(),
                    ));
                }
                skip.insert(fname.clone());
            }

            if is_flatten {
                let sp = sf.unwrap().flatten.unwrap();
                if is_skip_if_none
                    || sf.unwrap().rename.is_some()
                    || sf.unwrap().default.is_some()
                    || sf.unwrap().unit.is_some()
                    || sf.unwrap().with.is_some()
                    || sf.unwrap().serialize.is_some()
                    || sf.unwrap().deserialize.is_some()
                    || jf.is_some()
                    || cf.is_some()
                {
                    return Err(error(
                        sp,
                        "@serde(flatten) cannot be combined with other field serialization options"
                            .into(),
                    ));
                }
                match fty {
                    Ty::Named(target, _)
                        if self.records.contains_key(target)
                            && !self.affine.contains(target)
                            && !self.guarded(target)
                            && !self.records[target].contains_key("@inner") => {}
                    Ty::Map(k, _) if **k == Ty::String => {}
                    Ty::Param(_) => {}
                    _ => {
                        return Err(error(
                            sp,
                            format!(
                                "@serde(flatten) on '{fname}' requires a plain struct or Map[String, V], found {fty}"
                            ),
                        ));
                    }
                }
                flatten.insert(fname.clone());
                continue;
            }

            if is_skip_if_none {
                let sp = sf.unwrap().skip_if_none.unwrap();
                if !matches!(fty, Ty::Option(_)) {
                    return Err(error(
                        sp,
                        format!("@serde(skip_if_none) requires an Option[T] field, found {fty}"),
                    ));
                }
                skip_if_none.insert(fname.clone());
            }

            // Custom unit conversion for Quantity fields.
            if let Some((unit_str, uspan)) = sf.and_then(|a| a.unit.as_ref()) {
                if sf.unwrap().with.is_some()
                    || sf.unwrap().serialize.is_some()
                    || sf.unwrap().deserialize.is_some()
                {
                    return Err(error(
                        *uspan,
                        "@serde(unit = ...) cannot be combined with with/serialize/deserialize"
                            .into(),
                    ));
                }
                let Some(expected_dim) = quantity_dim(fty) else {
                    return Err(error(
                        *uspan,
                        format!(
                            "@serde(unit = ...) requires Quantity[F64, D], Option[Quantity[F64, D]], or Array[Quantity[F64, D]], found {fty}"
                        ),
                    ));
                };
                let parsed = parse_unit_str(unit_str).map_err(|msg| {
                    Diagnostic::new(
                        "SHK-T010",
                        *uspan,
                        format!("invalid unit {unit_str:?}: {msg}"),
                    )
                })?;
                if parsed.dim != expected_dim {
                    return Err(Diagnostic::new(
                        "SHK-T010",
                        *uspan,
                        format!(
                            "unit {unit_str:?} has dimension {}, expected {expected_dim}",
                            parsed.dim
                        ),
                    ));
                }
                self.field_units.insert(
                    (s.name.text.clone(), fname.clone()),
                    UnitSpec {
                        scale: parsed.scale,
                        offset: parsed.offset,
                        symbol: parsed.symbol,
                    },
                );
            }

            // Custom `with` / `serialize` + `deserialize` converters.
            if let Some(sf) = sf
                && (sf.with.is_some() || sf.serialize.is_some() || sf.deserialize.is_some())
            {
                let spec = self.validate_custom_field(s, fname, fty, sf)?;
                self.field_custom
                    .insert((s.name.text.clone(), fname.clone()), spec);
            }

            // Resolve external keys (unless skipped).
            if !is_skip {
                let base_key = if let Some((renamed, rspan)) = sf.and_then(|a| a.rename.as_ref()) {
                    if renamed.is_empty() {
                        return Err(error(
                            *rspan,
                            "@serde(rename = ...) must be nonempty".into(),
                        ));
                    }
                    if renamed != fname {
                        serde_rename.insert(fname.clone(), renamed.clone());
                    }
                    renamed.clone()
                } else if let Some(case) = rename_all {
                    let renamed = case.apply(fname);
                    if renamed.is_empty() {
                        return Err(error(
                            field.span,
                            "@serde(rename_all) produced an empty key".into(),
                        ));
                    }
                    if renamed != *fname {
                        serde_rename.insert(fname.clone(), renamed.clone());
                    }
                    renamed
                } else {
                    fname.clone()
                };

                if !serde_keys.insert(base_key.clone()) {
                    return Err(error(
                        field.span,
                        format!("duplicate serialized field key {base_key:?}"),
                    ));
                }

                // JSON key override (`@json(rename = ...)` overrides `@serde`).
                let jkey = if let Some(jren) = jf.and_then(|a| a.rename.as_ref()) {
                    if jren.is_empty() {
                        return Err(error(
                            field.span,
                            "JSON keys must be nonempty and unique".into(),
                        ));
                    }
                    json_rename.insert(fname.clone(), jren.clone());
                    jren.clone()
                } else {
                    base_key.clone()
                };
                if !json_keys.insert(jkey) {
                    return Err(error(
                        field.span,
                        "JSON keys must be nonempty and unique".into(),
                    ));
                }

                // CSV label override (`@csv(...)` overrides `@serde`).
                let ckey = if let Some(cren) = cf {
                    if cren.is_empty() {
                        return Err(error(
                            field.span,
                            "CSV headers must be nonempty and unique".into(),
                        ));
                    }
                    csv_rename.insert(fname.clone(), cren.clone());
                    cren.clone()
                } else {
                    base_key
                };
                if !csv_keys.insert(ckey) {
                    return Err(error(
                        field.span,
                        "CSV headers must be nonempty and unique".into(),
                    ));
                }
            }

            // Defaults: `@serde(default ...)` (format-agnostic) and `@json(default = ...)` (JSON override).
            if let Some(def) = sf.and_then(|a| a.default.as_ref()) {
                let fb = self.validate_serde_default(fname, fty, def)?;
                serde_default.insert(fname.clone(), fb);
            } else if is_skip && jf.and_then(|a| a.default.as_ref()).is_none() {
                // `@serde(skip)` without an explicit default requires `Default`.
                let sp = sf.unwrap().skip.unwrap();
                let fb = self.validate_default_trait(fname, fty, sp, true)?;
                serde_default.insert(fname.clone(), fb);
            }

            if let Some(jdef) = jf.and_then(|a| a.default.as_ref()) {
                let fb = validate_json_default(field.span, fty, jdef)?;
                json_default.insert(fname.clone(), fb.clone());
                if is_skip && !serde_default.contains_key(fname) {
                    serde_default.insert(fname.clone(), fb);
                }
            }
        }

        let order = s.fields.iter().map(|(f, _)| f.text.clone()).collect();
        Ok(Wire::new(
            order,
            serde_rename,
            json_rename,
            csv_rename,
            serde_default,
            json_default,
            skip,
            skip_if_none,
            flatten,
            unknown,
            has_serde,
        ))
    }

    fn validate_default_trait(
        &self,
        fname: &str,
        fty: &Ty,
        span: Span,
        for_skip: bool,
    ) -> Fallible<Fallback> {
        if has_type_param(fty) {
            // Checked upon specialization in `schema.rs`.
            return Ok(Fallback::DefaultTrait(String::new()));
        }
        if !self.standard("Default") || !self.implements(fty, "Default", &[]) {
            let reason = if for_skip {
                format!(
                    "skipped field '{fname}' of type {fty} needs Default or @serde(default = ...)"
                )
            } else {
                format!("@serde(default) on field '{fname}': {fty} does not implement Default")
            };
            return Err(Diagnostic::new("SHK-T011", span, reason));
        }
        let Some(fb) = default_fallback(fty) else {
            return Err(Diagnostic::new(
                "SHK-T011",
                span,
                format!(
                    "@serde(default) on field '{fname}': cannot build Default descriptor for {fty}"
                ),
            ));
        };
        Ok(fb)
    }

    fn validate_serde_default(
        &self,
        fname: &str,
        fty: &Ty,
        def: &SerdeDefault,
    ) -> Fallible<Fallback> {
        match def {
            SerdeDefault::Trait(sp) => self.validate_default_trait(fname, fty, *sp, false),
            SerdeDefault::EmptyArray(sp) => match fty {
                Ty::Array(_) => Ok(Fallback::Empty),
                Ty::Option(inner) if matches!(inner.as_ref(), Ty::Array(_)) => {
                    Ok(Fallback::SomeVal(Box::new(Fallback::Empty)))
                }
                _ => Err(Diagnostic::new(
                    "SHK-T011",
                    *sp,
                    format!(
                        "@serde(default = []) requires Array[T] or Option[Array[T]], found {fty}"
                    ),
                )),
            },
            SerdeDefault::NoneValue(sp) => match fty {
                Ty::Option(_) => Ok(Fallback::NoneVal),
                _ => Err(Diagnostic::new(
                    "SHK-T011",
                    *sp,
                    format!("@serde(default = None) requires an Option[T] field, found {fty}"),
                )),
            },
            SerdeDefault::SomeValue(inner, sp) => match fty {
                Ty::Option(inner_ty) => {
                    let fb = self.validate_serde_default(fname, inner_ty, inner)?;
                    Ok(Fallback::SomeVal(Box::new(fb)))
                }
                _ => Err(Diagnostic::new(
                    "SHK-T011",
                    *sp,
                    format!("@serde(default = Some(...)) requires an Option[T] field, found {fty}"),
                )),
            },
            SerdeDefault::Literal(lit, sp) => match (fty, lit) {
                (Ty::Option(inner), lit) => {
                    let inner_fb = match_literal_default(inner, lit, *sp)?;
                    Ok(Fallback::SomeVal(Box::new(inner_fb)))
                }
                _ => match_literal_default(fty, lit, *sp),
            },
            SerdeDefault::Fn(name) => self.validate_default_fn(fname, fty, &name.text, name.span),
            SerdeDefault::Quoted {
                raw,
                resolution,
                span,
            } => {
                let is_string = matches!(fty, Ty::String)
                    || matches!(fty, Ty::Option(inner) if **inner == Ty::String);
                let string_lit = || {
                    let lit = Fallback::Lit(Literal::String(raw.clone().into()));
                    if matches!(fty, Ty::Option(_)) {
                        Fallback::SomeVal(Box::new(lit))
                    } else {
                        lit
                    }
                };
                let matches_string_fn = |candidate: &str| {
                    self.functions.get(candidate).is_some_and(|sig| {
                        sig.generics.is_empty()
                            && sig.params.is_empty()
                            && sig.function.effects.is_empty()
                            && !sig.function.asynchronous
                            && !sig.function.generator
                            && !sig.function.ghost
                            && sig.result == *fty
                    })
                };
                match resolution {
                    SerdeQuotedResolution::Unlinked => {
                        if !raw.contains("::") && !raw.contains('.') {
                            if is_string {
                                if matches_string_fn(raw) {
                                    return Ok(Fallback::Fn(raw.clone()));
                                }
                                return Ok(string_lit());
                            }
                            return self.validate_default_fn(fname, fty, raw, *span);
                        }
                        if is_string {
                            return Ok(string_lit());
                        }
                        Err(Diagnostic::new(
                            "SHK-T011",
                            *span,
                            format!("@serde(default) on field '{fname}': unknown function '{raw}'"),
                        ))
                    }
                    SerdeQuotedResolution::Resolved(candidate) => {
                        if is_string {
                            if matches_string_fn(candidate) {
                                return Ok(Fallback::Fn(candidate.clone()));
                            }
                            return Ok(string_lit());
                        }
                        self.validate_default_fn(fname, fty, candidate, *span)
                    }
                    SerdeQuotedResolution::Private(qualified) => {
                        if is_string {
                            return Ok(string_lit());
                        }
                        Err(Diagnostic::new(
                            "SHK-N004",
                            *span,
                            format!("'{qualified}' is private"),
                        ))
                    }
                    SerdeQuotedResolution::Unresolved => {
                        if is_string {
                            return Ok(string_lit());
                        }
                        Err(Diagnostic::new(
                            "SHK-T011",
                            *span,
                            format!("@serde(default) on field '{fname}': unknown function '{raw}'"),
                        ))
                    }
                }
            }
        }
    }

    fn validate_default_fn(
        &self,
        fname: &str,
        fty: &Ty,
        fn_name: &str,
        span: Span,
    ) -> Fallible<Fallback> {
        let Some(sig) = self.functions.get(fn_name) else {
            return Err(Diagnostic::new(
                "SHK-T011",
                span,
                format!(
                    "@serde(default) on field '{fname}': unknown function '{}'",
                    display_name(fn_name)
                ),
            ));
        };
        if !sig.generics.is_empty() {
            return Err(Diagnostic::new(
                "SHK-T011",
                span,
                format!(
                    "@serde(default) function '{}' cannot be generic",
                    display_name(fn_name)
                ),
            ));
        }
        if !sig.function.effects.is_empty()
            || sig.function.asynchronous
            || sig.function.generator
            || sig.function.ghost
        {
            return Err(Diagnostic::new(
                "SHK-T011",
                span,
                format!(
                    "@serde(default) function '{}' must be a pure synchronous function",
                    display_name(fn_name)
                ),
            ));
        }
        if !sig.params.is_empty() {
            return Err(Diagnostic::new(
                "SHK-T011",
                span,
                format!(
                    "@serde(default) function '{}' must take 0 arguments, found {}",
                    display_name(fn_name),
                    sig.params.len()
                ),
            ));
        }
        if sig.result != *fty {
            return Err(Diagnostic::new(
                "SHK-T011",
                span,
                format!(
                    "@serde(default) function '{}' returns {}, expected {fty}",
                    display_name(fn_name),
                    sig.result
                ),
            ));
        }
        Ok(Fallback::Fn(fn_name.to_owned()))
    }

    fn validate_custom_field(
        &self,
        _s: &Struct,
        fname: &str,
        fty: &Ty,
        sf: &SerdeFieldAttrs,
    ) -> Fallible<CustomFieldSpec> {
        let (enc_name, enc_span, dec_name, dec_span) = if let Some(with) = &sf.with {
            if sf.serialize.is_some() || sf.deserialize.is_some() {
                return Err(Diagnostic::new(
                    "SHK-T011",
                    with.name.span,
                    "@serde(with = ...) cannot be combined with serialize or deserialize",
                ));
            }
            if with.name.text.is_empty() {
                return Err(Diagnostic::new(
                    "SHK-T011",
                    with.name.span,
                    "@serde(with = ...) must be nonempty",
                ));
            }
            (
                format!("{}_encode", with.name.text),
                with.name.span,
                format!("{}_decode", with.name.text),
                with.name.span,
            )
        } else {
            let (Some(ser), Some(de)) = (&sf.serialize, &sf.deserialize) else {
                return Err(Diagnostic::new(
                    "SHK-T011",
                    sf.span,
                    format!(
                        "@serde on field '{fname}': specify both serialize and deserialize, or use with = ..."
                    ),
                ));
            };
            (
                ser.name.text.clone(),
                ser.name.span,
                de.name.text.clone(),
                de.name.span,
            )
        };

        let check_pure_unary = |role: &str, name: &str, span: Span| -> Fallible<&Signature<'a>> {
            let Some(sig) = self.functions.get(name) else {
                return Err(Diagnostic::new(
                    "SHK-T011",
                    span,
                    format!(
                        "@serde {role} function '{}' not found for field '{fname}'",
                        display_name(name)
                    ),
                ));
            };
            if !sig.generics.is_empty()
                || !sig.function.effects.is_empty()
                || sig.function.asynchronous
                || sig.function.generator
                || sig.function.ghost
            {
                return Err(Diagnostic::new(
                    "SHK-T011",
                    span,
                    format!(
                        "@serde {role} function '{}' must be a pure non-generic synchronous function",
                        display_name(name)
                    ),
                ));
            }
            if sig.params.len() != 1 {
                return Err(Diagnostic::new(
                    "SHK-T011",
                    span,
                    format!(
                        "@serde {role} function '{}' must take 1 argument, found {}",
                        display_name(name),
                        sig.params.len()
                    ),
                ));
            }
            Ok(sig)
        };

        let enc_sig = check_pure_unary("serialize", &enc_name, enc_span)?;
        if enc_sig.params[0] != *fty {
            return Err(Diagnostic::new(
                "SHK-T011",
                enc_span,
                format!(
                    "@serde serialize function '{}' expects {}, but field '{fname}' has type {fty}",
                    display_name(&enc_name),
                    enc_sig.params[0]
                ),
            ));
        }
        let (wire_ty, encode_result) = match &enc_sig.result {
            Ty::Result(ok, err) if **err == Ty::String => ((**ok).clone(), true),
            other => (other.clone(), false),
        };

        let dec_sig = check_pure_unary("deserialize", &dec_name, dec_span)?;
        if dec_sig.params[0] != wire_ty {
            return Err(Diagnostic::new(
                "SHK-T011",
                dec_span,
                format!(
                    "@serde deserialize function '{}' expects {}, but serialize produces {wire_ty}",
                    display_name(&dec_name),
                    dec_sig.params[0]
                ),
            ));
        }
        let decode_result = match &dec_sig.result {
            Ty::Result(ok, err) if **ok == *fty && **err == Ty::String => true,
            other if *other == *fty => false,
            other => {
                return Err(Diagnostic::new(
                    "SHK-T011",
                    dec_span,
                    format!(
                        "@serde deserialize function '{}' returns {other}, expected {fty} or Result[{fty}, String]",
                        display_name(&dec_name)
                    ),
                ));
            }
        };

        Ok(CustomFieldSpec {
            wire_ty,
            encode: enc_name,
            decode: dec_name,
            encode_result,
            decode_result,
        })
    }

    fn validate_struct_flatten(&self, s: &Struct) -> Fallible<()> {
        for format in [FormatKind::Serde, FormatKind::Json, FormatKind::Csv] {
            let mut keys = HashSet::new();
            let mut visiting = HashSet::new();
            let mut map_count = 0usize;
            self.walk_flatten_keys(
                &s.name.text,
                s.name.span,
                format,
                &mut visiting,
                &mut keys,
                &mut map_count,
            )?;
            if map_count > 1 {
                return Err(Diagnostic::new(
                    "SHK-T011",
                    s.name.span,
                    format!(
                        "struct '{}' has multiple @serde(flatten) Map fields; at most one is allowed",
                        display_name(&s.name.text)
                    ),
                ));
            }
        }
        Ok(())
    }

    fn walk_flatten_keys(
        &self,
        rec_name: &str,
        span: Span,
        format: FormatKind,
        visiting: &mut HashSet<String>,
        keys: &mut HashSet<String>,
        map_count: &mut usize,
    ) -> Fallible<()> {
        if !visiting.insert(rec_name.to_owned()) {
            return Err(Diagnostic::new(
                "SHK-T011",
                span,
                format!(
                    "cyclic @serde(flatten) involving '{}'",
                    display_name(rec_name)
                ),
            ));
        }
        let fields = &self.records[rec_name];
        let Some(wire) = self.json_wire.get(rec_name) else {
            // Built-in host record (e.g. Platform, FileMetadata, ProcessOutput).
            let mut names: Vec<&String> = fields.keys().collect();
            names.sort();
            for fname in names {
                if !keys.insert(fname.clone()) {
                    return Err(Diagnostic::new(
                        "SHK-T011",
                        span,
                        format!("@serde(flatten) key collision on {fname:?}"),
                    ));
                }
            }
            visiting.remove(rec_name);
            return Ok(());
        };
        for fname in &wire.order {
            if wire.skip.contains(fname) {
                continue;
            }
            if wire.flatten.contains(fname) {
                match &fields[fname] {
                    Ty::Named(inner, _) if self.records.contains_key(inner) => {
                        self.walk_flatten_keys(inner, span, format, visiting, keys, map_count)?;
                    }
                    Ty::Map(k, _) if **k == Ty::String => {
                        *map_count += 1;
                    }
                    _ => {}
                }
            } else {
                let k = wire.key_for(fname, format).to_owned();
                if !keys.insert(k.clone()) {
                    return Err(Diagnostic::new(
                        "SHK-T011",
                        span,
                        format!("@serde(flatten) key collision on {k:?}"),
                    ));
                }
            }
        }
        visiting.remove(rec_name);
        Ok(())
    }

    fn build_enum_wire(&self, e: &Enum) -> Fallible<EnumWire> {
        let error = |span, msg: String| Diagnostic::new("SHK-T011", span, msg);
        let mut rename_all: Option<SerdeCase> = None;
        let mut unknown = UnknownFields::Default;
        let mut tagging = EnumTagging::External;
        let mut unit_as_string = false;

        if let Some(et) = &e.serde {
            if et.deny_unknown_fields.is_some() && et.allow_unknown_fields.is_some() {
                return Err(error(
                    et.span,
                    "cannot combine @serde(deny_unknown_fields) and @serde(allow_unknown_fields)"
                        .into(),
                ));
            }
            if et.deny_unknown_fields.is_some() {
                unknown = UnknownFields::Deny;
            } else if et.allow_unknown_fields.is_some() {
                unknown = UnknownFields::Allow;
            }
            if let Some((case_name, span)) = &et.rename_all {
                rename_all = Some(SerdeCase::parse(case_name).ok_or_else(|| {
                    error(
                        *span,
                        format!(
                            "unknown @serde(rename_all = {case_name:?}); expected one of snake_case, camelCase, PascalCase, kebab-case, SCREAMING_SNAKE_CASE"
                        ),
                    )
                })?);
            }
            if let Some((u, span)) = &et.unit {
                match u.as_str() {
                    "string" => unit_as_string = true,
                    "external" => unit_as_string = false,
                    _ => {
                        return Err(error(
                            *span,
                            format!(
                                "unknown @serde(unit = {u:?}); expected \"string\" or \"external\""
                            ),
                        ));
                    }
                }
            }
            if let Some(sp) = et.untagged {
                if et.tag.is_some() || et.content.is_some() {
                    return Err(error(
                        sp,
                        "@serde(untagged) cannot be combined with tag or content".into(),
                    ));
                }
                tagging = EnumTagging::Untagged;
            } else if let Some((tag, tspan)) = &et.tag {
                if tag.is_empty() {
                    return Err(error(*tspan, "@serde(tag = ...) must be nonempty".into()));
                }
                if unit_as_string {
                    return Err(error(
                        *tspan,
                        "@serde(unit = \"string\") cannot be combined with tag".into(),
                    ));
                }
                if let Some((content, cspan)) = &et.content {
                    if content.is_empty() {
                        return Err(error(
                            *cspan,
                            "@serde(content = ...) must be nonempty".into(),
                        ));
                    }
                    if content == tag {
                        return Err(error(
                            *cspan,
                            "@serde(tag) and @serde(content) must differ".into(),
                        ));
                    }
                    tagging = EnumTagging::Adjacent {
                        tag: tag.clone(),
                        content: content.clone(),
                    };
                } else {
                    tagging = EnumTagging::Internal { tag: tag.clone() };
                }
            } else if let Some((_, cspan)) = &et.content {
                return Err(error(
                    *cspan,
                    "@serde(content = ...) requires @serde(tag = ...)".into(),
                ));
            }
        }

        let mut order = Vec::with_capacity(e.variants.len());
        let mut rename = BTreeMap::new();
        let mut ext_names = HashSet::new();

        for (v, _) in &e.variants {
            let short_name = v.text.rsplit("::").next().unwrap_or(&v.text);
            let va = e.serde_variants.get(&v.text);
            let ext = if let Some((r, rspan)) = va.and_then(|a| a.rename.as_ref()) {
                if r.is_empty() {
                    return Err(error(
                        *rspan,
                        "@serde(rename = ...) must be nonempty".into(),
                    ));
                }
                r.clone()
            } else if let Some(case) = rename_all {
                let r = case.apply(short_name);
                if r.is_empty() {
                    return Err(error(
                        v.span,
                        "@serde(rename_all) produced an empty variant name".into(),
                    ));
                }
                r
            } else {
                short_name.to_owned()
            };
            if !ext_names.insert(ext.clone()) {
                return Err(error(
                    v.span,
                    format!("duplicate serialized variant name {ext:?}"),
                ));
            }
            if ext != short_name {
                rename.insert(v.text.clone(), ext);
            }
            order.push(v.text.clone());

            // Validate internal tagging payload requirements.
            if let EnumTagging::Internal { tag } = &tagging {
                let payload = &self.variants[&v.text].1;
                match payload.as_slice() {
                    [] => {}
                    [Ty::Param(_)] => {}
                    [Ty::Map(k, _)] if **k == Ty::String => {}
                    [Ty::Named(rec, _)]
                        if self.records.contains_key(rec)
                            && !self.affine.contains(rec)
                            && !self.guarded(rec)
                            && !self.records[rec].contains_key("@inner") =>
                    {
                        for fmt in [FormatKind::Serde, FormatKind::Json] {
                            let mut rec_keys = HashSet::new();
                            let mut visiting = HashSet::new();
                            let mut maps = 0;
                            self.walk_flatten_keys(
                                rec,
                                v.span,
                                fmt,
                                &mut visiting,
                                &mut rec_keys,
                                &mut maps,
                            )?;
                            if rec_keys.contains(tag) {
                                return Err(error(
                                    v.span,
                                    format!(
                                        "internally tagged enum tag {tag:?} collides with field {tag:?} in variant '{short_name}'"
                                    ),
                                ));
                            }
                        }
                    }
                    _ => {
                        return Err(error(
                            v.span,
                            format!(
                                "internally tagged variant '{short_name}' must be a unit variant or wrap a single plain struct or Map[String, V]"
                            ),
                        ));
                    }
                }
            }
        }

        Ok(EnumWire::new(
            order,
            rename,
            tagging,
            unit_as_string,
            unknown,
        ))
    }
}

fn match_literal_default(fty: &Ty, lit: &Literal, span: Span) -> Fallible<Fallback> {
    match (fty, lit) {
        (Ty::Int, Literal::Int(_))
        | (Ty::F64, Literal::Float(_))
        | (Ty::Bool, Literal::Bool(_))
        | (Ty::Char, Literal::Char(_))
        | (Ty::String, Literal::String(_)) => Ok(Fallback::Lit(lit.clone())),
        _ => Err(Diagnostic::new(
            "SHK-T011",
            span,
            format!("@serde(default) literal does not match field type {fty}"),
        )),
    }
}

fn validate_json_default(span: Span, fty: &Ty, value: &JsonDefault) -> Fallible<Fallback> {
    match (fty, value) {
        (Ty::Option(_), _) => Err(Diagnostic::new(
            "SHK-T011",
            span,
            "an absent Option field is already None; remove the JSON default",
        )),
        (Ty::Array(_), JsonDefault::EmptyArray) => Ok(Fallback::Empty),
        (Ty::Int, JsonDefault::Value(lit @ Literal::Int(_)))
        | (Ty::F64, JsonDefault::Value(lit @ Literal::Float(_)))
        | (Ty::Bool, JsonDefault::Value(lit @ Literal::Bool(_)))
        | (Ty::Char, JsonDefault::Value(lit @ Literal::Char(_)))
        | (Ty::String, JsonDefault::Value(lit @ Literal::String(_))) => {
            Ok(Fallback::Lit(lit.clone()))
        }
        (ty, _) => Err(Diagnostic::new(
            "SHK-T011",
            span,
            format!("JSON default for {ty} must be a literal of that type, or [] for an Array"),
        )),
    }
}
