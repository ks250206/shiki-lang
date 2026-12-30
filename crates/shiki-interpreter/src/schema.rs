//! Reduce fully inferred types to closed data schemas, before execution.
use crate::{
    Checked, Ty,
    codec::{EnumTagging, EnumWire, Fallback, FormatKind, Shape, UnitSpec, UnknownFields, Wire},
    types::{Globals, SpanState},
};
#[cfg(not(target_family = "wasm"))]
use shiki_syntax::Literal;
use shiki_syntax::{
    Diagnostic, Dtype, Expr, ExprKind, Fallible, Name, Numeric, Span, TUPLE, Width,
};
use std::collections::{BTreeMap, BTreeSet, HashMap};

fn attach_unit(shape: &mut Shape, unit: UnitSpec) {
    match shape {
        Shape::Quantity { unit: slot, .. } => *slot = Some(unit),
        Shape::Maybe(inner) | Shape::Array(inner) => attach_unit(inner, unit),
        _ => {}
    }
}

const INVARIANT_DECODE: &str = "convert a plain record and use try_from to check its invariant";
const NEWTYPE_DECODE: &str = "decode the base value and call the newtype constructor";

/// The advice of a schema error at an encoding call (#250): the messages
/// of the schema itself are written for decoding.
pub(crate) fn encoding_message(message: &str) -> Option<String> {
    match message {
        NEWTYPE_DECODE => {
            Some("a newtype cannot be encoded directly; encode its base value with .value()".into())
        }
        _ => None,
    }
}

/// The record name of `std.time.Timestamp`, an instant in SQL (ADR 0102).
pub(crate) const TIMESTAMP: &str = "std::time::Timestamp";

fn count_flat_maps(fields: &BTreeMap<String, Shape>, wire: &Wire) -> usize {
    let mut total = 0;
    for f in &wire.flatten {
        match &fields[f] {
            Shape::Map(_) => total += 1,
            Shape::Record(_, inner_fields, inner_wire) => {
                total += count_flat_maps(inner_fields, inner_wire);
            }
            _ => {}
        }
    }
    total
}

/// What a data shape is built for, and what it found on the way.
#[derive(Default)]
pub(crate) struct Schema<'p> {
    /// The bounds in scope: a parameter bounded by `Codec` stands for the
    /// shape its witness names at run time (ADR 0204).
    pub params: &'p [(Name, Name)],
    /// Only encoded: a record with an invariant holds checked values.
    pub encode: bool,
    /// WIT boundary schema: permits WIT-specific shapes (`F32`, the
    /// fixed-width integers up to 64 bits, `Unit`, `Result[T, E]`, nested
    /// `Option[Option[T]]`).
    pub wit: bool,
    /// The nominal types being built, outermost first.
    building: Vec<String>,
    recursive: BTreeSet<String>,
    /// Recursive types, by descriptor: their references read these.
    pub named: BTreeMap<String, Shape>,
}

impl<'p> Schema<'p> {
    pub(crate) fn new(params: &'p [(Name, Name)], encode: bool) -> Self {
        Self {
            params,
            encode,
            ..Self::default()
        }
    }

    pub(crate) fn for_wit(params: &'p [(Name, Name)]) -> Self {
        Self {
            params,
            encode: false,
            wit: true,
            ..Self::default()
        }
    }
}

impl Globals<'_> {
    /// The place that names the data type, where the fields of its records
    /// must be visible. Two callers of [`Globals::codec`] do not know it
    /// (#1099):
    ///
    /// - [`Globals::implements`] decides a `Codec` bound for a type alone,
    ///   with a default span. [`Globals::implements_at`] supplies the place;
    ///   the frozen checker asks without one.
    /// - The shapes of witnessed conversions are built for types that the
    ///   callers of a generic function name, with the span of the conversion
    ///   inside it. This is the only use of an elaborated program with a
    ///   span; the witnesses are themselves rewrites.
    ///
    /// [`Checked::verify_codec_privacy`] checks what both leave out.
    fn demand_site(&self, span: Span) -> Option<Span> {
        if span != Span::default() && self.rewrites.is_empty() {
            return Some(span);
        }
        DEMAND.with_borrow(|d| d.as_ref().map(|d| d.site))
    }

    /// [`Globals::implements`] for a type named at `site`: every `Codec`
    /// bound it reaches, through whichever implementations it selects, also
    /// needs the fields to be visible there. `Err` only for such a field.
    fn implements_at(
        &self,
        ty: &Ty,
        bound: &str,
        available: &[(Name, Name)],
        site: Span,
    ) -> Fallible<bool> {
        let _restore = Restore(DEMAND.replace(Some(Demand { site, hidden: None })));
        let holds = self.implements(ty, bound, available);
        match DEMAND.take().and_then(|d| d.hidden) {
            Some(message) if !holds => Err(Diagnostic::new("SHK-T007", site, message)),
            _ => Ok(holds),
        }
    }

    pub(crate) fn codec(
        &self,
        ty: &Ty,
        csv: bool,
        span: Span,
        cx: &mut Schema<'_>,
    ) -> Fallible<Shape> {
        let shape = self.shape(ty, span, 0, &mut 2048, cx).inspect_err(|d| {
            if d.code == "SHK-N004" && span == Span::default() {
                DEMAND.with_borrow_mut(|demand| {
                    if let Some(demand) = demand {
                        demand.hidden = Some(format!(
                            "{ty} does not implement Codec here: {} (ADR 0204)",
                            d.message
                        ));
                    }
                });
            }
        })?;
        if csv && !shape.is_csv_table() {
            return Err(Diagnostic::new(
                "SHK-T011",
                span,
                "CSV expects Array[Row] with nonempty flat scalar, optional, Quantity, unit-string enum, or flattened struct fields",
            ));
        }
        Ok(shape)
    }

    fn shape(
        &self,
        ty: &Ty,
        span: Span,
        depth: usize,
        remaining: &mut usize,
        cx: &mut Schema<'_>,
    ) -> Fallible<Shape> {
        let error = |msg: &str| Diagnostic::new("SHK-T011", span, msg);
        if depth >= 24 || *remaining == 0 || !bounded(ty, &mut 2048) {
            return Err(error("recursive or excessively large data schema"));
        }
        *remaining -= 1;
        // A nominal type inside itself refers to its named shape (ADR 0205).
        let nominal = matches!(ty, Ty::Named(name, _)
            if name != TUPLE && !self.affine.contains(name)
                && (self.records.contains_key(name) || self.enums.contains_key(name)));
        if nominal {
            let key = crate::types::descriptor(ty).unwrap_or_else(|| ty.to_string());
            if cx.building.contains(&key) {
                cx.recursive.insert(key.clone());
                return Ok(Shape::Ref(crate::codec::ShapeRef::new(&key)));
            }
            cx.building.push(key.clone());
            let built = self.nominal_shape(ty, span, depth, remaining, cx);
            cx.building.pop();
            let built = built?;
            if cx.recursive.remove(&key) {
                cx.named.entry(key.clone()).or_insert(built);
                return Ok(Shape::Ref(crate::codec::ShapeRef::new(&key)));
            }
            return Ok(built);
        }
        self.nominal_shape(ty, span, depth, remaining, cx)
    }

    fn nominal_shape(
        &self,
        ty: &Ty,
        span: Span,
        depth: usize,
        remaining: &mut usize,
        cx: &mut Schema<'_>,
    ) -> Fallible<Shape> {
        let error = |msg: &str| Diagnostic::new("SHK-T011", span, msg);
        macro_rules! child {
            ($t:expr) => {
                self.shape($t, span, depth + 1, remaining, cx)
            };
        }
        Ok(match ty {
            Ty::Int => Shape::Int,
            Ty::Bool => Shape::Bool,
            Ty::F64 => Shape::Float,
            Ty::Narrow(shiki_syntax::Dtype::F32) if cx.wit => Shape::F32,
            // WIT has no 128-bit integers.
            Ty::Fixed(w) if cx.wit && !matches!(w, Width::I128 | Width::U128) => Shape::Fixed(*w),
            Ty::Char => Shape::Char,
            Ty::String => Shape::Text,
            Ty::Unit if cx.wit => Shape::Unit,
            Ty::Numeric(Numeric::Quantity(dim)) => Shape::Quantity {
                dim: *dim,
                unit: None,
            },
            Ty::Array(t) => Shape::Array(Box::new(child!(t)?)),
            Ty::Map(k, v) if **k == Ty::String => Shape::Map(Box::new(child!(v)?)),
            Ty::Map(k, _) => {
                return Err(Diagnostic::new(
                    "SHK-T011",
                    span,
                    format!("Map serialization requires String keys, found Map[{k}, _]"),
                ));
            }
            Ty::Option(t) if cx.wit || !matches!(**t, Ty::Option(_)) => {
                Shape::Maybe(Box::new(child!(t)?))
            }
            Ty::Option(_) => {
                return Err(error(
                    "Option[Option[T]] is supported only as a struct field, where a missing key is None and null is Some(None)",
                ));
            }
            Ty::Result(ok, err) if cx.wit => {
                Shape::Result(Box::new(child!(ok)?), Box::new(child!(err)?))
            }
            Ty::Param(p)
                if self.standard("Codec")
                    && cx
                        .params
                        .iter()
                        .any(|(q, b)| q.text == *p && b.text == "Codec") =>
            {
                Shape::Witnessed
            }
            Ty::EnumSet(e) => {
                let (name, tags) = self.check_unit_enum(e, "EnumSet", span)?;
                Shape::EnumSet(name.to_owned(), tags.to_vec())
            }
            Ty::EnumMap(e, v) => {
                let (name, tags) = self.check_unit_enum(e, "EnumMap", span)?;
                Shape::EnumMap(name.to_owned(), tags.to_vec(), Box::new(child!(v)?))
            }
            Ty::Named(name, args) if name == TUPLE => {
                Shape::Tuple(args.iter().map(|t| child!(t)).collect::<Fallible<_>>()?)
            }
            Ty::Named(name, _) if self.affine.contains(name) => {
                return Err(error("affine values cannot be serialized or decoded"));
            }
            // Decoding would have to choose an implementation (ADR 0080).
            Ty::Dyn(..) => {
                return Err(error(
                    "trait objects cannot be serialized or decoded; use a concrete type or an enum",
                ));
            }
            Ty::Named(name, _) if self.records.contains_key(name) => {
                // Encoding reads a checked value; decoding would bypass the
                // invariant (ADR 0205).
                if self.guarded(name) && !cx.encode {
                    return Err(error(INVARIANT_DECODE));
                }
                let mut wire = self.json_wire.get(name).cloned().unwrap_or_default();
                let mut fields = BTreeMap::new();
                let mut keys = self.records[name].keys().collect::<Vec<_>>();
                keys.sort();
                for key in keys {
                    if key.starts_with('@') {
                        return Err(error(NEWTYPE_DECODE));
                    }
                    let field = if let Some(span) = self.demand_site(span) {
                        self.field(
                            name,
                            &Name {
                                text: key.clone(),
                                span,
                                public: false,
                            },
                        )?
                    } else {
                        &self.records[name][key]
                    };
                    let concrete = self.specialize(ty, field);
                    // `Wit.call` takes no part in serialization (#671): every
                    // field has its declared type there, and no `@serde`
                    // attribute but a custom conversion has an effect.
                    // Resolve deferred generic `@serde(default)` trait descriptors now.
                    if !cx.wit
                        && let Some(Fallback::DefaultTrait(desc)) = wire.serde_default.get(key)
                        && desc.is_empty()
                    {
                        let implemented = match self.demand_site(span) {
                            // A bound query keeps its own place.
                            Some(site) if span != Span::default() => {
                                self.implements_at(&concrete, "Default", &[], site)?
                            }
                            _ => self.implements(&concrete, "Default", &[]),
                        };
                        if !self.standard("Default") || !implemented {
                            return Err(Diagnostic::new(
                                "SHK-T011",
                                span,
                                format!(
                                    "@serde(default) on field '{key}': {concrete} does not implement Default"
                                ),
                            ));
                        }
                        let Some(fb) = crate::types::default_fallback(&concrete) else {
                            return Err(Diagnostic::new(
                                "SHK-T011",
                                span,
                                format!(
                                    "@serde(default) on field '{key}': cannot build Default descriptor for {concrete}"
                                ),
                            ));
                        };
                        wire.serde_default.insert(key.clone(), fb);
                    }
                    // `Wit.call` moves every field and ignores the names and
                    // options of data formats, so it needs the real type.
                    if wire.skip.contains(key) && !cx.wit {
                        // Skipped fields never cross the wire; store a placeholder shape.
                        fields.insert(key.clone(), Shape::Bool);
                        continue;
                    }
                    if let Some(spec) = self.field_custom.get(&(name.clone(), key.clone())) {
                        // Preserve optional-key absence -> None semantics for Option[T]
                        // fields whose wire representation uses a custom converter.
                        if matches!(concrete, Ty::Option(_))
                            && !wire.serde_default.contains_key(key)
                        {
                            wire.serde_default.insert(key.clone(), Fallback::NoneVal);
                        }
                        let wire_shape = child!(&spec.wire_ty)?;
                        fields.insert(
                            key.clone(),
                            Shape::Custom {
                                wire: Box::new(wire_shape),
                                encode: spec.encode.clone(),
                                decode: spec.decode.clone(),
                                encode_result: spec.encode_result,
                                decode_result: spec.decode_result,
                            },
                        );
                        continue;
                    }
                    // `Option[Option[T]]` tells a missing key from `null`
                    // only as a field (ADR 0205).
                    let mut fshape = match &concrete {
                        Ty::Option(inner) if matches!(**inner, Ty::Option(_)) => {
                            wire.skip_if_none.insert(key.clone());
                            Shape::Maybe(Box::new(child!(inner)?))
                        }
                        _ => child!(&concrete)?,
                    };
                    if let Some(unit) = self.field_units.get(&(name.clone(), key.clone())) {
                        attach_unit(&mut fshape, unit.clone());
                    }
                    if !cx.wit
                        && wire.flatten.contains(key)
                        && !matches!(fshape, Shape::Record(..) | Shape::Map(_))
                    {
                        return Err(Diagnostic::new(
                            "SHK-T011",
                            span,
                            format!(
                                "@serde(flatten) on '{key}' requires a plain struct or Map[String, V], found {concrete}"
                            ),
                        ));
                    }
                    fields.insert(key.clone(), fshape);
                }
                if !cx.wit && !wire.flatten.is_empty() {
                    for fmt in [FormatKind::Serde, FormatKind::Json, FormatKind::Csv] {
                        let mut flat_keys = Vec::new();
                        crate::codec::collect_flat_keys(&fields, &wire, fmt, &mut flat_keys);
                        let mut seen = BTreeSet::new();
                        for k in flat_keys {
                            if !seen.insert(k.clone()) {
                                return Err(Diagnostic::new(
                                    "SHK-T011",
                                    span,
                                    format!("@serde(flatten) key collision on {k:?}"),
                                ));
                            }
                        }
                    }
                    if count_flat_maps(&fields, &wire) > 1 {
                        return Err(error(
                            "at most one @serde(flatten) Map field is allowed per struct",
                        ));
                    }
                }
                Shape::Record(name.clone(), fields, Box::new(wire))
            }
            Ty::Named(name, _) if self.enums.contains_key(name) => {
                let mut variants = BTreeMap::new();
                for tag in &self.enums[name] {
                    let mut fields = vec![];
                    for field in &self.variants[tag].1 {
                        fields.push(child!(&self.specialize(ty, field))?);
                    }
                    variants.insert(tag.clone(), fields);
                }
                let ewire = self.enum_wire.get(name).cloned().unwrap_or_else(|| {
                    EnumWire::new(
                        self.enums[name].clone(),
                        BTreeMap::new(),
                        EnumTagging::External,
                        false,
                        UnknownFields::Default,
                    )
                });
                if !cx.wit
                    && let EnumTagging::Internal { tag: tag_key } = &ewire.tagging
                {
                    for (vtag, vfields) in &variants {
                        match vfields.as_slice() {
                            [] | [Shape::Map(_)] => {}
                            [Shape::Record(_, rfields, rwire)] => {
                                for fmt in [FormatKind::Serde, FormatKind::Json] {
                                    let mut rkeys = Vec::new();
                                    crate::codec::collect_flat_keys(
                                        rfields, rwire, fmt, &mut rkeys,
                                    );
                                    if rkeys.iter().any(|k| k == tag_key) {
                                        return Err(Diagnostic::new(
                                            "SHK-T011",
                                            span,
                                            format!(
                                                "internally tagged enum tag {tag_key:?} collides with field in variant '{}'",
                                                crate::codec::short(vtag)
                                            ),
                                        ));
                                    }
                                }
                            }
                            _ => {
                                return Err(Diagnostic::new(
                                    "SHK-T011",
                                    span,
                                    format!(
                                        "internally tagged variant '{}' must be a unit variant or wrap a single plain struct or Map[String, V]",
                                        crate::codec::short(vtag)
                                    ),
                                ));
                            }
                        }
                    }
                }
                Shape::Variants(name.clone(), variants, Box::new(ewire))
            }
            Ty::Param(p) => {
                return Err(error(&format!(
                    "unsupported data type {p}; Json, Toml and Yaml convert a type parameter that has the bound {p}: Codec (ADR 0204)"
                )));
            }
            _ => {
                return Err(Diagnostic::new(
                    "SHK-T011",
                    span,
                    unsupported_data(&ty.to_string()),
                ));
            }
        })
    }
}

/// A bound query for a type named at `site`, and why a `Codec` bound it
/// reached fails there.
struct Demand {
    site: Span,
    hidden: Option<String>,
}

thread_local! {
    /// The query in progress. `Globals::implements` is part of the frozen
    /// seed (ADR 0310) and passes no place on to [`Globals::codec`].
    static DEMAND: std::cell::RefCell<Option<Demand>> = const { std::cell::RefCell::new(None) };
}

struct Restore(Option<Demand>);

impl Drop for Restore {
    fn drop(&mut self) {
        DEMAND.set(self.0.take());
    }
}

/// The witness descriptor that `e` evaluates to, where a witness `@T` of the
/// enclosing function stands for itself. `None` for any other expression.
fn witness_text(e: &Expr) -> Option<String> {
    match &e.kind {
        ExprKind::Lit(shiki_syntax::Literal::String(s)) => Some(s.as_str().to_owned()),
        ExprKind::Var(n) if n.text.starts_with('@') => Some(n.text.clone()),
        ExprKind::Binary(op, l, r) if op == "+" => Some(witness_text(l)? + &witness_text(r)?),
        _ => None,
    }
}

/// The bound whose hook a call of `@static` runs for a type that needs no
/// function of its own, such as a tuple. The other hooks (`@add`, a source
/// associated function) are only called through a parameter.
fn hook_bound(hook: &str) -> Option<&'static str> {
    match hook {
        "@default" => Some("Default"),
        "@parse" => Some("Parse"),
        _ => None,
    }
}

/// Demands for bounds in an elaborated program, each at the place that names
/// the type.
struct Demands<'c> {
    globals: &'c Globals<'c>,
    types: &'c HashMap<Span, Ty, SpanState>,
}

impl Demands<'_> {
    /// The type that a witness descriptor names, with `@T` as the parameter
    /// `T`: the inverse of [`crate::types::descriptor`].
    fn witnessed(&self, desc: &str) -> Ty {
        let (head, args) = crate::hooks::parse_descriptor(desc);
        let mut args: Vec<Ty> = args.iter().map(|a| self.witnessed(a)).collect();
        let boxed = |t: &mut Ty| Box::new(std::mem::replace(t, Ty::Unit));
        match (head, args.as_mut_slice()) {
            ("Int", []) => Ty::Int,
            ("F64", []) => Ty::F64,
            ("Bool", []) => Ty::Bool,
            ("Char", []) => Ty::Char,
            ("String", []) => Ty::String,
            ("Unit", []) => Ty::Unit,
            ("StrView", []) => Ty::StrView,
            ("Array", [t]) => Ty::Array(boxed(t)),
            ("Option", [t]) => Ty::Option(boxed(t)),
            ("Set", [t]) => Ty::Set(boxed(t)),
            ("Deque", [t]) => Ty::Deque(boxed(t)),
            ("BinaryHeap", [t]) => Ty::BinaryHeap(boxed(t)),
            ("Soa", [t]) => Ty::Soa(boxed(t)),
            ("Slice", [t]) => Ty::Slice(boxed(t)),
            ("EnumSet", [t]) => Ty::EnumSet(boxed(t)),
            ("Map", [k, v]) => Ty::Map(boxed(k), boxed(v)),
            ("EnumMap", [k, v]) => Ty::EnumMap(boxed(k), boxed(v)),
            ("Result", [t, e]) => Ty::Result(boxed(t), boxed(e)),
            (TUPLE, _) => Ty::Named(TUPLE.into(), args),
            (_, []) if let Some(w) = Width::named(head) => Ty::Fixed(w),
            (_, []) if let Some(d) = Dtype::named(head) => Ty::Narrow(d),
            (_, []) if let Ok(n) = head.parse() => Ty::Nat(n),
            _ if let Some(param) = head.strip_prefix('@')
                && !self.globals.records.contains_key(head)
                && !self.globals.enums.contains_key(head) =>
            {
                Ty::Param(param.into())
            }
            _ => Ty::Named(head.into(), args),
        }
    }

    /// `near` is the last source span around `e`: a function value becomes a
    /// closure over a call with an empty span.
    fn expr(&self, e: &Expr, params: &[(Name, Name)], near: Span) -> Fallible<()> {
        let e = self
            .globals
            .rewrites
            .get(&(std::ptr::from_ref(e) as usize))
            .unwrap_or(e);
        let source = |span: Span, near| if span.start < span.end { span } else { near };
        let near = source(e.span, near);
        // The checker proved each bound already, so only a field can fail.
        let demand = |ty: &Ty, bound: &str, site: Span| {
            (self.globals.implements_at(ty, bound, params, site)).map(|_| ())
        };
        match &e.kind {
            ExprKind::Call(callee, args) if callee.text == "@static" => {
                if let [witness, hook, ..] = args.as_slice()
                    && let Some(desc) = witness_text(witness)
                    && let Some(bound) = witness_text(hook).as_deref().and_then(hook_bound)
                {
                    demand(&self.witnessed(&desc), bound, source(callee.span, near))?;
                }
            }
            ExprKind::Call(callee, args) => {
                if let Some(sig) = self.globals.functions.get(&callee.text) {
                    for ((param, _), arg) in sig.function.params.iter().zip(args) {
                        let Some(p) = param.text.strip_prefix('@') else {
                            continue;
                        };
                        let Some(desc) = witness_text(arg) else {
                            continue;
                        };
                        let ty = self.witnessed(&desc);
                        for (_, bound) in sig.bounds.iter().filter(|(q, _)| q.text == p) {
                            demand(&ty, &bound.text, source(callee.span, near))?;
                        }
                    }
                }
            }
            // An update keeps the type arguments of its base, which met the
            // bounds of the record when it was built.
            ExprKind::Struct(n, _) | ExprKind::Validated(n, _) => {
                if let Some(bounds) = self.globals.record_bounds.get(&n.text)
                    && let Some(Ty::Named(name, args)) = self.types.get(&e.span)
                    && *name == n.text
                {
                    for (i, bound) in bounds {
                        if let Some(arg) = args.get(*i) {
                            demand(arg, bound, n.span)?;
                        }
                    }
                }
            }
            _ => {}
        }
        crate::check::expr_children(e)
            .into_iter()
            .try_for_each(|child| self.expr(child, params, near))
    }

    /// `@serde(default)` and `@serde(skip)` build the default of a field
    /// while decoding, without a call in the program. The declaration names
    /// its type; a type with parameters is settled at the conversion.
    fn field_default(&self, ty: &Ty, fallback: &Fallback, site: Span) -> Fallible<()> {
        match (fallback, ty) {
            (Fallback::DefaultTrait(desc), _) if !desc.is_empty() => {
                (self.globals.implements_at(ty, "Default", &[], site)).map(|_| ())
            }
            (Fallback::SomeVal(inner), Ty::Option(ty)) => self.field_default(ty, inner, site),
            _ => Ok(()),
        }
    }
}

impl Checked<'_> {
    /// A type argument with the bound `Codec` is converted by the function
    /// that takes it, so the code that names the type must see every field,
    /// as at a direct conversion (#1099). A composed argument such as
    /// `Page[T]` answers for `Page` alone: whoever names `T` answers for it.
    /// Other bounds count as well, because the implementation they select can
    /// have a `Codec` bound (`impl[T: Codec] Default for Wrap[T]`).
    pub(crate) fn verify_codec_privacy(&self) -> Fallible<()> {
        let globals = &self.globals;
        let program = self.program;
        let bounds = (program.functions.iter().map(|f| &f.bounds))
            .chain(program.structs.iter().map(|s| &s.bounds))
            .chain(program.impls.iter().map(|i| &i.bounds));
        if !globals.standard("Codec") || !bounds.flatten().any(|(_, b)| b.text == "Codec") {
            return Ok(());
        }
        let demands = Demands {
            globals,
            types: &self.types,
        };
        for s in &program.structs {
            let Some(wire) = globals.json_wire.get(&s.name.text) else {
                continue;
            };
            for (field, _) in &s.fields {
                if let Some(fallback) = wire.serde_default.get(&field.text) {
                    let ty = &globals.records[&s.name.text][&field.text];
                    demands.field_default(ty, fallback, field.span)?;
                }
            }
        }
        let functions = program.functions.iter().map(|f| (f, &[][..]));
        let defaults = (program.traits.iter())
            .flat_map(|t| &t.defaults)
            .map(|f| (f, &[][..]));
        let methods =
            (program.impls.iter()).flat_map(|i| i.methods.iter().map(|f| (f, i.bounds.as_slice())));
        for (f, outer) in functions.chain(defaults).chain(methods) {
            let params = [&f.bounds, outer].concat();
            for e in f.requires.iter().chain(&f.ensures).chain([&f.body]) {
                demands.expr(e, &params, e.span)?;
            }
        }
        Ok(())
    }
}

/// SHK-T011 for a type with no data representation. Fixed-width numbers get
/// a concrete replacement instead of the generic list.
fn unsupported_data(ty: &str) -> String {
    let fixed = [
        "I8", "I16", "I32", "I64", "U8", "U16", "U32", "U64", "F16", "BF16", "F32",
    ];
    if fixed.contains(&ty) {
        let (wide, convert) = if ty.starts_with('F') || ty == "BF16" {
            ("F64", "to_f64()")
        } else {
            ("Int", "to_int()")
        };
        format!(
            "unsupported data type {ty}; declare the field as {wide} and convert with {convert} (data formats store 64-bit Int and F64)"
        )
    } else {
        format!(
            "unsupported data type {ty}; use Int, F64, Bool, String, Char, Option, arrays, tuples, Map[String, V], structs or enums"
        )
    }
}

// Limit expansions such as Rec[T] containing Rec[(T,T)] even if the type
// argument itself does not become a serialized field.
fn bounded(ty: &Ty, budget: &mut usize) -> bool {
    if *budget == 0 {
        return false;
    }
    *budget -= 1;
    match ty {
        Ty::Named(_, args) => args.iter().all(|t| bounded(t, budget)),
        Ty::Option(t)
        | Ty::Array(t)
        | Ty::Sized(t, _)
        | Ty::Deque(t)
        | Ty::BinaryHeap(t)
        | Ty::Soa(t)
        | Ty::Slice(t)
        | Ty::Set(t)
        | Ty::EnumSet(t)
        | Ty::Iterator(t)
        | Ty::Shared(_, t) => bounded(t, budget),
        Ty::Map(a, b) | Ty::EnumMap(a, b) | Ty::Result(a, b) => {
            bounded(a, budget) && bounded(b, budget)
        }
        Ty::Function(args, r, _) => bounded(r, budget) && args.iter().all(|t| bounded(t, budget)),
        _ => true,
    }
}

impl Shape {
    pub(crate) fn tool_arguments(&self) -> bool {
        // Tool arguments are matched by field name, never by a JSON/serde alias.
        matches!(self, Self::Record(_, fields, wire)
            if wire.is_plain_json() && fields.len() <= 64 && fields.values().all(|t|
                matches!(t, Self::Int | Self::Float | Self::Text | Self::Char | Self::Bool)))
    }

    /// Plain tabular record check used by SQL (does not allow flattened structs,
    /// Quantity, custom adapters, or skipped columns).
    pub(crate) fn is_table(&self, blobs: bool) -> bool {
        let Self::Array(row) = self else {
            return false;
        };
        let Self::Record(_, fields, wire) = row.as_ref() else {
            return false;
        };
        wire.skip.is_empty()
            && wire.flatten.is_empty()
            && !fields.is_empty()
            && fields.values().all(|ty| {
                let t = if let Self::Maybe(t) = ty {
                    t.as_ref()
                } else {
                    ty
                };
                matches!(
                    t,
                    Self::Int | Self::Float | Self::Bool | Self::Text | Self::Char
                ) || blobs && matches!(t, Self::Array(item) if matches!(**item, Self::Int))
            })
    }

    /// `Db.query` rows (ADR 0102): `is_table` plus `time.Timestamp` fields.
    pub(crate) fn is_db_table(&self) -> bool {
        let Self::Array(row) = self else {
            return false;
        };
        let Self::Record(_, fields, wire) = row.as_ref() else {
            return false;
        };
        wire.skip.is_empty()
            && wire.flatten.is_empty()
            && !fields.is_empty()
            && fields.values().all(|ty| {
                let t = if let Self::Maybe(t) = ty {
                    t.as_ref()
                } else {
                    ty
                };
                matches!(
                    t,
                    Self::Int | Self::Float | Self::Bool | Self::Text | Self::Char
                ) || matches!(t, Self::Array(item) if matches!(**item, Self::Int))
                    || matches!(t, Self::Record(name, _, _) if name == TIMESTAMP)
            })
    }

    /// Collect every Shiki function name referenced by `@serde(default = fn)` or
    /// `@serde(with / serialize / deserialize)` inside this schema, so AOT
    /// lowering includes imported helper functions.
    #[cfg(not(target_family = "wasm"))]
    pub fn collect_functions(&self, out: &mut Vec<String>) {
        fn collect_fb(fb: &Fallback, out: &mut Vec<String>) {
            match fb {
                Fallback::Fn(name) => out.push(name.clone()),
                Fallback::SomeVal(inner) => collect_fb(inner, out),
                _ => {}
            }
        }
        match self {
            Self::Maybe(t) | Self::Array(t) | Self::Map(t) | Self::EnumMap(_, _, t) => {
                t.collect_functions(out)
            }
            Self::Tuple(ts) => ts.iter().for_each(|t| t.collect_functions(out)),
            Self::Custom {
                wire,
                encode,
                decode,
                ..
            } => {
                out.push(encode.clone());
                out.push(decode.clone());
                wire.collect_functions(out);
            }
            Self::Record(_, fields, wire) => {
                for fb in wire
                    .serde_default
                    .values()
                    .chain(wire.json_default.values())
                {
                    collect_fb(fb, out);
                }
                for f in fields.values() {
                    f.collect_functions(out);
                }
            }
            Self::Variants(_, variants, _) => {
                for fs in variants.values() {
                    fs.iter().for_each(|f| f.collect_functions(out));
                }
            }
            _ => {}
        }
    }

    // Only escaped string literals and generated constructors enter the
    // standalone Rust compilation unit.
    #[cfg(not(target_family = "wasm"))]
    pub fn source(&self) -> String {
        fn list(items: &[Shape]) -> String {
            format!(
                "vec![{}]",
                items
                    .iter()
                    .map(Shape::source)
                    .collect::<Vec<_>>()
                    .join(",")
            )
        }
        fn map<T>(xs: &BTreeMap<String, T>, emit: impl Fn(&T) -> String) -> String {
            let pairs = xs
                .iter()
                .map(|(k, v)| format!("({k:?}.into(),{})", emit(v)))
                .collect::<Vec<_>>();
            format!("std::collections::BTreeMap::from([{}])", pairs.join(","))
        }
        let body = match self {
            Self::Int => "Int".into(),
            Self::Float => "Float".into(),
            Self::Text => "Text".into(),
            Self::Char => "Char".into(),
            Self::Bool => "Bool".into(),
            Self::Maybe(t) => format!("Maybe(Box::new({}))", t.source()),
            Self::Array(t) => format!("Array(Box::new({}))", t.source()),
            Self::Map(t) => format!("Map(Box::new({}))", t.source()),
            Self::Tuple(ts) => format!("Tuple({})", list(ts)),
            Self::Quantity { dim, unit } => {
                let unit_src = match unit {
                    Some(u) => format!(
                        "Some(codec::UnitSpec{{scale:f64::from_bits({}),offset:f64::from_bits({}),symbol:{:?}.into()}})",
                        u.scale.to_bits(),
                        u.offset.to_bits(),
                        u.symbol
                    ),
                    None => "None".into(),
                };
                format!(
                    "Quantity{{dim:Dimension{{exponents:{:?},absolute:{},origin:None}},unit:{unit_src}}}",
                    dim.exponents, dim.absolute
                )
            }
            Self::Custom {
                wire,
                encode,
                decode,
                encode_result,
                decode_result,
            } => format!(
                "Custom{{wire:Box::new({}),encode:{encode:?}.into(),decode:{decode:?}.into(),encode_result:{encode_result},decode_result:{decode_result}}}",
                wire.source()
            ),
            Self::Record(n, fields, wire) => {
                format!(
                    "Record({n:?}.into(),{},Box::new({}))",
                    map(fields, Shape::source),
                    wire.source()
                )
            }
            Self::Variants(n, v, ewire) => format!(
                "Variants({n:?}.into(),{},Box::new({}))",
                map(v, |fields| list(fields)),
                ewire.source()
            ),
            Self::EnumSet(name, variants) => {
                let items = variants
                    .iter()
                    .map(|v| format!("{v:?}.into()"))
                    .collect::<Vec<_>>()
                    .join(",");
                format!("EnumSet({name:?}.into(),vec![{items}])")
            }
            Self::EnumMap(name, variants, value) => {
                let items = variants
                    .iter()
                    .map(|v| format!("{v:?}.into()"))
                    .collect::<Vec<_>>()
                    .join(",");
                format!(
                    "EnumMap({name:?}.into(),vec![{items}],Box::new({}))",
                    value.source()
                )
            }
            // The program defines `codec_ref` for its named shapes (ADR 0204).
            Self::Ref(r) => format!("Ref(codec_ref({:?}))", r.name),
            Self::F32 => "F32".into(),
            Self::Fixed(w) => format!("Fixed(shiki_syntax::Width::{w:?})"),
            Self::Unit => "Unit".into(),
            Self::Result(ok, err) => format!(
                "Result(Box::new({}),Box::new({}))",
                ok.source(),
                err.source()
            ),
            Self::Witnessed => unreachable!("a generic conversion site has no fixed shape"),
        };
        format!("codec::Shape::{body}")
    }
}

#[cfg(not(target_family = "wasm"))]
fn fallback_source(d: &Fallback) -> String {
    match d {
        Fallback::Empty => "codec::Fallback::Empty".into(),
        Fallback::NoneVal => "codec::Fallback::NoneVal".into(),
        Fallback::SomeVal(inner) => {
            format!(
                "codec::Fallback::SomeVal(Box::new({}))",
                fallback_source(inner)
            )
        }
        Fallback::DefaultTrait(desc) => format!("codec::Fallback::DefaultTrait({desc:?}.into())"),
        Fallback::Fn(name) => format!("codec::Fallback::Fn({name:?}.into())"),
        Fallback::Lit(lit) => format!(
            "codec::Fallback::Lit(Literal::{})",
            match lit {
                Literal::Int(i) => format!("Int({i})"),
                Literal::Float(x) => format!("Float(f64::from_bits({}))", x.to_bits()),
                Literal::Bool(b) => format!("Bool({b})"),
                Literal::Char(c) => format!("Char({c:?})"),
                Literal::String(s) => format!("String({s:?}.into())"),
                _ => unreachable!("checked serde/JSON default"),
            }
        ),
    }
}

#[cfg(not(target_family = "wasm"))]
fn unknown_source(u: UnknownFields) -> &'static str {
    match u {
        UnknownFields::Default => "codec::UnknownFields::Default",
        UnknownFields::Deny => "codec::UnknownFields::Deny",
        UnknownFields::Allow => "codec::UnknownFields::Allow",
    }
}

impl Wire {
    #[cfg(not(target_family = "wasm"))]
    fn source(&self) -> String {
        if *self == Self::default() {
            return "codec::Wire::default()".into();
        }
        let vec_str = |xs: &[String]| {
            format!(
                "vec![{}]",
                xs.iter()
                    .map(|f| format!("{f:?}.into()"))
                    .collect::<Vec<_>>()
                    .join(",")
            )
        };
        let str_map = |xs: &BTreeMap<String, String>| {
            format!(
                "std::collections::BTreeMap::from([{}])",
                xs.iter()
                    .map(|(f, k)| format!("({f:?}.into(),{k:?}.into())"))
                    .collect::<Vec<_>>()
                    .join(",")
            )
        };
        let fb_map = |xs: &BTreeMap<String, Fallback>| {
            format!(
                "std::collections::BTreeMap::from([{}])",
                xs.iter()
                    .map(|(f, d)| format!("({f:?}.into(),{})", fallback_source(d)))
                    .collect::<Vec<_>>()
                    .join(",")
            )
        };
        let str_set = |xs: &BTreeSet<String>| {
            format!(
                "std::collections::BTreeSet::from([{}])",
                xs.iter()
                    .map(|f| format!("{f:?}.into()"))
                    .collect::<Vec<_>>()
                    .join(",")
            )
        };
        format!(
            "codec::Wire::new({},{},{},{},{},{},{},{},{},{},{})",
            vec_str(&self.order),
            str_map(&self.serde_rename),
            str_map(&self.json_rename),
            str_map(&self.csv_rename),
            fb_map(&self.serde_default),
            fb_map(&self.json_default),
            str_set(&self.skip),
            str_set(&self.skip_if_none),
            str_set(&self.flatten),
            unknown_source(self.unknown),
            self.has_serde
        )
    }
}

impl EnumWire {
    #[cfg(not(target_family = "wasm"))]
    fn source(&self) -> String {
        let order = self
            .order
            .iter()
            .map(|f| format!("{f:?}.into()"))
            .collect::<Vec<_>>()
            .join(",");
        let rename = self
            .rename
            .iter()
            .map(|(f, k)| format!("({f:?}.into(),{k:?}.into())"))
            .collect::<Vec<_>>()
            .join(",");
        let tagging = match &self.tagging {
            EnumTagging::External => "codec::EnumTagging::External".into(),
            EnumTagging::Internal { tag } => {
                format!("codec::EnumTagging::Internal{{tag:{tag:?}.into()}}")
            }
            EnumTagging::Adjacent { tag, content } => format!(
                "codec::EnumTagging::Adjacent{{tag:{tag:?}.into(),content:{content:?}.into()}}"
            ),
            EnumTagging::Untagged => "codec::EnumTagging::Untagged".into(),
        };
        format!(
            "codec::EnumWire::new(vec![{order}],std::collections::BTreeMap::from([{rename}]),{tagging},{},{})",
            self.unit_as_string,
            unknown_source(self.unknown)
        )
    }
}

/// The members of a named type in declaration order.
pub enum Boundary {
    Record(Vec<(String, Ty)>),
    Enum(Vec<(String, Vec<Ty>)>),
}

impl crate::Checked<'_> {
    /// One level of a record or enum, with its type arguments substituted.
    /// Unlike the methods below this has no size limit. The caller walks a
    /// finite WIT type next to it and stops where that one ends.
    pub fn boundary(&self, ty: &Ty) -> Option<Boundary> {
        let Ty::Named(name, args) = ty else {
            return None;
        };
        if let Some(decl) = self.program.structs.iter().find(|d| &d.name.text == name) {
            let types = self.globals.records.get(name)?;
            if decl.generics.len() != args.len() {
                return None;
            }
            let field = |(f, _): &(shiki_syntax::Name, _)| {
                let field = self.globals.specialize(ty, types.get(&f.text)?);
                Some((f.text.clone(), field))
            };
            return decl
                .fields
                .iter()
                .map(field)
                .collect::<Option<_>>()
                .map(Boundary::Record);
        }
        let decl = self.program.enums.iter().find(|d| &d.name.text == name)?;
        if decl.generics.len() != args.len() {
            return None;
        }
        let case = |tag: &String| {
            let fields = &self.globals.variants.get(tag)?.1;
            let fields = fields.iter().map(|f| self.globals.specialize(ty, f));
            Some((tag.clone(), fields.collect()))
        };
        let tags = self.globals.enums.get(name)?;
        tags.iter()
            .map(case)
            .collect::<Option<_>>()
            .map(Boundary::Enum)
    }

    /// Concrete constructor payloads for the verifier. As with the data
    /// codecs, bound even phantom type arguments before specialization.
    pub fn enum_variants(&self, ty: &Ty) -> Option<Vec<(String, Vec<Ty>)>> {
        let Ty::Named(name, args) = ty else {
            return None;
        };
        let decl = self.program.enums.iter().find(|d| &d.name.text == name)?;
        if self.globals.affine.contains(name)
            || decl.generics.len() != args.len()
            || !bounded(ty, &mut 2048)
        {
            return None;
        }
        let mut remaining = 2048;
        let mut variants = vec![];
        for tag in self.globals.enums.get(name)? {
            let mut fields = vec![];
            for field in &self.globals.variants.get(tag)?.1 {
                let concrete = self.globals.specialize(ty, field);
                if !bounded(&concrete, &mut remaining) {
                    return None;
                }
                fields.push(concrete);
            }
            variants.push((tag.clone(), fields));
        }
        Some(variants)
    }

    /// Plain record components in declaration order. Invariant-bearing
    /// records need a separate encoding for their constructor checks.
    pub fn record_fields(&self, ty: &Ty) -> Option<Vec<(String, Ty)>> {
        let (fields, checked) = self.binding_record(ty)?;
        (!checked && fields.iter().all(|(name, _)| !name.starts_with('@'))).then_some(fields)
    }

    /// Declaration-order fields and whether incoming values must pass
    /// through the compiler-generated predicate constructor. The verifier
    /// and data codecs intentionally continue to exclude guarded records.
    pub fn binding_record(&self, ty: &Ty) -> Option<(Vec<(String, Ty)>, bool)> {
        let Ty::Named(name, args) = ty else {
            return None;
        };
        let decl = self.program.structs.iter().find(|d| &d.name.text == name)?;
        if self.globals.affine.contains(name)
            || decl.generics.len() != args.len()
            || !bounded(ty, &mut 2048)
        {
            return None;
        }
        let mut remaining = 2048;
        let mut fields = vec![];
        for (field, _) in &decl.fields {
            let ty = self
                .globals
                .specialize(ty, self.globals.records.get(name)?.get(&field.text)?);
            if !bounded(&ty, &mut remaining) {
                return None;
            }
            fields.push((field.text.clone(), ty));
        }
        let checked = self.globals.has_invariant_ctor(name);
        Some((fields, checked))
    }

    /// Whether `ty` is a struct declaring any non-public named field.
    /// Newtypes use a single synthetic `@inner` field and follow their own
    /// type visibility instead (#423).
    pub fn record_has_private_fields(&self, ty: &Ty) -> bool {
        let Ty::Named(name, _) = ty else {
            return false;
        };
        self.program
            .structs
            .iter()
            .find(|d| &d.name.text == name)
            .is_some_and(|decl| {
                decl.fields
                    .iter()
                    .any(|(f, _)| !f.public && f.text != "@inner")
            })
    }
}

/// A JavaScript string literal.
#[cfg(not(target_family = "wasm"))]
fn js_text(text: &str) -> String {
    serde_json::to_string(text).expect("a string serializes")
}

#[cfg(not(target_family = "wasm"))]
fn js_list<T>(items: impl IntoIterator<Item = T>, emit: impl FnMut(T) -> String) -> String {
    format!(
        "[{}]",
        items.into_iter().map(emit).collect::<Vec<_>>().join(",")
    )
}

#[cfg(not(target_family = "wasm"))]
fn js_unknown(u: UnknownFields) -> &'static str {
    match u {
        UnknownFields::Default => "\"default\"",
        UnknownFields::Deny => "\"deny\"",
        UnknownFields::Allow => "\"allow\"",
    }
}

#[cfg(not(target_family = "wasm"))]
fn js_fallback(d: &Fallback, function: &mut dyn FnMut(&str) -> String) -> String {
    match d {
        Fallback::Empty => "{empty:1}".into(),
        Fallback::NoneVal => "{none:1}".into(),
        Fallback::SomeVal(inner) => format!("{{some:{}}}", js_fallback(inner, function)),
        Fallback::DefaultTrait(desc) => format!("{{trait:{}}}", js_text(desc)),
        Fallback::Fn(name) => format!("{{fn:{}}}", function(name)),
        Fallback::Lit(lit) => format!(
            "{{lit:{}}}",
            match lit {
                Literal::Int(i) => format!("{i}n"),
                Literal::Float(x) if x.is_nan() => "NaN".into(),
                Literal::Float(x) if x.is_infinite() => {
                    if *x > 0.0 { "Infinity" } else { "-Infinity" }.into()
                }
                Literal::Float(x) => format!("{x:?}"),
                Literal::Bool(b) => b.to_string(),
                Literal::Char(c) => js_text(&c.to_string()),
                Literal::String(s) => js_text(s),
                _ => unreachable!("checked serde/JSON default"),
            }
        ),
    }
}

impl Shape {
    /// The shape as a JavaScript literal for the codecs of the JavaScript
    /// backend (ADR 0172). Each wire key and default is resolved here, so
    /// the runtime reads them as the interpreter's `Wire` would.
    /// `function` names a Shiki function in the emitted module.
    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn javascript(&self, function: &mut dyn FnMut(&str) -> String) -> String {
        match self {
            // The module registers its named shapes (ADR 0204).
            Self::Ref(r) => format!("{{k:\"ref\",name:{}}}", js_text(&r.name)),
            Self::Witnessed => unreachable!("a generic conversion site has no fixed shape"),
            Self::Int => "\"Int\"".into(),
            Self::Float => "\"Float\"".into(),
            Self::Bool => "\"Bool\"".into(),
            Self::Char => "\"Char\"".into(),
            Self::Text => "\"Text\"".into(),
            Self::Maybe(t) => format!("{{k:\"maybe\",t:{}}}", t.javascript(function)),
            Self::Array(t) => format!("{{k:\"array\",t:{}}}", t.javascript(function)),
            Self::Map(t) => format!("{{k:\"map\",t:{}}}", t.javascript(function)),
            Self::Tuple(ts) => format!(
                "{{k:\"tuple\",ts:{}}}",
                js_list(ts, |t| t.javascript(&mut *function))
            ),
            Self::Quantity { dim, unit } => format!(
                "{{k:\"quantity\",unit:{},symbol:{},dim:{},fixed:{}}}",
                js_text(&dim.to_string()),
                js_text(&dim.canonical_symbol()),
                js_list(
                    dim.exponents.iter().chain([&i16::from(dim.absolute)]),
                    |e| e.to_string()
                ),
                match unit {
                    Some(u) => format!("[{:?},{:?}]", u.scale, u.offset),
                    None => "null".into(),
                }
            ),
            Self::Custom {
                wire,
                encode,
                decode,
                encode_result,
                decode_result,
            } => format!(
                "{{k:\"custom\",t:{},encode:{},decode:{},encodeResult:{encode_result},decodeResult:{decode_result}}}",
                wire.javascript(function),
                function(encode),
                function(decode)
            ),
            Self::Record(name, fields, wire) => {
                let pairs = |m: &BTreeMap<String, String>| {
                    js_list(m, |(f, k)| format!("[{},{}]", js_text(f), js_text(k)))
                };
                let set = |s: &BTreeSet<String>| js_list(s, |f| js_text(f));
                let mut json = wire.serde_rename.clone();
                json.extend(wire.json_rename.clone());
                let mut csv = wire.serde_rename.clone();
                csv.extend(wire.csv_rename.clone());
                let mut defaults = wire.serde_default.clone();
                defaults.extend(wire.json_default.clone());
                let mut fallbacks = |m: &BTreeMap<String, Fallback>| {
                    js_list(m, |(f, d)| {
                        format!("[{},{}]", js_text(f), js_fallback(d, &mut *function))
                    })
                };
                let json_default = fallbacks(&defaults);
                let serde_default = fallbacks(&wire.serde_default);
                format!(
                    "{{k:\"record\",name:{},fields:{},order:{},json:{},serde:{},csv:{},jsonDefault:{json_default},serdeDefault:{serde_default},skip:{},skipIfNone:{},flatten:{},unknown:{}}}",
                    js_text(name),
                    js_list(fields, |(f, t)| format!(
                        "[{},{}]",
                        js_text(f),
                        t.javascript(&mut *function)
                    )),
                    js_list(&wire.order, |f| js_text(f)),
                    pairs(&json),
                    pairs(&wire.serde_rename),
                    pairs(&csv),
                    set(&wire.skip),
                    set(&wire.skip_if_none),
                    set(&wire.flatten),
                    js_unknown(wire.unknown)
                )
            }
            Self::Variants(name, tags, ewire) => {
                let tagging = match &ewire.tagging {
                    EnumTagging::External => "\"external\"".into(),
                    EnumTagging::Untagged => "\"untagged\"".into(),
                    EnumTagging::Internal { tag } => format!("{{internal:{}}}", js_text(tag)),
                    EnumTagging::Adjacent { tag, content } => {
                        format!("{{adjacent:[{},{}]}}", js_text(tag), js_text(content))
                    }
                };
                format!(
                    "{{k:\"variants\",name:{},short:{},tags:{},order:{},tagging:{tagging},unitAsString:{},unknown:{}}}",
                    js_text(name),
                    js_text(crate::codec::short(name)),
                    js_list(tags, |(tag, fields)| format!(
                        "[{},{},{}]",
                        js_text(tag),
                        js_text(ewire.key(tag)),
                        js_list(fields, |t| t.javascript(&mut *function))
                    )),
                    js_list(&ewire.order, |t| js_text(t)),
                    ewire.unit_as_string,
                    js_unknown(ewire.unknown)
                )
            }
            Self::EnumSet(name, variants) => format!(
                "{{k:\"enumSet\",name:{},variants:{},keys:{}}}",
                js_text(name),
                js_list(variants, |v| js_text(v)),
                js_list(variants, |v| js_text(crate::codec::short(v)))
            ),
            Self::EnumMap(name, variants, value) => format!(
                "{{k:\"enumMap\",name:{},variants:{},keys:{},t:{}}}",
                js_text(name),
                js_list(variants, |v| js_text(v)),
                js_list(variants, |v| js_text(crate::codec::short(v))),
                value.javascript(function)
            ),
            Self::F32 | Self::Fixed(_) | Self::Unit | Self::Result(..) => {
                unreachable!("WIT-only shape in JavaScript codec")
            }
        }
    }
}

impl crate::Checked<'_> {
    /// The data shape of the `Json.*` or `Csv.*` call at `span` as a
    /// JavaScript literal (see [`Shape::javascript`]).
    #[cfg(not(target_family = "wasm"))]
    pub fn codec_javascript(
        &self,
        span: Span,
        function: &mut dyn FnMut(&str) -> String,
    ) -> Option<String> {
        Some(self.globals.codecs.get(&span)?.javascript(function))
    }

    /// Whether the conversion at `span` reads its shape from a witness
    /// (ADR 0204).
    pub fn codec_witnessed(&self, span: Span) -> bool {
        matches!(self.globals.codecs.get(&span), Some(Shape::Witnessed))
    }

    /// The named data shapes as JavaScript literals, by name.
    #[cfg(not(target_family = "wasm"))]
    pub fn codec_named_javascript(
        &self,
        function: &mut dyn FnMut(&str) -> String,
    ) -> Vec<(String, String)> {
        let mut named: Vec<_> = self.globals.codec_named.iter().collect();
        named.sort_by(|a, b| a.0.cmp(b.0));
        named
            .into_iter()
            .map(|(name, r)| (name.clone(), r.get().javascript(&mut *function)))
            .collect()
    }

    /// The named data shapes as Rust constructors, by name, with the
    /// functions they call.
    #[cfg(not(target_family = "wasm"))]
    pub fn codec_named_source(&self, functions: &mut Vec<String>) -> Vec<(String, String)> {
        let mut named: Vec<_> = self.globals.codec_named.iter().collect();
        named.sort_by(|a, b| a.0.cmp(b.0));
        named
            .into_iter()
            .map(|(name, r)| {
                r.get().collect_functions(functions);
                (name.clone(), r.get().source())
            })
            .collect()
    }

    /// Weak references to every named codec cell, for leak tests (#261).
    #[doc(hidden)]
    pub fn codec_named_weak(
        &self,
    ) -> Vec<std::sync::Weak<std::sync::OnceLock<crate::codec::Shape>>> {
        self.globals
            .codec_named
            .values()
            .map(crate::codec::ShapeRef::weak)
            .collect()
    }
}
