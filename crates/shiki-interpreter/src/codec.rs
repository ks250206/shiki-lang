//! Shared by the interpreter and standalone targets. Read directly into a
//! checked shape, never through a dynamically typed intermediate object.
use crate::value::{Key, Value as V};
use shiki_syntax::{
    Diagnostic, Dimension, Fallible, Literal as L, Numeric, Span, TUPLE, parse_unit_str,
};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;
use std::sync::Arc;

/// Input and output bytes and decoded values of one JSON or CSV conversion
/// (ADR 0221; `standard/serde.rs` reads `std.serde.Value` with the same).
pub(crate) const MAX_BYTES: usize = 16 << 20;
pub(crate) const MAX_VALUES: usize = 1 << 20;
// Ignored values have no schema to bound their nesting (ADR 0078).
const MAX_IGNORED_DEPTH: usize = 64;
type Data<T> = Result<T, String>;

/// Execution hook for `@serde(default)`, `@serde(default = fn)`, and `@serde(with / serialize / deserialize)`.
pub trait CodecVm {
    type Error: From<Diagnostic>;
    fn invoke(&mut self, name: &str, args: Vec<V>, span: Span) -> Result<V, Self::Error>;
    fn default_value(&mut self, desc: &str, span: Span) -> Result<V, Self::Error>;
}

impl<M: crate::operations::Operations> CodecVm for M {
    type Error = M::Error;
    fn invoke(&mut self, name: &str, args: Vec<V>, span: Span) -> Result<V, Self::Error> {
        self.apply(&V::NamedFn(name.to_owned()), args, span)
    }
    fn default_value(&mut self, desc: &str, span: Span) -> Result<V, Self::Error> {
        crate::hooks::static_call(
            self,
            vec![
                V::Lit(L::String(desc.to_owned().into())),
                V::Lit(L::String("@default".into())),
            ],
            span,
        )
    }
}

/// Host-side stub when no Shiki VM is active (e.g. RPC/AI structured codecs).
#[cfg(not(target_family = "wasm"))]
pub(crate) struct NoVm;

#[cfg(not(target_family = "wasm"))]
impl CodecVm for NoVm {
    type Error = Diagnostic;
    fn invoke(&mut self, name: &str, _args: Vec<V>, span: Span) -> Result<V, Self::Error> {
        Err(Diagnostic::new(
            "SHK-R008",
            span,
            format!("cannot invoke custom serde function '{name}' without a Shiki VM"),
        ))
    }
    fn default_value(&mut self, desc: &str, span: Span) -> Result<V, Self::Error> {
        builtin_default(desc, span).ok_or_else(|| {
            Diagnostic::new(
                "SHK-R008",
                span,
                format!("cannot evaluate Default for '{desc}' without a Shiki VM"),
            )
        })
    }
}

#[cfg(not(target_family = "wasm"))]
fn builtin_default(desc: &str, span: Span) -> Option<V> {
    let head = desc.split('[').next().unwrap_or(desc);
    Some(match head {
        "Int" => V::Lit(L::Int(0)),
        "F64" => V::Lit(L::Float(0.0)),
        "Bool" => V::Lit(L::Bool(false)),
        "Char" => V::Lit(L::Char('\0')),
        "String" => V::Lit(L::String(String::new().into())),
        "Unit" => V::Lit(L::Unit),
        "Array" => V::array(vec![], span).ok()?,
        "Option" => V::variant("None", vec![], span).ok()?,
        "Map" => V::Map(Arc::new(crate::value::ValueMap::new()), 1),
        "Set" => V::Set(Default::default()),
        _ => return None,
    })
}

/// Distinguishes codec data errors (returned as `Result::Err`) from runtime traps.
pub(crate) enum CodecErr<E> {
    Data(String),
    Trap(E),
}

impl<E> From<String> for CodecErr<E> {
    fn from(msg: String) -> Self {
        Self::Data(msg)
    }
}

impl<E> From<&str> for CodecErr<E> {
    fn from(msg: &str) -> Self {
        Self::Data(msg.to_owned())
    }
}

type Run<T, E> = Result<T, CodecErr<E>>;
type CsvBuildErr<E> = Result<(Option<String>, String), E>;

/// Fixed target unit for `@serde(unit = "...")` on a `Quantity` field (ADR 0112).
#[derive(Clone, Debug, PartialEq)]
pub struct UnitSpec {
    pub scale: f64,
    pub offset: f64,
    pub symbol: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FormatKind {
    Json,
    Serde,
    Csv,
}

/// A borrowed or upgraded guard to a resolved [`Shape`].
pub enum ShapeGuard<'a> {
    Borrowed(&'a Shape),
    Owned(Arc<std::sync::OnceLock<Shape>>),
}

impl std::ops::Deref for ShapeGuard<'_> {
    type Target = Shape;
    fn deref(&self) -> &Shape {
        match self {
            Self::Borrowed(s) => s,
            Self::Owned(arc) => arc.get().expect("checked codec reference"),
        }
    }
}

enum CellRef {
    Strong(Arc<std::sync::OnceLock<Shape>>),
    Weak(std::sync::Weak<std::sync::OnceLock<Shape>>),
}

impl Clone for CellRef {
    fn clone(&self) -> Self {
        match self {
            Self::Strong(a) => Self::Strong(Arc::clone(a)),
            Self::Weak(w) => Self::Weak(std::sync::Weak::clone(w)),
        }
    }
}

/// A named data shape shared by its references: a recursive type
/// (`Expr` inside `Expr`) or the concrete type a generic `T: Codec`
/// conversion resolves at run time (ADR 0204). The checker fills every
/// cell once; a standalone target builds it on first use.
///
/// Root entries in `Globals.codec_named` hold a strong reference while
/// edges inside `Shape::Ref` hold a weak reference (#261), so recursive
/// shapes never form an `Arc` cycle and drop cleanly with `Checked`.
pub struct ShapeRef {
    pub name: String,
    cell: CellRef,
    build: Option<fn() -> Shape>,
}

impl ShapeRef {
    pub(crate) fn new(name: &str) -> Self {
        Self {
            name: name.to_owned(),
            cell: CellRef::Strong(Arc::default()),
            build: None,
        }
    }

    pub(crate) fn strong(name: &str, cell: Arc<std::sync::OnceLock<Shape>>) -> Self {
        Self {
            name: name.to_owned(),
            cell: CellRef::Strong(cell),
            build: None,
        }
    }

    /// A reference that builds its shape on first use from a generated
    /// constructor (standalone targets).
    #[allow(dead_code)]
    pub fn lazy(name: &str, cell: Arc<std::sync::OnceLock<Shape>>, build: fn() -> Shape) -> Self {
        Self {
            name: name.to_owned(),
            cell: CellRef::Strong(cell),
            build: Some(build),
        }
    }

    pub(crate) fn share_weak(&mut self, cell: &Arc<std::sync::OnceLock<Shape>>) {
        self.cell = CellRef::Weak(Arc::downgrade(cell));
    }

    pub(crate) fn weak(&self) -> std::sync::Weak<std::sync::OnceLock<Shape>> {
        match &self.cell {
            CellRef::Strong(a) => Arc::downgrade(a),
            CellRef::Weak(w) => std::sync::Weak::clone(w),
        }
    }

    pub fn get(&self) -> ShapeGuard<'_> {
        match &self.cell {
            CellRef::Strong(cell) => {
                let shape = cell.get_or_init(|| match self.build {
                    Some(build) => build(),
                    None => unreachable!("checked codec reference {}", self.name),
                });
                ShapeGuard::Borrowed(shape)
            }
            CellRef::Weak(weak) => {
                let arc = weak
                    .upgrade()
                    .unwrap_or_else(|| unreachable!("dropped codec table for {}", self.name));
                ShapeGuard::Owned(arc)
            }
        }
    }
}

impl Clone for ShapeRef {
    fn clone(&self) -> Self {
        Self {
            name: self.name.clone(),
            cell: self.cell.clone(),
            build: self.build,
        }
    }
}

impl std::fmt::Debug for ShapeRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Ref({})", self.name)
    }
}

pub enum Shape {
    Int,
    Float,
    F32,
    /// `U8` to `U64` and `I8` to `I32`, only at a WIT boundary.
    Fixed(shiki_syntax::Width),
    Bool,
    Char,
    Text,
    Unit,
    Maybe(Box<Self>),
    Result(Box<Self>, Box<Self>),
    Array(Box<Self>),
    Map(Box<Self>),
    Tuple(Vec<Self>),
    Quantity {
        dim: Dimension,
        unit: Option<UnitSpec>,
    },
    Custom {
        wire: Box<Self>,
        encode: String,
        decode: String,
        encode_result: bool,
        decode_result: bool,
    },
    Record(String, BTreeMap<String, Self>, Box<Wire>),
    Variants(String, BTreeMap<String, Vec<Self>>, Box<EnumWire>),
    EnumSet(String, Vec<String>),
    EnumMap(String, Vec<String>, Box<Self>),
    /// The shape of a named type, by reference (ADR 0204).
    Ref(ShapeRef),
    /// A conversion inside a generic function: the shape of the type that
    /// the descriptor in the call's last argument names (ADR 0204). Also
    /// the shape of a `T: Codec` parameter while the checker validates a
    /// generic conversion.
    Witnessed,
}

/// How deep recursive values may nest in a document (ADR 0205): each
/// level follows one reference, so untrusted input cannot exhaust the stack.
pub(crate) const MAX_RECURSION: usize = 128;

thread_local! {
    static RECURSION: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// One level of a recursive value, released when dropped.
pub(crate) struct Nested(bool);

impl Drop for Nested {
    fn drop(&mut self) {
        if self.0 {
            RECURSION.with(|d| d.set(d.get() - 1));
        }
    }
}

impl Shape {
    /// The shape itself, following references.
    pub(crate) fn resolved(&self) -> ShapeGuard<'_> {
        let Self::Ref(r) = self else {
            return ShapeGuard::Borrowed(self);
        };
        let mut guard = r.get();
        while let Self::Ref(next) = &*guard {
            let next_guard = match &next.cell {
                CellRef::Strong(cell) => {
                    let _ = cell.get_or_init(|| match next.build {
                        Some(build) => build(),
                        None => unreachable!("checked codec reference {}", next.name),
                    });
                    ShapeGuard::Owned(Arc::clone(cell))
                }
                CellRef::Weak(weak) => {
                    let arc = weak
                        .upgrade()
                        .unwrap_or_else(|| unreachable!("dropped codec table for {}", next.name));
                    ShapeGuard::Owned(arc)
                }
            };
            guard = next_guard;
        }
        guard
    }

    /// The shape to convert a value with, counting the nesting of
    /// recursive values.
    pub(crate) fn enter(&self) -> Data<(ShapeGuard<'_>, Nested)> {
        if !matches!(self, Self::Ref(_)) {
            return Ok((ShapeGuard::Borrowed(self), Nested(false)));
        }
        let depth = RECURSION.with(|d| {
            d.set(d.get() + 1);
            d.get()
        });
        let guard = Nested(true);
        if depth > MAX_RECURSION {
            return Err(format!(
                "recursive values nest deeper than {MAX_RECURSION} levels"
            ));
        }
        Ok((self.resolved(), guard))
    }
}

/// A default source used when a key/column is absent or skipped (ADR 0078, ADR 0112).
#[derive(Clone, Debug, PartialEq)]
pub enum Fallback {
    Lit(L),
    Empty,
    NoneVal,
    SomeVal(Box<Fallback>),
    /// `@serde(default)` calling the field type's `Default` trait.
    DefaultTrait(String),
    /// `@serde(default = fn_name)` calling a pure 0-arg Shiki function.
    Fn(String),
}

impl Fallback {
    pub(crate) fn eval<M: CodecVm>(&self, vm: &mut M, span: Span) -> Run<V, M::Error> {
        match self {
            Self::Lit(lit) => Ok(V::Lit(lit.clone())),
            Self::Empty => checked(V::array(vec![], span)).map_err(CodecErr::Data),
            Self::NoneVal => variant("None", vec![]).map_err(CodecErr::Data),
            Self::SomeVal(inner) => {
                let v = inner.eval(vm, span)?;
                variant("Some", vec![v]).map_err(CodecErr::Data)
            }
            Self::DefaultTrait(desc) => vm.default_value(desc, span).map_err(CodecErr::Trap),
            Self::Fn(name) => vm.invoke(name, vec![], span).map_err(CodecErr::Trap),
        }
    }
}

/// Unknown-field handling policy on a struct or enum (ADR 0112).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum UnknownFields {
    /// Strict in `Json.decode` / `Toml.decode` / `Yaml.decode` / `Csv.decode`;
    /// lenient in `Json.decode_lenient` and `Csv.decode_options(..., ignore_unknown: true)`.
    #[default]
    Default,
    /// `@serde(deny_unknown_fields)`: strict everywhere.
    Deny,
    /// `@serde(allow_unknown_fields)`: lenient everywhere.
    Allow,
}

/// Unified wire form of one record declaration (ADR 0078, ADR 0112).
/// Host records have no declaration, so they keep lexical order and their field names.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Wire {
    /// Field names in declaration order; empty means lexical order.
    pub order: Vec<String>,
    /// Format-agnostic `@serde` external keys (from `rename` / `rename_all`), keyed by local field name.
    pub serde_rename: BTreeMap<String, String>,
    /// JSON-specific `@json(rename = ...)` overrides, keyed by local field name.
    pub json_rename: BTreeMap<String, String>,
    /// CSV-specific `@csv(...)` overrides, keyed by local field name.
    pub csv_rename: BTreeMap<String, String>,
    /// Format-agnostic `@serde` defaults (including implicit Default for skipped fields).
    pub serde_default: BTreeMap<String, Fallback>,
    /// JSON-specific `@json(default = ...)` overrides.
    pub json_default: BTreeMap<String, Fallback>,
    /// Fields annotated with `@serde(skip)`.
    pub skip: BTreeSet<String>,
    /// Fields annotated with `@serde(skip_if_none)`.
    pub skip_if_none: BTreeSet<String>,
    /// Fields annotated with `@serde(flatten)`.
    pub flatten: BTreeSet<String>,
    /// Unknown-field policy from `@serde(allow_unknown_fields / deny_unknown_fields)`.
    pub unknown: UnknownFields,
    /// Whether this struct or any of its fields carries a `@serde(...)` attribute.
    pub has_serde: bool,
    json_lookup: BTreeMap<String, String>,
    serde_lookup: BTreeMap<String, String>,
    csv_lookup: BTreeMap<String, String>,
    /// Field names pre-sorted by effective JSON wire key (when renames exist and no flatten/skip).
    lexical_order: Vec<String>,
}

impl Wire {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        order: Vec<String>,
        serde_rename: BTreeMap<String, String>,
        json_rename: BTreeMap<String, String>,
        csv_rename: BTreeMap<String, String>,
        serde_default: BTreeMap<String, Fallback>,
        json_default: BTreeMap<String, Fallback>,
        skip: BTreeSet<String>,
        skip_if_none: BTreeSet<String>,
        flatten: BTreeSet<String>,
        unknown: UnknownFields,
        has_serde: bool,
    ) -> Self {
        let mut json_lookup = BTreeMap::new();
        let mut serde_lookup = BTreeMap::new();
        let mut csv_lookup = BTreeMap::new();
        for f in &order {
            if skip.contains(f) || flatten.contains(f) {
                continue;
            }
            if let Some(k) = json_rename.get(f).or_else(|| serde_rename.get(f)) {
                json_lookup.insert(k.clone(), f.clone());
            }
            if let Some(k) = serde_rename.get(f) {
                serde_lookup.insert(k.clone(), f.clone());
            }
            if let Some(k) = csv_rename.get(f).or_else(|| serde_rename.get(f)) {
                csv_lookup.insert(k.clone(), f.clone());
            }
        }
        let lexical_order = if (!json_rename.is_empty() || !serde_rename.is_empty())
            && skip.is_empty()
            && skip_if_none.is_empty()
            && flatten.is_empty()
        {
            let mut sorted = order.clone();
            sorted.sort_by(|a, b| {
                let ka = json_rename
                    .get(a)
                    .or_else(|| serde_rename.get(a))
                    .map_or(a.as_str(), String::as_str);
                let kb = json_rename
                    .get(b)
                    .or_else(|| serde_rename.get(b))
                    .map_or(b.as_str(), String::as_str);
                ka.cmp(kb)
            });
            sorted
        } else {
            vec![]
        };
        Self {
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
            json_lookup,
            serde_lookup,
            csv_lookup,
            lexical_order,
        }
    }

    pub fn is_plain_json(&self) -> bool {
        self.serde_rename.is_empty()
            && self.json_rename.is_empty()
            && self.serde_default.is_empty()
            && self.json_default.is_empty()
            && self.skip.is_empty()
            && self.skip_if_none.is_empty()
            && self.flatten.is_empty()
            && self.unknown == UnknownFields::Default
    }

    /// Effective JSON external key for `field` (used by JSON codecs and JSON Schema).
    pub fn key<'s>(&'s self, field: &'s str) -> &'s str {
        self.key_for(field, FormatKind::Json)
    }

    pub(crate) fn key_for<'s>(&'s self, field: &'s str, format: FormatKind) -> &'s str {
        match format {
            FormatKind::Json => self
                .json_rename
                .get(field)
                .or_else(|| self.serde_rename.get(field))
                .map_or(field, String::as_str),
            FormatKind::Csv => self
                .csv_rename
                .get(field)
                .or_else(|| self.serde_rename.get(field))
                .map_or(field, String::as_str),
            FormatKind::Serde => self.serde_rename.get(field).map_or(field, String::as_str),
        }
    }

    pub(crate) fn default_for(&self, field: &str, format: FormatKind) -> Option<&Fallback> {
        match format {
            FormatKind::Json => self
                .json_default
                .get(field)
                .or_else(|| self.serde_default.get(field)),
            FormatKind::Serde | FormatKind::Csv => self.serde_default.get(field),
        }
    }

    pub(crate) fn allows_unknown(&self, caller_lenient: bool) -> bool {
        match self.unknown {
            UnknownFields::Allow => true,
            UnknownFields::Deny => false,
            UnknownFields::Default => caller_lenient,
        }
    }

    /// Look up a direct (non-skipped, non-flattened) field by external key.
    pub(crate) fn field_for<'s>(
        &self,
        key: &str,
        fields: &'s BTreeMap<String, Shape>,
        format: FormatKind,
    ) -> Option<(&'s String, &'s Shape)> {
        let lookup = match format {
            FormatKind::Json => &self.json_lookup,
            FormatKind::Serde => &self.serde_lookup,
            FormatKind::Csv => &self.csv_lookup,
        };
        if let Some(name) = lookup.get(key) {
            return fields.get_key_value(name);
        }
        if self.skip.contains(key) || self.flatten.contains(key) {
            return None;
        }
        let has_rename = match format {
            FormatKind::Json => {
                self.json_rename.contains_key(key) || self.serde_rename.contains_key(key)
            }
            FormatKind::Serde => self.serde_rename.contains_key(key),
            FormatKind::Csv => {
                self.csv_rename.contains_key(key) || self.serde_rename.contains_key(key)
            }
        };
        if has_rename {
            None
        } else {
            fields.get_key_value(key)
        }
    }

    pub(crate) fn declared_order<'s>(
        &'s self,
        fields: &'s BTreeMap<String, Shape>,
    ) -> Vec<&'s str> {
        if self.order.len() == fields.len() {
            self.order.iter().map(String::as_str).collect()
        } else {
            fields.keys().map(String::as_str).collect()
        }
    }

    fn declared(&self, fields: &BTreeMap<String, Shape>, declared: bool) -> bool {
        declared && self.order.len() == fields.len()
    }

    fn simple_fast_path(&self) -> bool {
        self.skip.is_empty() && self.skip_if_none.is_empty() && self.flatten.is_empty()
    }

    fn lexical(&self, fields: &BTreeMap<String, Shape>, declared: bool) -> bool {
        self.json_rename.is_empty()
            && self.serde_rename.is_empty()
            && !self.declared(fields, declared)
    }

    fn keys<'s>(&'s self, fields: &'s BTreeMap<String, Shape>, declared: bool) -> Vec<&'s str> {
        if self.declared(fields, declared) {
            return self.order.iter().map(String::as_str).collect();
        }
        let mut keys = fields.keys().map(String::as_str).collect::<Vec<_>>();
        if !self.json_rename.is_empty() || !self.serde_rename.is_empty() {
            keys.sort_by_key(|f| self.key(f));
        }
        keys
    }
}

/// Tagging representation for `@serde(...)` on an `enum` (ADR 0112).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum EnumTagging {
    /// Default Edition 2026 format: `{"Variant": [...]}` (or `"Variant"` if `unit_as_string`).
    #[default]
    External,
    /// `@serde(tag = "type")`: `{"type": "Variant", ...fields}`.
    Internal { tag: String },
    /// `@serde(tag = "type", content = "value")`: `{"type": "Variant", "value": ...}`.
    Adjacent { tag: String, content: String },
    /// `@serde(untagged)`: payload directly, tried in declaration order.
    Untagged,
}

/// Unified wire form of one enum declaration (ADR 0112).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EnumWire {
    /// Full internal variant tag names in declaration order.
    pub order: Vec<String>,
    /// External variant names keyed by full internal tag name (only when != short(tag)).
    pub rename: BTreeMap<String, String>,
    pub tagging: EnumTagging,
    pub unit_as_string: bool,
    pub unknown: UnknownFields,
}

impl EnumWire {
    pub fn new(
        order: Vec<String>,
        rename: BTreeMap<String, String>,
        tagging: EnumTagging,
        unit_as_string: bool,
        unknown: UnknownFields,
    ) -> Self {
        Self {
            order,
            rename,
            tagging,
            unit_as_string,
            unknown,
        }
    }

    pub fn key<'s>(&'s self, tag: &'s str) -> &'s str {
        self.rename
            .get(tag)
            .map_or_else(|| short(tag), String::as_str)
    }

    pub(crate) fn allows_unknown(&self, caller_lenient: bool) -> bool {
        match self.unknown {
            UnknownFields::Allow => true,
            UnknownFields::Deny => false,
            UnknownFields::Default => caller_lenient,
        }
    }
}

fn unknown(kind: &str, key: &str) -> String {
    let preview = key.chars().take(64).collect::<String>();
    format!("unknown {kind} {preview:?}")
}
/// A type or variant name without its module prefix; a variant scoped to
/// its enum (`Enum@Tag`, #183) shows only its tag.
pub(crate) fn short(name: &str) -> &str {
    shiki_syntax::variant_name(name)
}
fn string(s: String) -> V {
    V::Lit(L::String(s.into()))
}
pub(crate) fn value_map(entries: Vec<(Key, V)>, span: Span) -> Data<V> {
    let map: crate::value::ValueMap = entries.into_iter().collect();
    let depth = checked(V::depth(map.raw_values(), span))?;
    Ok(V::Map(Arc::new(map), depth))
}

fn checked<T>(value: Fallible<T>) -> Data<T> {
    value.map_err(|d| d.message)
}
fn variant(name: &str, fields: Vec<V>) -> Data<V> {
    checked(V::variant(name, fields, Span::default()))
}

pub(crate) fn quantity_value(dim: Dimension, si: f64) -> Data<V> {
    if !si.is_finite() {
        return Err("expected finite quantity value".into());
    }
    Ok(V::Data(Arc::new(crate::science::Data {
        spec: Numeric::Quantity(dim),
        values: crate::science::storage(vec![si]),
        nodes: None,
    })))
}

pub(crate) fn quantity_si(value: &V) -> Data<f64> {
    match value {
        V::Data(d) => {
            if d.nodes.is_some() {
                crate::autodiff::unsupported();
            }
            let si = d.values[0];
            if !si.is_finite() {
                return Err("expected finite quantity value".into());
            }
            Ok(si)
        }
        _ => Err("expected Quantity value".into()),
    }
}

pub(crate) fn parse_quantity_text(text: &str, expected: Dimension, decimal: char) -> Data<V> {
    let trimmed = text.trim();
    let Some(split) = trimmed.find(char::is_whitespace) else {
        return Err("expected quantity as '<number> <unit>'".into());
    };
    let num_str = trimmed[..split].trim();
    let unit_str = trimmed[split..].trim();
    if num_str.is_empty() || unit_str.is_empty() {
        return Err("expected quantity as '<number> <unit>'".into());
    }
    let raw = if decimal == ',' {
        if num_str.contains('.') {
            return Err("expected decimal comma".into());
        }
        num_str
            .replace(',', ".")
            .parse::<f64>()
            .ok()
            .filter(|n| n.is_finite())
            .ok_or_else(|| "expected finite F64".to_string())?
    } else {
        num_str
            .parse::<f64>()
            .ok()
            .filter(|n| n.is_finite())
            .ok_or_else(|| "expected finite F64".to_string())?
    };
    let parsed = parse_unit_str(unit_str)?;
    if parsed.dim != expected {
        return Err(format!(
            "unit dimension mismatch: expected {expected}, got {}",
            parsed.dim
        ));
    }
    let si = raw * parsed.scale + parsed.offset;
    quantity_value(expected, si)
}

pub(crate) fn custom_encode<M: CodecVm>(
    vm: &mut M,
    encode: &str,
    encode_result: bool,
    value: &V,
    span: Span,
) -> Run<V, M::Error> {
    let out = vm
        .invoke(encode, vec![value.clone()], span)
        .map_err(CodecErr::Trap)?;
    if !encode_result {
        return Ok(out);
    }
    match out {
        V::Variant(tag, fields, _) if tag == "Ok" => Ok(fields[0].clone()),
        V::Variant(tag, fields, _) if tag == "Err" => match &fields[0] {
            V::Lit(L::String(msg)) => Err(CodecErr::Data(msg.as_str().to_owned())),
            _ => Err(CodecErr::Data("custom serialize failed".into())),
        },
        _ => unreachable!("checked Result from custom serialize"),
    }
}

pub(crate) fn custom_decode<M: CodecVm>(
    vm: &mut M,
    decode: &str,
    decode_result: bool,
    wire_value: V,
    span: Span,
) -> Run<V, M::Error> {
    let out = vm
        .invoke(decode, vec![wire_value], span)
        .map_err(CodecErr::Trap)?;
    if !decode_result {
        return Ok(out);
    }
    match out {
        V::Variant(tag, fields, _) if tag == "Ok" => Ok(fields[0].clone()),
        V::Variant(tag, fields, _) if tag == "Err" => match &fields[0] {
            V::Lit(L::String(msg)) => Err(CodecErr::Data(msg.as_str().to_owned())),
            _ => Err(CodecErr::Data("custom deserialize failed".into())),
        },
        _ => unreachable!("checked Result from custom deserialize"),
    }
}

fn is_none_value(v: &V) -> bool {
    matches!(v, V::Variant(tag, fields, _) if tag == "None" && fields.is_empty())
}

impl Shape {
    pub fn run_args<M: CodecVm>(
        &self,
        vm: &mut M,
        name: &str,
        args: &[V],
        span: Span,
    ) -> Result<V, M::Error> {
        let result: Run<V, M::Error> = match name {
            "Json.encode" | "Json.encode_declared" | "Json.encode_pretty" => {
                let mut output = String::with_capacity(256);
                self.write(
                    vm,
                    &args[0],
                    &mut output,
                    name == "Json.encode_declared",
                    span,
                )
                .and_then(|()| {
                    if name == "Json.encode_pretty" {
                        output = pretty_json(&output)?;
                    }
                    Ok(string(output))
                })
            }
            "Json.decode" | "Json.decode_lenient" => match Reader::input(&args[0]) {
                Ok(mut r) => {
                    r.lenient = name == "Json.decode_lenient";
                    r.document(vm, self, span)
                }
                Err(e) => Err(CodecErr::Data(e)),
            },
            _ => self.csv_run(vm, name, args, span),
        };
        match result {
            Ok(value) => Ok(V::wrap("Ok", value, span)?),
            Err(CodecErr::Data(e)) => Ok(V::wrap("Err", string(e), span)?),
            Err(CodecErr::Trap(err)) => Err(err),
        }
    }

    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn host_json(&self, text: &str, require_all: bool) -> Data<V> {
        let mut vm = NoVm;
        let mut reader = Reader {
            rest: text,
            remaining: MAX_VALUES,
            require_all,
            lenient: false,
        };
        match reader.document(&mut vm, self, Span::default()) {
            Ok(v) => Ok(v),
            Err(CodecErr::Data(e)) => Err(e),
            Err(CodecErr::Trap(d)) => Err(d.message),
        }
    }

    fn scalar(&self, text: &str) -> Data<V> {
        let lit = match self {
            Self::Text => L::String(text.into()),
            Self::Char => {
                let mut chars = text.chars();
                let c = chars.next().ok_or("expected one character")?;
                if chars.next().is_some() {
                    return Err("expected one character".into());
                }
                L::Char(c)
            }
            Self::Int => L::Int(text.parse().map_err(|_| "expected signed 64-bit integer")?),
            Self::Float => L::Float(
                text.parse::<f64>()
                    .ok()
                    .filter(|n| n.is_finite())
                    .ok_or("expected finite F64")?,
            ),
            Self::Bool => L::Bool(text.parse().map_err(|_| "expected true or false")?),
            _ => unreachable!(),
        };
        Ok(V::Lit(lit))
    }
}

struct Reader<'a> {
    rest: &'a str,
    remaining: usize,
    require_all: bool,
    lenient: bool,
}

impl<'a> Reader<'a> {
    fn input(input: &'a V) -> Data<Self> {
        let V::Lit(L::String(text)) = input else {
            unreachable!("checked text input")
        };
        if text.len() > MAX_BYTES {
            return Err("input exceeds 16 MiB".into());
        }
        Ok(Self {
            rest: text,
            remaining: MAX_VALUES,
            require_all: false,
            lenient: false,
        })
    }

    fn count(&mut self) -> Data<()> {
        self.remaining = self.remaining.checked_sub(1).ok_or("too many values")?;
        Ok(())
    }
    fn eat(&mut self, token: char) -> bool {
        if let Some(rest) = self.rest.strip_prefix(token) {
            self.rest = rest;
            true
        } else {
            false
        }
    }
    fn next(&mut self) -> Data<char> {
        let c = self.rest.chars().next().ok_or("unexpected end of input")?;
        self.rest = &self.rest[c.len_utf8()..];
        Ok(c)
    }
    fn space(&mut self) {
        let bytes = self.rest.as_bytes();
        let mut i = 0;
        while i < bytes.len() && matches!(bytes[i], b' ' | b'\n' | b'\r' | b'\t') {
            i += 1;
        }
        self.rest = &self.rest[i..];
    }
    fn expect(&mut self, token: char) -> Data<()> {
        self.space();
        self.eat(token)
            .then_some(())
            .ok_or_else(|| format!("expected '{token}'"))
    }
    fn hex(&mut self) -> Data<u32> {
        let mut n = 0;
        for _ in 0..4 {
            n = n * 16 + self.next()?.to_digit(16).ok_or("invalid unicode escape")?;
        }
        Ok(n)
    }
    fn quoted_cow(&mut self) -> Data<Cow<'a, str>> {
        self.expect('"')?;
        let bytes = self.rest.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            let b = bytes[i];
            if b == b'"' {
                let slice = &self.rest[..i];
                self.rest = &self.rest[i + 1..];
                return Ok(Cow::Borrowed(slice));
            }
            if b == b'\\' {
                let mut s = String::with_capacity(i + 16);
                s.push_str(&self.rest[..i]);
                self.rest = &self.rest[i..];
                loop {
                    let rem = self.rest.as_bytes();
                    let mut j = 0;
                    while j < rem.len() && rem[j] != b'"' && rem[j] != b'\\' && rem[j] >= 0x20 {
                        j += 1;
                    }
                    if j > 0 {
                        s.push_str(&self.rest[..j]);
                        self.rest = &self.rest[j..];
                    }
                    let c = match self.next()? {
                        '"' => return Ok(Cow::Owned(s)),
                        '\\' => match self.next()? {
                            c @ ('"' | '\\' | '/') => c,
                            'b' => '\x08',
                            'f' => '\x0c',
                            'n' => '\n',
                            'r' => '\r',
                            't' => '\t',
                            'u' => {
                                let mut n = self.hex()?;
                                if (0xd800..=0xdbff).contains(&n) {
                                    if !self.eat('\\') || !self.eat('u') {
                                        return Err("missing low surrogate".into());
                                    }
                                    let low = self.hex()?;
                                    if !(0xdc00..=0xdfff).contains(&low) {
                                        return Err("invalid low surrogate".into());
                                    }
                                    n = 0x10000 + (n - 0xd800) * 1024 + (low - 0xdc00);
                                }
                                char::from_u32(n).ok_or("invalid unicode scalar")?
                            }
                            _ => return Err("invalid string escape".into()),
                        },
                        '\0'..='\x1f' => return Err("unescaped control character".into()),
                        c => c,
                    };
                    s.push(c);
                }
            }
            if b < 0x20 {
                self.rest = &self.rest[i + 1..];
                return Err("unescaped control character".into());
            }
            i += 1;
        }
        self.rest = "";
        Err("unexpected end of input".into())
    }
    fn digits(&mut self) -> Data<()> {
        let bytes = self.rest.as_bytes();
        let mut i = 0;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        if i == 0 {
            return Err("expected decimal digits".into());
        }
        self.rest = &self.rest[i..];
        Ok(())
    }
    fn number(&mut self) -> Data<&'a str> {
        let start = self.rest;
        self.eat('-');
        if !self.eat('0') {
            self.digits()?;
        }
        if self.eat('.') {
            self.digits()?;
        }
        if self.eat('e') || self.eat('E') {
            if !self.eat('-') {
                self.eat('+');
            }
            self.digits()?;
        }
        Ok(&start[..start.len() - self.rest.len()])
    }

    // Validate and discard one value under an unknown key. Every nested
    // value counts against the budget; nesting is bounded explicitly.
    fn skip(&mut self) -> Data<()> {
        let mut closers = Vec::new();
        loop {
            self.count()?;
            self.space();
            let open = match self.rest.as_bytes().first() {
                Some(b'{') => Some('}'),
                Some(b'[') => Some(']'),
                Some(b'"') => {
                    self.quoted_cow()?;
                    None
                }
                Some(b'-' | b'0'..=b'9') => {
                    self.number()?;
                    None
                }
                _ => {
                    if !["true", "false", "null"].iter().any(|w| self.eat_word(w)) {
                        return Err("expected JSON value".into());
                    }
                    None
                }
            };
            if let Some(closer) = open {
                if closers.len() == MAX_IGNORED_DEPTH {
                    return Err("ignored value nests too deeply".into());
                }
                self.rest = &self.rest[1..];
                self.space();
                if !self.eat(closer) {
                    closers.push(closer);
                    if closer == '}' {
                        self.quoted_cow()?;
                        self.expect(':')?;
                    }
                    continue;
                }
            }
            loop {
                let Some(&closer) = closers.last() else {
                    return Ok(());
                };
                self.space();
                if self.eat(closer) {
                    closers.pop();
                    continue;
                }
                self.expect(',')?;
                if closer == '}' {
                    self.quoted_cow()?;
                    self.expect(':')?;
                }
                break;
            }
        }
    }

    /// Scan a JSON object into unique `(key, raw_value_slice)` pairs without building an AST.
    fn scan_object(&mut self) -> Data<Vec<(String, &'a str)>> {
        self.expect('{')?;
        self.space();
        let mut entries = Vec::new();
        let mut seen = BTreeSet::new();
        if !self.eat('}') {
            loop {
                let key = self.quoted_cow()?.into_owned();
                if !seen.insert(key.clone()) {
                    return Err(format!("duplicate field {key}"));
                }
                self.expect(':')?;
                self.space();
                let start = self.rest;
                self.skip().map_err(|e| format!("{key}: {e}"))?;
                let slice = &start[..start.len() - self.rest.len()];
                entries.push((key, slice));
                self.space();
                if self.eat('}') {
                    break;
                }
                self.expect(',')?;
            }
        }
        Ok(entries)
    }

    fn decode_slice<M: CodecVm>(
        &mut self,
        vm: &mut M,
        slice: &'a str,
        shape: &Shape,
        span: Span,
    ) -> Run<V, M::Error> {
        let mut sub = Reader {
            rest: slice,
            remaining: self.remaining,
            require_all: self.require_all,
            lenient: self.lenient,
        };
        let res = sub.json(vm, shape, span);
        self.remaining = sub.remaining;
        let val = res?;
        sub.space();
        if !sub.rest.is_empty() {
            return Err(CodecErr::Data("trailing data".into()));
        }
        Ok(val)
    }

    fn eat_word(&mut self, word: &str) -> bool {
        if let Some(rest) = self.rest.strip_prefix(word) {
            self.rest = rest;
            true
        } else {
            false
        }
    }

    fn json_fields<M: CodecVm>(
        &mut self,
        vm: &mut M,
        fields: &[Shape],
        span: Span,
    ) -> Run<Vec<V>, M::Error> {
        self.expect('[')?;
        let mut values = vec![];
        for (i, field) in fields.iter().enumerate() {
            if i > 0 {
                self.expect(',')?;
            }
            values.push(self.json(vm, field, span)?);
        }
        self.expect(']')?;
        Ok(values)
    }

    fn document<M: CodecVm>(&mut self, vm: &mut M, shape: &Shape, span: Span) -> Run<V, M::Error> {
        let len = self.rest.len();
        match self.json(vm, shape, span) {
            Ok(v) => {
                self.space();
                if self.rest.is_empty() {
                    Ok(v)
                } else {
                    Err(CodecErr::Data(format!(
                        "JSON byte {}: trailing data",
                        len - self.rest.len()
                    )))
                }
            }
            Err(CodecErr::Data(e)) => Err(CodecErr::Data(format!(
                "JSON byte {}: {e}",
                len - self.rest.len()
            ))),
            Err(CodecErr::Trap(t)) => Err(CodecErr::Trap(t)),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn decode_record_entries<M: CodecVm>(
        &mut self,
        vm: &mut M,
        name: &str,
        fields: &BTreeMap<String, Shape>,
        wire: &Wire,
        entries: Vec<(String, &'a str)>,
        caller_lenient: bool,
        span: Span,
    ) -> Run<V, M::Error> {
        // Build routing tables for flattened struct fields.
        let mut values: BTreeMap<String, V> = BTreeMap::new();
        let mut flat_buckets: BTreeMap<String, Vec<(String, &'a str)>> = BTreeMap::new();
        let mut flat_map_field: Option<(String, &Shape)> = None;
        let mut flat_struct_key_owner: BTreeMap<String, String> = BTreeMap::new();
        let mut flat_catchall_struct: Option<String> = None;

        for field_name in &wire.flatten {
            match &fields[field_name] {
                Shape::Record(_, inner_fields, inner_wire) => {
                    flat_buckets.insert(field_name.clone(), Vec::new());
                    let mut inner_keys = Vec::new();
                    let has_map = collect_flat_keys(
                        inner_fields,
                        inner_wire,
                        FormatKind::Json,
                        &mut inner_keys,
                    );
                    for k in inner_keys {
                        flat_struct_key_owner.insert(k, field_name.clone());
                    }
                    if has_map {
                        flat_catchall_struct = Some(field_name.clone());
                    }
                }
                Shape::Map(val_shape) => {
                    flat_map_field = Some((field_name.clone(), val_shape.as_ref()));
                }
                _ => unreachable!("checked flatten field"),
            }
        }

        let mut flat_map_entries: Vec<(Key, V)> = Vec::new();
        let allow_unknown = wire.allows_unknown(caller_lenient);

        for (key, slice) in entries {
            if let Some((field, shape)) = wire.field_for(&key, fields, FormatKind::Json) {
                if values.contains_key(field) {
                    return Err(CodecErr::Data(format!("duplicate field {key}")));
                }
                let v = self
                    .decode_slice(vm, slice, shape, span)
                    .map_err(|e| prefix_err(e, &key))?;
                values.insert(field.clone(), v);
            } else if let Some(owner) = flat_struct_key_owner.get(&key) {
                flat_buckets.get_mut(owner).unwrap().push((key, slice));
            } else if let Some((_, val_shape)) = flat_map_field {
                let v = self
                    .decode_slice(vm, slice, val_shape, span)
                    .map_err(|e| prefix_err(e, &key))?;
                flat_map_entries.push((Key::String(key.into()), v));
            } else if let Some(ref owner) = flat_catchall_struct {
                flat_buckets.get_mut(owner).unwrap().push((key, slice));
            } else if allow_unknown {
                // Already validated by `scan_object`.
            } else {
                return Err(CodecErr::Data(unknown("field", &key)));
            }
        }

        // Populate flattened struct fields.
        for (field_name, bucket) in flat_buckets {
            let Shape::Record(inner_name, inner_fields, inner_wire) = &fields[&field_name] else {
                unreachable!()
            };
            let v = self.decode_record_entries(
                vm,
                inner_name,
                inner_fields,
                inner_wire,
                bucket,
                allow_unknown,
                span,
            )?;
            values.insert(field_name, v);
        }

        // Populate flattened map field.
        if let Some((field_name, _)) = flat_map_field {
            values.insert(field_name, value_map(flat_map_entries, span)?);
        }

        // Fill remaining (missing or skipped) fields.
        if values.len() < fields.len() {
            for (field, shape) in fields {
                if values.contains_key(field) {
                    continue;
                }
                let value = match wire.default_for(field, FormatKind::Json) {
                    Some(fallback) if !self.require_all || wire.skip.contains(field) => {
                        fallback.eval(vm, span)?
                    }
                    _ if self.require_all || !matches!(shape, Shape::Maybe(_)) => {
                        return Err(CodecErr::Data(format!("missing field {}", wire.key(field))));
                    }
                    _ => variant("None", vec![])?,
                };
                self.count()?;
                values.insert(field.clone(), value);
            }
        }
        Ok(checked(V::record(name, values, span))?)
    }

    fn json<M: CodecVm>(&mut self, vm: &mut M, shape: &Shape, span: Span) -> Run<V, M::Error> {
        self.count()?;
        self.space();
        let (shape, _nested) = shape.enter()?;
        let shape: &Shape = &shape;
        match shape {
            Shape::Text => Ok(string(self.quoted_cow()?.into_owned())),
            Shape::Char => Ok(shape.scalar(&self.quoted_cow()?)?),
            Shape::Bool => {
                for word in ["true", "false"] {
                    if let Some(rest) = self.rest.strip_prefix(word) {
                        self.rest = rest;
                        return Ok(shape.scalar(word)?);
                    }
                }
                Err(CodecErr::Data("expected true or false".into()))
            }
            Shape::Int | Shape::Float => {
                let token = self.number()?;
                Ok(shape.scalar(token)?)
            }
            Shape::Quantity { dim, unit } => {
                if let Some(u) = unit {
                    let token = self.number()?;
                    let raw = token
                        .parse::<f64>()
                        .ok()
                        .filter(|n| n.is_finite())
                        .ok_or_else(|| CodecErr::Data("expected finite F64".into()))?;
                    let si = raw * u.scale + u.offset;
                    Ok(quantity_value(*dim, si)?)
                } else {
                    match self.rest.as_bytes().first() {
                        Some(b'{') => {
                            self.expect('{')?;
                            self.space();
                            let mut val: Option<f64> = None;
                            let mut unit_str: Option<String> = None;
                            if !self.eat('}') {
                                loop {
                                    let k = self.quoted_cow()?;
                                    self.expect(':')?;
                                    self.space();
                                    match k.as_ref() {
                                        "value" => {
                                            if val.is_some() {
                                                return Err(CodecErr::Data(
                                                    "duplicate field value".into(),
                                                ));
                                            }
                                            let tok = self.number()?;
                                            let n = tok
                                                .parse::<f64>()
                                                .ok()
                                                .filter(|n| n.is_finite())
                                                .ok_or_else(|| {
                                                    CodecErr::Data("expected finite F64".into())
                                                })?;
                                            val = Some(n);
                                        }
                                        "unit" => {
                                            if unit_str.is_some() {
                                                return Err(CodecErr::Data(
                                                    "duplicate field unit".into(),
                                                ));
                                            }
                                            unit_str = Some(self.quoted_cow()?.into_owned());
                                        }
                                        other => {
                                            return Err(CodecErr::Data(unknown("field", other)));
                                        }
                                    }
                                    self.space();
                                    if self.eat('}') {
                                        break;
                                    }
                                    self.expect(',')?;
                                }
                            }
                            let raw =
                                val.ok_or_else(|| CodecErr::Data("missing field value".into()))?;
                            let unit_s = unit_str
                                .ok_or_else(|| CodecErr::Data("missing field unit".into()))?;
                            let parsed = parse_unit_str(&unit_s)?;
                            if parsed.dim != *dim {
                                return Err(CodecErr::Data(format!(
                                    "unit dimension mismatch: expected {dim}, got {}",
                                    parsed.dim
                                )));
                            }
                            let si = raw * parsed.scale + parsed.offset;
                            Ok(quantity_value(*dim, si)?)
                        }
                        Some(b'"') => {
                            let text = self.quoted_cow()?;
                            Ok(parse_quantity_text(&text, *dim, '.')?)
                        }
                        _ => Err(CodecErr::Data(
                            "expected quantity object {\"value\", \"unit\"} or string".into(),
                        )),
                    }
                }
            }
            Shape::Custom {
                wire,
                decode,
                decode_result,
                ..
            } => {
                let wire_val = self.json(vm, wire, span)?;
                custom_decode(vm, decode, *decode_result, wire_val, span)
            }
            Shape::Maybe(inner) => {
                // `null` is the inner `None` of `Option[Option[T]]`; only a
                // missing key is the outer one (ADR 0205).
                if !matches!(**inner, Shape::Maybe(_))
                    && let Some(rest) = self.rest.strip_prefix("null")
                {
                    self.rest = rest;
                    Ok(variant("None", vec![])?)
                } else {
                    let v = self.json(vm, inner, span)?;
                    Ok(variant("Some", vec![v])?)
                }
            }
            Shape::Array(item) => {
                self.expect('[')?;
                self.space();
                let packed_kind = match item.as_ref() {
                    Shape::Int => Some(crate::array::Kind::Int),
                    Shape::Float => Some(crate::array::Kind::Float),
                    Shape::Bool => Some(crate::array::Kind::Bool),
                    _ => None,
                };
                if let Some(kind) = packed_kind {
                    let mut words = vec![];
                    if !self.eat(']') {
                        loop {
                            let val = self.json(vm, item, span)?;
                            let word = match kind {
                                crate::array::Kind::Int => val.integer() as u64,
                                crate::array::Kind::Float => val.float().unwrap().to_bits(),
                                crate::array::Kind::Bool => u64::from(val.truth()),
                                crate::array::Kind::Char => unreachable!("packed char"),
                            };
                            words.push(word);
                            self.space();
                            if self.eat(']') {
                                break;
                            }
                            self.expect(',')?;
                        }
                    }
                    Ok(V::Array(crate::array::Buffer::packed(kind, words), 1))
                } else {
                    let mut values = vec![];
                    if !self.eat(']') {
                        loop {
                            values.push(self.json(vm, item, span)?);
                            self.space();
                            if self.eat(']') {
                                break;
                            }
                            self.expect(',')?;
                        }
                    }
                    Ok(checked(V::array(values, span))?)
                }
            }
            Shape::Map(val_shape) => {
                self.expect('{')?;
                self.space();
                let mut seen = BTreeSet::new();
                let mut entries = Vec::new();
                if !self.eat('}') {
                    loop {
                        let key = self.quoted_cow()?.into_owned();
                        if !seen.insert(key.clone()) {
                            return Err(CodecErr::Data(format!("duplicate field {key}")));
                        }
                        self.expect(':')?;
                        let v = self
                            .json(vm, val_shape, span)
                            .map_err(|e| prefix_err(e, &key))?;
                        entries.push((Key::String(key.into()), v));
                        self.space();
                        if self.eat('}') {
                            break;
                        }
                        self.expect(',')?;
                    }
                }
                Ok(value_map(entries, span)?)
            }
            Shape::Tuple(fields) => {
                let vals = self.json_fields(vm, fields, span)?;
                Ok(variant(TUPLE, vals)?)
            }
            Shape::Record(name, fields, wire) => {
                if !wire.flatten.is_empty() {
                    let entries = self.scan_object()?;
                    let caller_lenient = self.lenient;
                    return self.decode_record_entries(
                        vm,
                        name,
                        fields,
                        wire,
                        entries,
                        caller_lenient,
                        span,
                    );
                }
                self.expect('{')?;
                self.space();
                let mut values = BTreeMap::new();
                // Keys stay unique even when their values are ignored.
                let mut ignored = BTreeSet::new();
                let allow_unknown = wire.allows_unknown(self.lenient);
                if !self.eat('}') {
                    loop {
                        let key = self.quoted_cow()?;
                        match wire.field_for(&key, fields, FormatKind::Json) {
                            Some((field, shape)) => {
                                if values.contains_key(field) {
                                    return Err(CodecErr::Data(format!("duplicate field {key}")));
                                }
                                self.expect(':')?;
                                let v = self
                                    .json(vm, shape, span)
                                    .map_err(|e| prefix_err(e, &key))?;
                                values.insert(field.clone(), v);
                            }
                            None if allow_unknown => {
                                if !ignored.insert(key.clone()) {
                                    return Err(CodecErr::Data(format!("duplicate field {key}")));
                                }
                                self.expect(':')?;
                                self.skip()
                                    .map_err(|e| CodecErr::Data(format!("{key}: {e}")))?;
                            }
                            None => return Err(CodecErr::Data(unknown("field", &key))),
                        }
                        self.space();
                        if self.eat('}') {
                            break;
                        }
                        self.expect(',')?;
                    }
                }
                if values.len() < fields.len() {
                    for (field, shape) in fields {
                        if values.contains_key(field) {
                            continue;
                        }
                        let value = match wire.default_for(field, FormatKind::Json) {
                            Some(fallback) if !self.require_all || wire.skip.contains(field) => {
                                fallback.eval(vm, span)?
                            }
                            _ if self.require_all || !matches!(shape, Shape::Maybe(_)) => {
                                return Err(CodecErr::Data(format!(
                                    "missing field {}",
                                    wire.key(field)
                                )));
                            }
                            _ => variant("None", vec![])?,
                        };
                        self.count()?;
                        values.insert(field.clone(), value);
                    }
                }
                Ok(checked(V::record(name, values, span))?)
            }
            Shape::EnumSet(name, variants) => {
                self.expect('[')?;
                self.space();
                let layout = crate::value::EnumLayout::new(name.as_str(), variants.clone());
                let mut set = crate::value::EnumSet::empty(layout);
                if !self.eat(']') {
                    loop {
                        self.count()?;
                        let key = self.quoted_cow()?;
                        let idx = variants
                            .iter()
                            .position(|tag| short(tag) == key.as_ref())
                            .ok_or_else(|| CodecErr::Data(unknown("variant", &key)))?;
                        set.set_bit(idx);
                        self.space();
                        if self.eat(']') {
                            break;
                        }
                        self.expect(',')?;
                    }
                }
                Ok(V::EnumSet(std::sync::Arc::new(set)))
            }
            Shape::EnumMap(name, variants, value_shape) => {
                self.expect('{')?;
                self.space();
                let mut slots: Vec<Option<V>> = vec![None; variants.len()];
                let mut ignored = std::collections::BTreeSet::new();
                if !self.eat('}') {
                    loop {
                        let key = self.quoted_cow()?;
                        match variants.iter().position(|tag| short(tag) == key.as_ref()) {
                            Some(idx) => {
                                if slots[idx].is_some() {
                                    return Err(CodecErr::Data(format!("duplicate variant {key}")));
                                }
                                self.expect(':')?;
                                let v = self
                                    .json(vm, value_shape, span)
                                    .map_err(|e| prefix_err(e, &key))?;
                                slots[idx] = Some(v);
                            }
                            None if self.lenient => {
                                if !ignored.insert(key.clone()) {
                                    return Err(CodecErr::Data(format!("duplicate key {key}")));
                                }
                                self.expect(':')?;
                                self.skip()
                                    .map_err(|e| CodecErr::Data(format!("{key}: {e}")))?;
                            }
                            None => return Err(CodecErr::Data(unknown("variant", &key))),
                        }
                        self.space();
                        if self.eat('}') {
                            break;
                        }
                        self.expect(',')?;
                    }
                }
                let mut values = Vec::with_capacity(variants.len());
                for (i, slot) in slots.into_iter().enumerate() {
                    match slot {
                        Some(v) => values.push(v),
                        None => {
                            return Err(CodecErr::Data(format!(
                                "missing variant {}",
                                short(&variants[i])
                            )));
                        }
                    }
                }
                let layout = crate::value::EnumLayout::new(name.as_str(), variants.clone());
                Ok(checked(V::enum_map(layout, values, span))?)
            }
            Shape::F32 | Shape::Fixed(_) | Shape::Unit | Shape::Result(..) => {
                unreachable!("WIT-only shape in codec")
            }
            Shape::Ref(_) | Shape::Witnessed => unreachable!("resolved shape"),
            Shape::Variants(enum_name, tags, ewire) => match &ewire.tagging {
                EnumTagging::External => {
                    if ewire.unit_as_string && self.rest.as_bytes().first() == Some(&b'"') {
                        let key = self.quoted_cow()?;
                        let (tag, _) = tags
                            .iter()
                            .find(|(tag, fs)| fs.is_empty() && ewire.key(tag) == key.as_ref())
                            .ok_or_else(|| CodecErr::Data(unknown("variant", &key)))?;
                        return Ok(variant(tag, vec![])?);
                    }
                    self.expect('{')?;
                    let key = self.quoted_cow()?;
                    let (tag, fields) = tags
                        .iter()
                        .find(|(tag, fs)| {
                            ewire.key(tag) == key.as_ref()
                                && !(ewire.unit_as_string && fs.is_empty())
                        })
                        .ok_or_else(|| CodecErr::Data(unknown("variant", &key)))?;
                    self.expect(':')?;
                    let values = self.json_fields(vm, fields, span)?;
                    self.expect('}')?;
                    Ok(variant(tag, values)?)
                }
                EnumTagging::Internal { tag: tag_key } => {
                    let mut entries = self.scan_object()?;
                    let Some(pos) = entries.iter().position(|(k, _)| k == tag_key) else {
                        return Err(CodecErr::Data(format!("missing tag field {tag_key}")));
                    };
                    let (_, tag_slice) = entries.remove(pos);
                    let V::Lit(L::String(vname)) =
                        self.decode_slice(vm, tag_slice, &Shape::Text, span)?
                    else {
                        unreachable!()
                    };
                    let (tag, fields) =
                        tags.iter()
                            .find(|(t, _)| ewire.key(t) == vname.as_str())
                            .ok_or_else(|| CodecErr::Data(unknown("variant", &vname)))?;
                    if fields.is_empty() {
                        if !entries.is_empty() && !ewire.allows_unknown(self.lenient) {
                            return Err(CodecErr::Data(unknown("field", &entries[0].0)));
                        }
                        return Ok(variant(tag, vec![])?);
                    }
                    let payload = match &fields[0] {
                        Shape::Record(rname, rfields, rwire) => {
                            let eff_lenient = match ewire.unknown {
                                UnknownFields::Allow => true,
                                UnknownFields::Deny => false,
                                UnknownFields::Default => self.lenient,
                            };
                            self.decode_record_entries(
                                vm,
                                rname,
                                rfields,
                                rwire,
                                entries,
                                eff_lenient,
                                span,
                            )?
                        }
                        Shape::Map(val_shape) => {
                            let mut map = Vec::with_capacity(entries.len());
                            for (k, slice) in entries {
                                let v = self
                                    .decode_slice(vm, slice, val_shape, span)
                                    .map_err(|e| prefix_err(e, &k))?;
                                map.push((Key::String(k.into()), v));
                            }
                            value_map(map, span)?
                        }
                        _ => unreachable!("checked internal enum payload"),
                    };
                    Ok(variant(tag, vec![payload])?)
                }
                EnumTagging::Adjacent {
                    tag: tag_key,
                    content: content_key,
                } => {
                    let mut entries = self.scan_object()?;
                    let Some(pos) = entries.iter().position(|(k, _)| k == tag_key) else {
                        return Err(CodecErr::Data(format!("missing tag field {tag_key}")));
                    };
                    let (_, tag_slice) = entries.remove(pos);
                    let V::Lit(L::String(vname)) =
                        self.decode_slice(vm, tag_slice, &Shape::Text, span)?
                    else {
                        unreachable!()
                    };
                    let (tag, fields) =
                        tags.iter()
                            .find(|(t, _)| ewire.key(t) == vname.as_str())
                            .ok_or_else(|| CodecErr::Data(unknown("variant", &vname)))?;
                    let content_slice = entries
                        .iter()
                        .position(|(k, _)| k == content_key)
                        .map(|i| entries.remove(i).1);
                    if !entries.is_empty() && !ewire.allows_unknown(self.lenient) {
                        return Err(CodecErr::Data(unknown("field", &entries[0].0)));
                    }
                    if fields.is_empty() {
                        if content_slice.is_some() {
                            return Err(CodecErr::Data(format!(
                                "unexpected content field {content_key} for unit variant"
                            )));
                        }
                        return Ok(variant(tag, vec![])?);
                    }
                    let slice = content_slice.ok_or_else(|| {
                        CodecErr::Data(format!("missing content field {content_key}"))
                    })?;
                    let values = if fields.len() == 1 {
                        vec![
                            self.decode_slice(vm, slice, &fields[0], span)
                                .map_err(|e| prefix_err(e, content_key))?,
                        ]
                    } else {
                        let mut sub = Reader {
                            rest: slice,
                            remaining: self.remaining,
                            require_all: self.require_all,
                            lenient: self.lenient,
                        };
                        let res = sub.json_fields(vm, fields, span);
                        self.remaining = sub.remaining;
                        let vs = res.map_err(|e| prefix_err(e, content_key))?;
                        sub.space();
                        if !sub.rest.is_empty() {
                            return Err(CodecErr::Data("trailing data".into()));
                        }
                        vs
                    };
                    Ok(variant(tag, values)?)
                }
                EnumTagging::Untagged => {
                    let saved = self.rest;
                    for tag in &ewire.order {
                        self.rest = saved;
                        self.space();
                        let fields = &tags[tag];
                        let attempt: Run<V, M::Error> = if fields.is_empty() {
                            if ewire.unit_as_string {
                                if self.rest.as_bytes().first() == Some(&b'"') {
                                    match self.quoted_cow() {
                                        Ok(s) if s.as_ref() == ewire.key(tag) => {
                                            Ok(variant(tag, vec![])?)
                                        }
                                        _ => Err(CodecErr::Data("unit variant mismatch".into())),
                                    }
                                } else {
                                    Err(CodecErr::Data("expected unit variant string".into()))
                                }
                            } else if let Some(rest) = self.rest.strip_prefix("null") {
                                self.rest = rest;
                                Ok(variant(tag, vec![])?)
                            } else {
                                Err(CodecErr::Data("expected null".into()))
                            }
                        } else if fields.len() == 1 {
                            self.json(vm, &fields[0], span)
                                .and_then(|v| Ok(variant(tag, vec![v])?))
                        } else {
                            self.json_fields(vm, fields, span)
                                .and_then(|vs| Ok(variant(tag, vs)?))
                        };
                        match attempt {
                            Ok(v) => return Ok(v),
                            Err(CodecErr::Trap(t)) => return Err(CodecErr::Trap(t)),
                            Err(CodecErr::Data(_)) => continue,
                        }
                    }
                    self.rest = saved;
                    Err(CodecErr::Data(format!(
                        "no variant of {} matched input",
                        short(enum_name)
                    )))
                }
            },
        }
    }
}

fn prefix_err<E>(err: CodecErr<E>, key: &str) -> CodecErr<E> {
    match err {
        CodecErr::Data(e) => CodecErr::Data(format!("{key}: {e}")),
        CodecErr::Trap(t) => CodecErr::Trap(t),
    }
}

/// Collect all static external keys belonging to a record (including nested flattened structs).
/// Returns whether this record (directly or transitively) also has a flattened `Map[String, V]`.
pub(crate) fn collect_flat_keys(
    fields: &BTreeMap<String, Shape>,
    wire: &Wire,
    format: FormatKind,
    out: &mut Vec<String>,
) -> bool {
    let mut has_map = false;
    for field in wire.declared_order(fields) {
        if wire.skip.contains(field) {
            continue;
        }
        if wire.flatten.contains(field) {
            match &fields[field] {
                Shape::Record(_, inner_fields, inner_wire) => {
                    if collect_flat_keys(inner_fields, inner_wire, format, out) {
                        has_map = true;
                    }
                }
                Shape::Map(_) => has_map = true,
                _ => {}
            }
        } else {
            out.push(wire.key_for(field, format).to_owned());
        }
    }
    has_map
}

/// Indent compact JSON by two spaces per level, one member or element per
/// line, with `": "` after each key (ADR 0205). Empty objects and arrays
/// stay `{}` and `[]`.
/// Indent compact JSON, refusing as soon as the output passes the 16 MiB
/// budget: deep nesting multiplies the indentation, so the limit is checked
/// while writing, not after.
pub(crate) fn pretty_json(compact: &str) -> Data<String> {
    let bytes = compact.as_bytes();
    let mut out = String::with_capacity(compact.len().min(MAX_BYTES) * 2);
    let mut depth = 0usize;
    let mut i = 0;
    let newline = |out: &mut String, depth: usize| -> Data<()> {
        if out.len() + 1 + 2 * depth > MAX_BYTES {
            return Err("output exceeds 16 MiB".into());
        }
        out.push('\n');
        for _ in 0..depth {
            out.push_str("  ");
        }
        Ok(())
    };
    while i < bytes.len() {
        match bytes[i] {
            b'"' => {
                let start = i;
                i += 1;
                while bytes[i] != b'"' {
                    i += if bytes[i] == b'\\' { 2 } else { 1 };
                }
                out.push_str(&compact[start..=i]);
            }
            open @ (b'{' | b'[') => {
                let close = if open == b'{' { b'}' } else { b']' };
                if bytes.get(i + 1) == Some(&close) {
                    out.push(open as char);
                    out.push(close as char);
                    i += 1;
                } else {
                    out.push(open as char);
                    depth += 1;
                    newline(&mut out, depth)?;
                }
            }
            close @ (b'}' | b']') => {
                depth -= 1;
                newline(&mut out, depth)?;
                out.push(close as char);
            }
            b',' => {
                out.push(',');
                newline(&mut out, depth)?;
            }
            b':' => out.push_str(": "),
            _ => {
                let start = i;
                while i + 1 < bytes.len() && !matches!(bytes[i + 1], b',' | b']' | b'}' | b':') {
                    i += 1;
                }
                out.push_str(&compact[start..=i]);
            }
        }
        i += 1;
    }
    limit(&out)?;
    Ok(out)
}

fn limit(out: &str) -> Data<()> {
    if out.len() > MAX_BYTES {
        Err("output exceeds 16 MiB".into())
    } else {
        Ok(())
    }
}

fn charge_bytes(total: &mut usize, add: usize) -> Data<()> {
    *total = total.saturating_add(add);
    if *total > MAX_BYTES {
        Err("output exceeds 16 MiB".into())
    } else {
        Ok(())
    }
}

pub(crate) fn quote(text: &str, out: &mut String) -> Data<()> {
    if text.len() > MAX_BYTES {
        return Err("output exceeds 16 MiB".into());
    }
    out.push('"');
    let bytes = text.as_bytes();
    let mut start = 0;
    for (i, &b) in bytes.iter().enumerate() {
        let esc = match b {
            b'"' => "\\\"",
            b'\\' => "\\\\",
            b'\n' => "\\n",
            b'\r' => "\\r",
            b'\t' => "\\t",
            0..=0x1f => {
                if i > start {
                    out.push_str(&text[start..i]);
                }
                write!(out, "\\u{:04x}", b as u32).unwrap();
                limit(out)?;
                start = i + 1;
                continue;
            }
            _ => continue,
        };
        if i > start {
            out.push_str(&text[start..i]);
        }
        out.push_str(esc);
        limit(out)?;
        start = i + 1;
    }
    if start < bytes.len() {
        out.push_str(&text[start..]);
    }
    out.push('"');
    limit(out)
}

fn number_or_bool(v: &V, out: &mut String) -> Data<()> {
    match v {
        V::Lit(L::Int(n)) => write!(out, "{n}").unwrap(),
        V::Tracked(n, _) => {
            crate::autodiff::unsupported();
            return number_or_bool(&V::Lit(L::Float(*n)), out);
        }
        V::Lit(L::Float(n)) if n.is_finite() => write!(out, "{n:?}").unwrap(),
        V::Lit(L::Bool(b)) => write!(out, "{b}").unwrap(),
        _ => return Err("expected finite number or boolean".into()),
    }
    limit(out)
}

fn write_fields<M: CodecVm>(
    vm: &mut M,
    shapes: &[Shape],
    values: &[V],
    out: &mut String,
    declared: bool,
    span: Span,
) -> Run<(), M::Error> {
    out.push('[');
    for (i, (shape, v)) in shapes.iter().zip(values).enumerate() {
        if i > 0 {
            out.push(',');
        }
        shape.write(vm, v, out, declared, span)?;
    }
    out.push(']');
    limit(out)?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn collect_json_record_entries<M: CodecVm>(
    vm: &mut M,
    fields: &BTreeMap<String, Shape>,
    wire: &Wire,
    values: &crate::value::Fields,
    declared: bool,
    span: Span,
    seen: &mut BTreeSet<String>,
    out: &mut Vec<(String, String)>,
    total_bytes: &mut usize,
) -> Run<(), M::Error> {
    for field in wire.declared_order(fields) {
        if wire.skip.contains(field) {
            continue;
        }
        let val = &values[field];
        if wire.skip_if_none.contains(field) && is_none_value(val) {
            continue;
        }
        if wire.flatten.contains(field) {
            match (&fields[field], val) {
                (Shape::Record(_, inner_fields, inner_wire), V::Record(_, inner_vals, _)) => {
                    collect_json_record_entries(
                        vm,
                        inner_fields,
                        inner_wire,
                        inner_vals,
                        declared,
                        span,
                        seen,
                        out,
                        total_bytes,
                    )?;
                }
                (Shape::Map(val_shape), V::Map(entries, _)) => {
                    for (k, v) in entries.iter() {
                        let Key::String(key) = k else {
                            unreachable!("checked Map[String, V]")
                        };
                        if !seen.insert(key.to_string()) {
                            return Err(CodecErr::Data(format!(
                                "flattened map key {key:?} collides with struct field"
                            )));
                        }
                        charge_bytes(total_bytes, key.len() + 3 + usize::from(!out.is_empty()))?;
                        let mut buf = String::new();
                        val_shape.write(vm, v, &mut buf, declared, span)?;
                        charge_bytes(total_bytes, buf.len())?;
                        out.push((key.to_string(), buf));
                    }
                }
                _ => unreachable!("checked flatten field"),
            }
            continue;
        }
        let ext = wire.key(field).to_owned();
        if !seen.insert(ext.clone()) {
            return Err(CodecErr::Data(format!(
                "flattened key {ext:?} collides with struct field"
            )));
        }
        charge_bytes(total_bytes, ext.len() + 3 + usize::from(!out.is_empty()))?;
        let mut buf = String::new();
        fields[field].write(vm, val, &mut buf, declared, span)?;
        charge_bytes(total_bytes, buf.len())?;
        out.push((ext, buf));
    }
    Ok(())
}

fn write_json_entries(
    mut entries: Vec<(String, String)>,
    out: &mut String,
    declared: bool,
) -> Data<()> {
    if !declared {
        entries.sort_by(|a, b| a.0.cmp(&b.0));
    }
    out.push('{');
    for (i, (k, v)) in entries.into_iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        quote(&k, out)?;
        out.push(':');
        out.push_str(&v);
        limit(out)?;
    }
    out.push('}');
    limit(out)
}

impl Shape {
    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn write_json(&self, value: &V, out: &mut String) -> Data<()> {
        let mut vm = NoVm;
        match self.write(&mut vm, value, out, false, Span::default()) {
            Ok(()) => Ok(()),
            Err(CodecErr::Data(e)) => Err(e),
            Err(CodecErr::Trap(d)) => Err(d.message),
        }
    }

    fn write<M: CodecVm>(
        &self,
        vm: &mut M,
        value: &V,
        out: &mut String,
        declared: bool,
        span: Span,
    ) -> Run<(), M::Error> {
        let (shape, _nested) = self.enter()?;
        match (&*shape, value) {
            (Self::Text, V::Lit(L::String(s))) => quote(s, out)?,
            (Self::Char, V::Lit(L::Char(c))) => {
                let mut buf = [0u8; 4];
                quote(c.encode_utf8(&mut buf), out)?;
            }
            (Self::Bool | Self::Int | Self::Float, _) => number_or_bool(value, out)?,
            (Self::Quantity { dim, unit }, _) => {
                let si = quantity_si(value)?;
                if let Some(u) = unit {
                    let v = (si - u.offset) / u.scale;
                    if !v.is_finite() {
                        return Err(CodecErr::Data("expected finite quantity value".into()));
                    }
                    write!(out, "{v:?}").unwrap();
                } else {
                    let sym = dim.canonical_symbol();
                    out.push('{');
                    if declared {
                        out.push_str("\"value\":");
                        write!(out, "{si:?}").unwrap();
                        out.push_str(",\"unit\":");
                        quote(&sym, out)?;
                    } else {
                        out.push_str("\"unit\":");
                        quote(&sym, out)?;
                        out.push_str(",\"value\":");
                        write!(out, "{si:?}").unwrap();
                    }
                    out.push('}');
                }
            }
            (
                Self::Custom {
                    wire,
                    encode,
                    encode_result,
                    ..
                },
                _,
            ) => {
                let wire_val = custom_encode(vm, encode, *encode_result, value, span)?;
                wire.write(vm, &wire_val, out, declared, span)?;
            }
            (Self::Maybe(inner), V::Variant(_, fields, _)) => {
                if let Some(v) = fields.first() {
                    inner.write(vm, v, out, declared, span)?;
                } else {
                    out.push_str("null");
                }
            }
            (Self::Array(item), V::Array(values, _)) => {
                out.push('[');
                match (item.as_ref(), values) {
                    (Self::Int, crate::array::Buffer::Packed(p))
                        if p.kind == crate::array::Kind::Int =>
                    {
                        for (i, &w) in p.data.iter().enumerate() {
                            if i > 0 {
                                out.push(',');
                            }
                            write!(out, "{}", w as i64).unwrap();
                            limit(out)?;
                        }
                    }
                    (Self::Float, crate::array::Buffer::Packed(p))
                        if p.kind == crate::array::Kind::Float =>
                    {
                        for (i, &w) in p.data.iter().enumerate() {
                            let n = f64::from_bits(w);
                            if !n.is_finite() {
                                return Err(CodecErr::Data(
                                    "expected finite number or boolean".into(),
                                ));
                            }
                            if i > 0 {
                                out.push(',');
                            }
                            write!(out, "{n:?}").unwrap();
                            limit(out)?;
                        }
                    }
                    (Self::Bool, crate::array::Buffer::Packed(p))
                        if p.kind == crate::array::Kind::Bool =>
                    {
                        for (i, &w) in p.data.iter().enumerate() {
                            if i > 0 {
                                out.push(',');
                            }
                            out.push_str(if w != 0 { "true" } else { "false" });
                            limit(out)?;
                        }
                    }
                    _ => {
                        for (i, v) in values.iter().enumerate() {
                            if i > 0 {
                                out.push(',');
                            }
                            item.write(vm, v, out, declared, span)?;
                        }
                    }
                }
                out.push(']');
            }
            (Self::Map(val_shape), V::Map(entries, _)) => {
                out.push('{');
                for (i, (k, v)) in entries.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    let Key::String(key) = k else {
                        unreachable!("checked Map[String, V]")
                    };
                    quote(key, out)?;
                    out.push(':');
                    val_shape.write(vm, v, out, declared, span)?;
                }
                out.push('}');
            }
            (Self::Tuple(fields), V::Variant(_, values, _)) => {
                write_fields(vm, fields, values, out, declared, span)?;
            }
            (Self::EnumSet(_, _), V::EnumSet(set)) => {
                out.push('[');
                for (i, idx) in set.iter_indices().into_iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    quote(short(&set.layout.variants[idx]), out)?;
                }
                out.push(']');
            }
            (Self::EnumMap(_, _, value_shape), V::EnumMap(map, _)) => {
                out.push('{');
                for (i, (tag, val)) in map.layout.variants.iter().zip(&map.values).enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    quote(short(tag), out)?;
                    out.push(':');
                    value_shape.write(vm, val, out, declared, span)?;
                }
                out.push('}');
            }
            (Self::Record(_, fields, wire), V::Record(_, values, _)) => {
                if wire.simple_fast_path() {
                    out.push('{');
                    if wire.lexical(fields, declared) {
                        for (i, ((key, field), value)) in
                            fields.iter().zip(values.values()).enumerate()
                        {
                            if i > 0 {
                                out.push(',');
                            }
                            quote(key, out)?;
                            out.push(':');
                            field.write(vm, value, out, declared, span)?;
                        }
                    } else if wire.declared(fields, declared) {
                        for (i, field) in wire.order.iter().enumerate() {
                            if i > 0 {
                                out.push(',');
                            }
                            quote(wire.key(field), out)?;
                            out.push(':');
                            fields[field].write(vm, &values[field], out, declared, span)?;
                        }
                    } else if !wire.lexical_order.is_empty()
                        && wire.lexical_order.len() == fields.len()
                    {
                        for (i, field) in wire.lexical_order.iter().enumerate() {
                            if i > 0 {
                                out.push(',');
                            }
                            quote(wire.key(field), out)?;
                            out.push(':');
                            fields[field].write(vm, &values[field], out, declared, span)?;
                        }
                    } else {
                        for (i, field) in wire.keys(fields, declared).into_iter().enumerate() {
                            if i > 0 {
                                out.push(',');
                            }
                            quote(wire.key(field), out)?;
                            out.push(':');
                            fields[field].write(vm, &values[field], out, declared, span)?;
                        }
                    }
                    out.push('}');
                } else {
                    let mut seen = BTreeSet::new();
                    let mut entries = Vec::new();
                    let mut total_bytes = out.len();
                    charge_bytes(&mut total_bytes, 2)?;
                    collect_json_record_entries(
                        vm,
                        fields,
                        wire,
                        values,
                        declared,
                        span,
                        &mut seen,
                        &mut entries,
                        &mut total_bytes,
                    )?;
                    write_json_entries(entries, out, declared)?;
                }
            }
            (Self::Variants(_, tags, ewire), V::Variant(tag, values, _)) => match &ewire.tagging {
                EnumTagging::External => {
                    if ewire.unit_as_string && values.is_empty() {
                        quote(ewire.key(tag), out)?;
                    } else {
                        out.push('{');
                        quote(ewire.key(tag), out)?;
                        out.push(':');
                        write_fields(vm, &tags[tag.as_str()], values, out, declared, span)?;
                        out.push('}');
                    }
                }
                EnumTagging::Internal { tag: tag_key } => {
                    let mut tag_val = String::new();
                    quote(ewire.key(tag), &mut tag_val)?;
                    let mut total_bytes = out.len();
                    charge_bytes(&mut total_bytes, tag_key.len() + tag_val.len() + 5)?;
                    let mut seen = BTreeSet::from([tag_key.clone()]);
                    let mut entries = vec![(tag_key.clone(), tag_val)];
                    if let Some(payload) = values.first() {
                        match (&tags[tag.as_str()][0], payload) {
                            (Shape::Record(_, rec_fields, rec_wire), V::Record(_, rec_vals, _)) => {
                                collect_json_record_entries(
                                    vm,
                                    rec_fields,
                                    rec_wire,
                                    rec_vals,
                                    declared,
                                    span,
                                    &mut seen,
                                    &mut entries,
                                    &mut total_bytes,
                                )?;
                            }
                            (Shape::Map(val_shape), V::Map(map_entries, _)) => {
                                for (k, v) in map_entries.iter() {
                                    let Key::String(key) = k else { unreachable!() };
                                    if !seen.insert(key.to_string()) {
                                        return Err(CodecErr::Data(format!(
                                            "map key {key:?} collides with enum tag {tag_key:?}"
                                        )));
                                    }
                                    charge_bytes(&mut total_bytes, key.len() + 4)?;
                                    let mut buf = String::new();
                                    val_shape.write(vm, v, &mut buf, declared, span)?;
                                    charge_bytes(&mut total_bytes, buf.len())?;
                                    entries.push((key.to_string(), buf));
                                }
                            }
                            _ => unreachable!("checked internal enum payload"),
                        }
                    }
                    write_json_entries(entries, out, declared)?;
                }
                EnumTagging::Adjacent {
                    tag: tag_key,
                    content: content_key,
                } => {
                    let mut tag_val = String::new();
                    quote(ewire.key(tag), &mut tag_val)?;
                    let mut entries = vec![(tag_key.clone(), tag_val)];
                    if !values.is_empty() {
                        let mut content_buf = String::new();
                        if values.len() == 1 {
                            tags[tag.as_str()][0].write(
                                vm,
                                &values[0],
                                &mut content_buf,
                                declared,
                                span,
                            )?;
                        } else {
                            write_fields(
                                vm,
                                &tags[tag.as_str()],
                                values,
                                &mut content_buf,
                                declared,
                                span,
                            )?;
                        }
                        entries.push((content_key.clone(), content_buf));
                    }
                    write_json_entries(entries, out, declared)?;
                }
                EnumTagging::Untagged => {
                    if values.is_empty() {
                        if ewire.unit_as_string {
                            quote(ewire.key(tag), out)?;
                        } else {
                            out.push_str("null");
                        }
                    } else if values.len() == 1 {
                        tags[tag.as_str()][0].write(vm, &values[0], out, declared, span)?;
                    } else {
                        write_fields(vm, &tags[tag.as_str()], values, out, declared, span)?;
                    }
                }
            },
            _ => unreachable!("checked shape"),
        }
        limit(out)?;
        Ok(())
    }
}

// --- CSV (unified with @serde and @csv) ---

/// One flattened CSV column derived from a checked `Shape::Record`.
pub(crate) struct CsvColumn<'s> {
    pub(crate) path: Vec<&'s str>,
    pub(crate) label: String,
    pub(crate) shape: &'s Shape,
    pub(crate) default: Option<&'s Fallback>,
    pub(crate) skip_if_none: bool,
}

fn is_csv_scalar(shape: &Shape) -> bool {
    match shape {
        Shape::Int | Shape::Float | Shape::Bool | Shape::Text | Shape::Char => true,
        Shape::Quantity { .. } => true,
        Shape::Variants(_, tags, ewire) => {
            ewire.unit_as_string && !tags.is_empty() && tags.values().all(|fs| fs.is_empty())
        }
        Shape::Custom { wire, .. } => is_csv_cell(wire),
        _ => false,
    }
}

fn is_csv_cell(shape: &Shape) -> bool {
    match shape {
        Shape::Maybe(inner) => is_csv_scalar(inner),
        other => is_csv_scalar(other),
    }
}

fn collect_csv_columns<'s>(
    fields: &'s BTreeMap<String, Shape>,
    wire: &'s Wire,
    prefix: &mut Vec<&'s str>,
    out: &mut Vec<CsvColumn<'s>>,
) -> bool {
    for field in wire.declared_order(fields) {
        if wire.skip.contains(field) {
            continue;
        }
        let shape = &fields[field];
        if wire.flatten.contains(field) {
            let Shape::Record(_, inner_fields, inner_wire) = shape else {
                return false;
            };
            prefix.push(field);
            let ok = collect_csv_columns(inner_fields, inner_wire, prefix, out);
            prefix.pop();
            if !ok {
                return false;
            }
            continue;
        }
        if !is_csv_cell(shape) {
            return false;
        }
        let mut path = prefix.clone();
        path.push(field);
        out.push(CsvColumn {
            path,
            label: wire.key_for(field, FormatKind::Csv).to_owned(),
            shape,
            default: wire.default_for(field, FormatKind::Csv),
            skip_if_none: wire.skip_if_none.contains(field),
        });
    }
    true
}

impl Shape {
    pub(crate) fn is_csv_table(&self) -> bool {
        let Self::Array(row) = self else {
            return false;
        };
        let Self::Record(_, fields, wire) = row.as_ref() else {
            return false;
        };
        let mut cols = Vec::new();
        let mut prefix = Vec::new();
        if !collect_csv_columns(fields, wire, &mut prefix, &mut cols) || cols.is_empty() {
            return false;
        }
        let mut seen = BTreeSet::new();
        cols.iter()
            .all(|c| !c.label.is_empty() && seen.insert(c.label.as_str()))
    }

    fn csv_columns(&self) -> Vec<CsvColumn<'_>> {
        let Self::Array(row) = self else {
            unreachable!()
        };
        let Self::Record(_, fields, wire) = row.as_ref() else {
            unreachable!()
        };
        let mut cols = Vec::new();
        let mut prefix = Vec::new();
        let ok = collect_csv_columns(fields, wire, &mut prefix, &mut cols);
        debug_assert!(ok);
        cols
    }
}

// CSV preserves the distinction between an absent optional cell (unquoted
// empty) and a present empty string (quoted empty).
impl<'a> Reader<'a> {
    /// Whether another CSV record follows. Blank lines at the end of the
    /// input (a trailing empty line or several) are not records (ADR 0134).
    fn more_records(&mut self) -> bool {
        if self.rest.starts_with(['\r', '\n'])
            && self.rest.bytes().all(|b| b == b'\r' || b == b'\n')
        {
            self.rest = "";
        }
        !self.rest.is_empty()
    }

    fn row_into(
        &mut self,
        delimiter: char,
        width: Option<usize>,
        row: &mut Vec<(Cow<'a, str>, bool)>,
    ) -> Data<()> {
        self.record_into(delimiter, b'"', width, width.unwrap_or(64), row)
    }

    // One RFC 4180 record. `quote` is ASCII punctuation (checked by
    // `dialect`); a doubled quote inside a quoted cell stands for itself.
    fn record_into(
        &mut self,
        delimiter: char,
        quote: u8,
        width: Option<usize>,
        max_cols: usize,
        row: &mut Vec<(Cow<'a, str>, bool)>,
    ) -> Data<()> {
        row.clear();
        let delim_byte = delimiter.is_ascii().then_some(delimiter as u8);
        loop {
            if row.len() == max_cols {
                return Err("too many columns".into());
            }
            self.count()?;
            let quoted = self.eat(quote as char);
            let value = if quoted {
                let bytes = self.rest.as_bytes();
                let mut i = 0;
                loop {
                    if i >= bytes.len() {
                        self.rest = "";
                        return Err("unexpected end of input".into());
                    }
                    if bytes[i] == quote {
                        if bytes.get(i + 1) == Some(&quote) {
                            let mut owned = String::with_capacity(i + 16);
                            owned.push_str(&self.rest[..i]);
                            owned.push(quote as char);
                            self.rest = &self.rest[i + 2..];
                            loop {
                                let rem = self.rest.as_bytes();
                                let mut j = 0;
                                while j < rem.len() && rem[j] != quote {
                                    j += 1;
                                }
                                if j >= rem.len() {
                                    self.rest = "";
                                    return Err("unexpected end of input".into());
                                }
                                owned.push_str(&self.rest[..j]);
                                if rem.get(j + 1) == Some(&quote) {
                                    owned.push(quote as char);
                                    self.rest = &self.rest[j + 2..];
                                } else {
                                    self.rest = &self.rest[j + 1..];
                                    break;
                                }
                            }
                            break Cow::Owned(owned);
                        } else {
                            let slice = &self.rest[..i];
                            self.rest = &self.rest[i + 1..];
                            break Cow::Borrowed(slice);
                        }
                    }
                    i += 1;
                }
            } else {
                let end = if let Some(db) = delim_byte {
                    let bytes = self.rest.as_bytes();
                    let mut i = 0;
                    while i < bytes.len() {
                        let b = bytes[i];
                        if b == db || b == b'\r' || b == b'\n' || b == quote {
                            break;
                        }
                        i += 1;
                    }
                    i
                } else {
                    self.rest
                        .find([delimiter, '\r', '\n', quote as char])
                        .unwrap_or(self.rest.len())
                };
                let slice = &self.rest[..end];
                self.rest = &self.rest[end..];
                Cow::Borrowed(slice)
            };
            row.push((value, quoted));
            if self.eat(delimiter) {
                continue;
            }
            if self.eat('\r') {
                if !self.eat('\n') {
                    return Err("expected LF after CR".into());
                }
            } else if !self.eat('\n') && !self.rest.is_empty() {
                return Err("unexpected quote or data after closing quote".into());
            }
            break;
        }
        if let Some(width) = width
            && row.len() != width
        {
            return Err(format!("expected {width} columns, found {}", row.len()));
        }
        Ok(())
    }

    fn header(&mut self, delimiter: char, width: Option<usize>) -> Data<Vec<String>> {
        self.eat('\u{feff}');
        if self.rest.is_empty() {
            return Err("missing CSV header".into());
        }
        let mut cells = Vec::with_capacity(width.unwrap_or(8));
        self.row_into(delimiter, width, &mut cells)
            .map_err(|e| format!("CSV header: {e}"))?;
        let mut names = Vec::with_capacity(cells.len());
        let mut seen = BTreeSet::new();
        for (name, _) in cells {
            let name = name.into_owned();
            if name.is_empty() || !seen.insert(name.clone()) {
                return Err("CSV headers must be nonempty and unique".into());
            }
            names.push(name);
        }
        Ok(names)
    }

    // Raw columns for std.data. Preserve original spelling so inference
    // can fall back to text without losing leading zeroes or decimal commas.
    fn columns(&mut self, delimiter: char) -> Data<V> {
        // The input bounds the table instead of a fixed cell count (ADR
        // 0246): every cell but the last one of the input is followed by a
        // delimiter or a line end, so there is at most one cell per byte.
        self.remaining = self.rest.len() + 1;
        let names = self.header(delimiter, None)?;
        let width = names.len();
        let est_rows = (self.rest.len() / (width * 6).max(8)).max(16);
        let mut columns: Vec<Vec<V>> = (0..width).map(|_| Vec::with_capacity(est_rows)).collect();
        let mut cells = Vec::with_capacity(width);
        while self.more_records() {
            let n = columns[0].len();
            self.row_into(delimiter, Some(width), &mut cells)
                .map_err(|e| format!("CSV record {}: {e}", n + 2))?;
            for ((value, quoted), column) in cells.drain(..).zip(&mut columns) {
                column.push(if value.is_empty() && !quoted {
                    variant("None", vec![])?
                } else {
                    variant("Some", vec![string(value.into_owned())])?
                });
            }
        }
        let mut pairs = Vec::with_capacity(width);
        for (label, cells) in names.into_iter().zip(columns) {
            let values = checked(V::array(cells, Span::default()))?;
            pairs.push(variant(TUPLE, vec![string(label), values])?);
        }
        checked(V::array(pairs, Span::default()))
    }
}

fn cell(s: &str, out: &mut String, delimiter: char, quote: u8) -> Data<()> {
    if s.len() > MAX_BYTES {
        return Err("output exceeds 16 MiB".into());
    }
    let needs_quote = if s.is_empty() || s.starts_with('\u{feff}') {
        true
    } else if delimiter.is_ascii() {
        let db = delimiter as u8;
        s.as_bytes()
            .iter()
            .any(|&b| b == db || b == quote || b == b'\r' || b == b'\n')
    } else {
        s.contains([delimiter, quote as char, '\r', '\n'])
    };
    if needs_quote {
        out.push(quote as char);
        let bytes = s.as_bytes();
        let mut start = 0;
        for (i, &b) in bytes.iter().enumerate() {
            if b == quote {
                out.push_str(&s[start..=i]);
                out.push(quote as char);
                limit(out)?;
                start = i + 1;
            }
        }
        if start < bytes.len() {
            out.push_str(&s[start..]);
        }
        out.push(quote as char);
    } else {
        out.push_str(s);
    }
    limit(out)
}

/// Cells per record for `Csv.records`, the option-driven decoders and the
/// `Fs.csv` stream. Each record is also bounded in bytes by its caller.
pub(crate) const RECORD_CELLS: usize = 65_536;

/// Separator and quote shared by `std.csv` options and the `Fs.csv` stream.
#[derive(Clone, Copy)]
pub(crate) struct Dialect {
    delimiter: char,
    quote: u8,
}

impl Dialect {
    pub(crate) fn new(delimiter: char, quote: char) -> Data<Self> {
        if matches!(delimiter, '\r' | '\n' | '\0' | '\u{feff}') {
            return Err("invalid CSV delimiter".into());
        }
        if !quote.is_ascii_punctuation() {
            return Err("CSV quote must be ASCII punctuation".into());
        }
        if quote == delimiter {
            return Err("CSV quote must differ from the delimiter".into());
        }
        Ok(Self {
            delimiter,
            quote: quote as u8,
        })
    }

    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn delimiter(self) -> char {
        self.delimiter
    }

    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn quote(self) -> u8 {
        self.quote
    }

    /// Parse exactly one record and its optional CRLF or LF terminator into
    /// `Array[Option[String]]`. The caller strips a leading BOM.
    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn record(self, text: &str) -> Data<V> {
        let mut reader = Reader {
            rest: text,
            remaining: usize::MAX,
            require_all: false,
            lenient: false,
        };
        let mut cells = Vec::new();
        reader.record_into(self.delimiter, self.quote, None, RECORD_CELLS, &mut cells)?;
        if !reader.rest.is_empty() {
            return Err("unexpected data after record".into());
        }
        cells_value(&mut cells)
    }
}

/// `Csv.record_at`: the record of `text` that starts at the Unicode scalar
/// position `at`, with the position after its line end, or `None` when only
/// blank lines follow, as in `Csv.records`. A leading BOM is skipped at
/// position 0. The text has no size limit, since only one record is read;
/// errors carry no record number, which `std.csv.next_text` adds (ADR 0241).
fn record_at(text: &shiki_syntax::Text, at: &V, dialect: Dialect) -> Data<V> {
    let V::Lit(L::Int(at)) = at else {
        unreachable!("checked CSV position")
    };
    let start = usize::try_from(*at)
        .ok()
        .and_then(|at| text.byte_offset(at))
        .ok_or("CSV position out of range")?;
    let mut reader = Reader {
        rest: &text[start..],
        remaining: usize::MAX,
        require_all: false,
        lenient: false,
    };
    if start == 0 {
        reader.eat('\u{feff}');
    }
    if !reader.more_records() {
        return variant("None", vec![]);
    }
    let mut cells = Vec::new();
    reader.record_into(
        dialect.delimiter,
        dialect.quote,
        None,
        RECORD_CELLS,
        &mut cells,
    )?;
    let read = &text[start..text.len() - reader.rest.len()];
    let chars = if text.is_ascii_text() {
        read.len()
    } else {
        read.bytes().filter(|&b| (b & 0xC0) != 0x80).count()
    };
    let next = V::Lit(L::Int(*at + chars as i64));
    let record = variant(TUPLE, vec![cells_value(&mut cells)?, next])?;
    variant("Some", vec![record])
}

// An unquoted empty cell is absent (None); every other cell is present.
fn cells_value(cells: &mut Vec<(Cow<'_, str>, bool)>) -> Data<V> {
    let mut values = Vec::with_capacity(cells.len());
    for (text, quoted) in cells.drain(..) {
        values.push(if text.is_empty() && !quoted {
            variant("None", vec![])?
        } else {
            variant("Some", vec![string(text.into_owned())])?
        });
    }
    checked(V::array(values, Span::default()))
}

/// `std.csv.Options` read from its checked record value.
struct Options {
    dialect: Dialect,
    decimal: char,
    header: bool,
    bom: bool,
    ignore_unknown: bool,
}

impl Options {
    fn read(value: &V) -> Data<Self> {
        let V::Record(_, fields, _) = value else {
            unreachable!("checked CSV options")
        };
        let char_of = |key: &str| match fields.get(key) {
            Some(V::Lit(L::Char(c))) => *c,
            _ => unreachable!("checked CSV options"),
        };
        let bool_of = |key: &str| match fields.get(key) {
            Some(V::Lit(L::Bool(b))) => *b,
            _ => unreachable!("checked CSV options"),
        };
        // The same rule as std.data.CsvOptions.
        let (delimiter, decimal, quote) =
            (char_of("delimiter"), char_of("decimal"), char_of("quote"));
        if !matches!(decimal, '.' | ',') || delimiter == decimal {
            return Err("invalid CSV delimiter or decimal separator".into());
        }
        if quote == decimal {
            return Err("CSV quote must differ from the decimal separator".into());
        }
        Ok(Self {
            dialect: Dialect::new(delimiter, quote)?,
            decimal,
            header: bool_of("header"),
            bom: bool_of("bom"),
            ignore_unknown: bool_of("ignore_unknown"),
        })
    }
}

/// Assigns each cell position of a CSV record to a flattened column index.
struct Plan<'s> {
    row: &'s Shape,
    columns: Vec<CsvColumn<'s>>,
    slots: Vec<Option<usize>>,
    absent: Vec<usize>,
    exact: bool,
}

impl<'s> Plan<'s> {
    fn new(
        shape: &'s Shape,
        header: Option<&[String]>,
        caller_ignore_unknown: bool,
        allow_absent_option: bool,
    ) -> Data<Self> {
        let Shape::Array(row) = shape else {
            unreachable!()
        };
        let Shape::Record(_, _, wire) = row.as_ref() else {
            unreachable!()
        };
        let columns = shape.csv_columns();
        let ignore_unknown = wire.allows_unknown(caller_ignore_unknown);
        let mut slots = Vec::with_capacity(columns.len());
        let mut absent = vec![];
        let Some(header) = header else {
            for i in 0..columns.len() {
                slots.push(Some(i));
            }
            return Ok(Self {
                row,
                columns,
                slots,
                absent,
                exact: !ignore_unknown,
            });
        };
        if header.is_empty() {
            return Err("missing CSV header".into());
        }
        let labels: BTreeMap<&str, usize> = columns
            .iter()
            .enumerate()
            .map(|(i, c)| (c.label.as_str(), i))
            .collect();
        let mut seen = BTreeSet::new();
        let mut used = BTreeSet::new();
        for label in header {
            if label.is_empty() || !seen.insert(label.as_str()) {
                return Err("CSV headers must be nonempty and unique".into());
            }
            match labels.get(label.as_str()) {
                Some(&idx) => {
                    used.insert(idx);
                    slots.push(Some(idx));
                }
                None if ignore_unknown => slots.push(None),
                None => return Err(unknown("CSV header", label)),
            }
        }
        for (idx, col) in columns.iter().enumerate() {
            if used.contains(&idx) {
                continue;
            }
            if col.default.is_some()
                || ((allow_absent_option || col.skip_if_none)
                    && matches!(col.shape, Shape::Maybe(_)))
            {
                absent.push(idx);
            } else {
                return Err(format!("missing CSV column {:?}", col.label));
            }
        }
        Ok(Self {
            row,
            columns,
            slots,
            absent,
            exact: true,
        })
    }

    fn build<M: CodecVm>(
        &self,
        vm: &mut M,
        cells: &mut Vec<(Cow<'_, str>, bool)>,
        decimal: char,
        span: Span,
    ) -> Result<V, CsvBuildErr<M::Error>> {
        let width = self.slots.len();
        if cells.len() < width || self.exact && cells.len() != width {
            let found = cells.len();
            return Err(Ok((
                None,
                format!("expected {width} columns, found {found}"),
            )));
        }
        let mut col_values: Vec<Option<V>> = vec![None; self.columns.len()];
        for ((text, quoted), slot) in cells.drain(..).zip(&self.slots) {
            if let Some(idx) = *slot {
                let col = &self.columns[idx];
                match col.shape.csv_cell(vm, text, quoted, decimal, span) {
                    Ok(v) => col_values[idx] = Some(v),
                    Err(CodecErr::Data(e)) => return Err(Ok((Some(col.label.clone()), e))),
                    Err(CodecErr::Trap(t)) => return Err(Err(t)),
                }
            }
        }
        for &idx in &self.absent {
            let col = &self.columns[idx];
            let v = if let Some(fb) = col.default {
                match fb.eval(vm, span) {
                    Ok(v) => v,
                    Err(CodecErr::Data(e)) => return Err(Ok((Some(col.label.clone()), e))),
                    Err(CodecErr::Trap(t)) => return Err(Err(t)),
                }
            } else {
                variant("None", vec![]).map_err(|e| Ok((None, e)))?
            };
            col_values[idx] = Some(v);
        }
        let mut leaf_map: BTreeMap<&[&str], V> = BTreeMap::new();
        for (col, val) in self.columns.iter().zip(col_values) {
            leaf_map.insert(col.path.as_slice(), val.expect("populated CSV column"));
        }
        let mut path = Vec::new();
        match build_csv_record(vm, self.row, &mut path, &mut leaf_map, span) {
            Ok(v) => Ok(v),
            Err(CodecErr::Data(e)) => Err(Ok((None, e))),
            Err(CodecErr::Trap(t)) => Err(Err(t)),
        }
    }
}

fn build_csv_record<'s, M: CodecVm>(
    vm: &mut M,
    shape: &'s Shape,
    path: &mut Vec<&'s str>,
    leaves: &mut BTreeMap<&[&'s str], V>,
    span: Span,
) -> Run<V, M::Error> {
    let Shape::Record(name, fields, wire) = shape else {
        unreachable!()
    };
    let mut values = BTreeMap::new();
    for field in wire.declared_order(fields) {
        if wire.skip.contains(field) {
            let fb = wire
                .default_for(field, FormatKind::Csv)
                .expect("checked skipped field default");
            values.insert(field.to_owned(), fb.eval(vm, span)?);
            continue;
        }
        path.push(field);
        let v = if wire.flatten.contains(field) {
            build_csv_record(vm, &fields[field], path, leaves, span)?
        } else {
            leaves.remove(path.as_slice()).expect("CSV leaf value")
        };
        path.pop();
        values.insert(field.to_owned(), v);
    }
    Ok(checked(V::record(name, values, span))?)
}

impl Reader<'_> {
    fn table<M: CodecVm>(
        &mut self,
        vm: &mut M,
        shape: &Shape,
        options: &Options,
        allow_absent_option: bool,
        span: Span,
    ) -> Run<V, M::Error> {
        let Dialect { delimiter, quote } = options.dialect;
        self.eat('\u{feff}');
        let mut cells = Vec::new();
        let mut index = 1;
        let header = if options.header {
            if self.rest.is_empty() {
                return Err(CodecErr::Data("missing CSV header".into()));
            }
            self.record_into(delimiter, quote, None, RECORD_CELLS, &mut cells)
                .map_err(|e| CodecErr::Data(format!("CSV header: {e}")))?;
            index += 1;
            Some(
                cells
                    .drain(..)
                    .map(|(name, _)| name.into_owned())
                    .collect::<Vec<_>>(),
            )
        } else {
            None
        };
        let plan = Plan::new(
            shape,
            header.as_deref(),
            options.ignore_unknown,
            allow_absent_option,
        )?;
        let mut rows = vec![];
        while self.more_records() {
            self.record_into(delimiter, quote, None, RECORD_CELLS, &mut cells)
                .map_err(|e| CodecErr::Data(format!("CSV record {index}: {e}")))?;
            let row = match plan.build(vm, &mut cells, options.decimal, span) {
                Ok(r) => r,
                Err(Ok((Some(label), e))) => {
                    return Err(CodecErr::Data(format!("CSV record {index}, {label}: {e}")));
                }
                Err(Ok((None, e))) => {
                    return Err(CodecErr::Data(format!("CSV record {index}: {e}")));
                }
                Err(Err(trap)) => return Err(CodecErr::Trap(trap)),
            };
            rows.push(row);
            index += 1;
        }
        Ok(checked(V::array(rows, span))?)
    }

    // Every record as cells, the header included. Records are numbered from 1.
    fn records(&mut self, dialect: Dialect) -> Data<V> {
        self.eat('\u{feff}');
        let mut out = vec![];
        let mut cells = Vec::new();
        while self.more_records() {
            let index = out.len() + 1;
            self.record_into(
                dialect.delimiter,
                dialect.quote,
                None,
                RECORD_CELLS,
                &mut cells,
            )
            .map_err(|e| format!("CSV record {index}: {e}"))?;
            out.push(cells_value(&mut cells)?);
        }
        checked(V::array(out, Span::default()))
    }
}

impl Shape {
    fn csv_cell<M: CodecVm>(
        &self,
        vm: &mut M,
        text: Cow<'_, str>,
        quoted: bool,
        decimal: char,
        span: Span,
    ) -> Run<V, M::Error> {
        match self {
            Self::Maybe(inner) => {
                if text.is_empty() && !quoted {
                    Ok(variant("None", vec![])?)
                } else {
                    let v = inner.csv_cell(vm, text, quoted, decimal, span)?;
                    Ok(variant("Some", vec![v])?)
                }
            }
            Self::Custom {
                wire,
                decode,
                decode_result,
                ..
            } => {
                let w = wire.csv_cell(vm, text, quoted, decimal, span)?;
                custom_decode(vm, decode, *decode_result, w, span)
            }
            Self::Quantity { dim, unit } => {
                if let Some(u) = unit {
                    let raw = Self::Float.csv_scalar_cow(text, decimal)?;
                    let n = raw.float().unwrap();
                    let si = n * u.scale + u.offset;
                    Ok(quantity_value(*dim, si)?)
                } else {
                    Ok(parse_quantity_text(&text, *dim, decimal)?)
                }
            }
            Self::Variants(_, tags, ewire) => {
                let (tag, _) = tags
                    .iter()
                    .find(|(tag, fs)| fs.is_empty() && ewire.key(tag) == text.as_ref())
                    .ok_or_else(|| CodecErr::Data(unknown("variant", &text)))?;
                Ok(variant(tag, vec![])?)
            }
            _ => Ok(self.csv_scalar_cow(text, decimal)?),
        }
    }

    fn csv_scalar_cow(&self, text: Cow<'_, str>, decimal: char) -> Data<V> {
        if matches!(self, Self::Text) {
            return Ok(string(text.into_owned()));
        }
        if decimal == ',' && matches!(self, Self::Float) {
            if text.contains('.') {
                return Err("expected decimal comma".into());
            }
            if text.len() <= 64 {
                let mut buf = [0u8; 64];
                for (dst, &b) in buf.iter_mut().zip(text.as_bytes()) {
                    *dst = if b == b',' { b'.' } else { b };
                }
                let s = std::str::from_utf8(&buf[..text.len()]).unwrap();
                return self.scalar(s);
            }
            return self.scalar(&text.replace(',', "."));
        }
        self.scalar(&text)
    }

    fn csv_run<M: CodecVm>(
        &self,
        vm: &mut M,
        name: &str,
        args: &[V],
        span: Span,
    ) -> Run<V, M::Error> {
        match name {
            "Csv.decode_options" => {
                let options = Options::read(&args[1])?;
                return Reader::input(&args[0])?.table(vm, self, &options, true, span);
            }
            "Csv.decode_record" => {
                let options = Options::read(&args[2])?;
                return self.decode_record(vm, &args[0], &args[1], &options, span);
            }
            "Csv.records" => {
                let options = Options::read(&args[1])?;
                return Ok(Reader::input(&args[0])?.records(options.dialect)?);
            }
            "Csv.record_at" => {
                let options = Options::read(&args[2])?;
                let V::Lit(L::String(text)) = &args[0] else {
                    unreachable!("checked CSV text")
                };
                return Ok(record_at(text, &args[1], options.dialect)?);
            }
            "Csv.encode_options" => {
                let options = Options::read(&args[1])?;
                let layout = Layout {
                    delimiter: options.dialect.delimiter,
                    quote: options.dialect.quote,
                    decimal: options.decimal,
                    header: options.header,
                };
                let columns = self.csv_columns();
                let row_count = match &args[0] {
                    V::Array(rows, _) => rows.len(),
                    _ => 0,
                };
                let cap = row_count
                    .saturating_mul(columns.len())
                    .saturating_mul(8)
                    .clamp(256, MAX_BYTES);
                let mut output = String::with_capacity(cap);
                if options.bom {
                    output.push('\u{feff}');
                }
                Self::write_csv(vm, &args[0], &mut output, &columns, layout, span)?;
                return Ok(string(output));
            }
            _ => {}
        }
        let character = |i: usize, default: char| match args.get(i) {
            Some(V::Lit(L::Char(c))) => *c,
            None => default,
            _ => unreachable!("checked CSV option"),
        };
        let delimiter = character(1, ',');
        let decimal = character(2, '.');
        if matches!(delimiter, '"' | '\r' | '\n' | '\0' | '\u{feff}') {
            return Err(CodecErr::Data("invalid CSV delimiter".into()));
        }
        if !matches!(decimal, '.' | ',') {
            return Err(CodecErr::Data("expected '.' or ',' decimal mark".into()));
        }
        match name {
            "Csv.columns" => Ok(Reader::input(&args[0])?.columns(delimiter)?),
            "Csv.decode" | "Csv.decode_with" => {
                let options = Options {
                    dialect: Dialect {
                        delimiter,
                        quote: b'"',
                    },
                    decimal,
                    header: true,
                    bom: false,
                    ignore_unknown: false,
                };
                Reader::input(&args[0])?.table(vm, self, &options, false, span)
            }
            "Csv.encode" | "Csv.encode_with" | "Csv.encode_sorted" => {
                let mut columns = self.csv_columns();
                if name == "Csv.encode_sorted" {
                    columns.sort_by(|a, b| a.path.cmp(&b.path).then_with(|| a.label.cmp(&b.label)));
                }
                let row_count = match &args[0] {
                    V::Array(rows, _) => rows.len(),
                    _ => 0,
                };
                let cap = row_count
                    .saturating_mul(columns.len())
                    .saturating_mul(8)
                    .min(MAX_BYTES);
                let mut output = String::with_capacity(cap);
                let layout = Layout {
                    delimiter,
                    quote: b'"',
                    decimal,
                    header: true,
                };
                Self::write_csv(vm, &args[0], &mut output, &columns, layout, span)?;
                Ok(string(output))
            }
            _ => unreachable!("checked CSV operation"),
        }
    }

    // One record of cells from `Csv.records` or the `Fs.csv` stream.
    fn decode_record<M: CodecVm>(
        &self,
        vm: &mut M,
        header: &V,
        cells: &V,
        options: &Options,
        span: Span,
    ) -> Run<V, M::Error> {
        let (V::Array(names, _), V::Array(values, _)) = (header, cells) else {
            unreachable!("checked CSV record")
        };
        let header = options.header.then(|| {
            names
                .iter()
                .map(|name| match name {
                    V::Lit(L::String(s)) => s.as_str().to_owned(),
                    _ => unreachable!("checked CSV header"),
                })
                .collect::<Vec<_>>()
        });
        let plan = Plan::new(self, header.as_deref(), options.ignore_unknown, true)?;
        let mut row = Vec::with_capacity(values.len());
        for value in values.iter() {
            row.push(match value {
                V::Variant(_, fields, _) => match fields.first() {
                    Some(V::Lit(L::String(s))) => (Cow::Borrowed(s.as_str()), true),
                    _ => (Cow::Borrowed(""), false),
                },
                _ => unreachable!("checked CSV cell"),
            });
        }
        match plan.build(vm, &mut row, options.decimal, span) {
            Ok(v) => Ok(v),
            Err(Ok((Some(label), e))) => Err(CodecErr::Data(format!("CSV column {label}: {e}"))),
            Err(Ok((None, e))) => Err(CodecErr::Data(format!("CSV record: {e}"))),
            Err(Err(trap)) => Err(CodecErr::Trap(trap)),
        }
    }

    fn write_csv<M: CodecVm>(
        vm: &mut M,
        value: &V,
        out: &mut String,
        columns: &[CsvColumn<'_>],
        layout: Layout,
        span: Span,
    ) -> Run<(), M::Error> {
        let V::Array(rows, _) = value else {
            unreachable!()
        };
        let Layout {
            delimiter,
            quote,
            decimal,
            header,
        } = layout;
        if header {
            for (i, col) in columns.iter().enumerate() {
                if i > 0 {
                    out.push(delimiter);
                }
                cell(&col.label, out, delimiter, quote)?;
            }
            out.push_str("\r\n");
        }
        let mut scratch = String::with_capacity(32);
        // Numbers and booleans never contain the default quote, a CR or LF.
        let direct_scalar = decimal == '.'
            && quote == b'"'
            && !delimiter.is_ascii_alphanumeric()
            && !matches!(delimiter, '.' | '-' | '+');
        for row in rows.iter() {
            for (i, col) in columns.iter().enumerate() {
                if i > 0 {
                    out.push(delimiter);
                }
                let mut cur = row;
                for &seg in &col.path {
                    let V::Record(_, fields, _) = cur else {
                        unreachable!()
                    };
                    cur = &fields[seg];
                }
                write_csv_value(
                    vm,
                    col.shape,
                    cur,
                    out,
                    &mut scratch,
                    delimiter,
                    quote,
                    decimal,
                    direct_scalar,
                    span,
                )?;
            }
            out.push_str("\r\n");
            limit(out)?;
        }
        limit(out)?;
        Ok(())
    }
}

#[allow(clippy::too_many_arguments)]
fn write_csv_value<M: CodecVm>(
    vm: &mut M,
    shape: &Shape,
    value: &V,
    out: &mut String,
    scratch: &mut String,
    delimiter: char,
    quote: u8,
    decimal: char,
    direct_scalar: bool,
    span: Span,
) -> Run<(), M::Error> {
    match shape {
        Shape::Maybe(inner) => match value {
            V::Variant(_, fields, _) => match fields.first() {
                Some(v) => write_csv_value(
                    vm,
                    inner,
                    v,
                    out,
                    scratch,
                    delimiter,
                    quote,
                    decimal,
                    direct_scalar,
                    span,
                ),
                None => Ok(()),
            },
            _ => unreachable!("checked Option"),
        },
        Shape::Custom {
            wire,
            encode,
            encode_result,
            ..
        } => {
            let wire_val = custom_encode(vm, encode, *encode_result, value, span)?;
            write_csv_value(
                vm,
                wire,
                &wire_val,
                out,
                scratch,
                delimiter,
                quote,
                decimal,
                direct_scalar,
                span,
            )
        }
        Shape::Quantity { dim, unit } => {
            let si = quantity_si(value)?;
            if let Some(u) = unit {
                let v = (si - u.offset) / u.scale;
                if !v.is_finite() {
                    return Err(CodecErr::Data("expected finite quantity value".into()));
                }
                let float_val = V::Lit(L::Float(v));
                if direct_scalar {
                    number_or_bool(&float_val, out)?;
                } else {
                    scratch.clear();
                    number_or_bool(&float_val, scratch)?;
                    if decimal == ',' && scratch.contains('.') {
                        let replaced = scratch.replace('.', ",");
                        cell(&replaced, out, delimiter, quote)?;
                    } else {
                        cell(scratch, out, delimiter, quote)?;
                    }
                }
            } else {
                scratch.clear();
                write!(scratch, "{si:?}").unwrap();
                if decimal == ',' {
                    *scratch = scratch.replace('.', ",");
                }
                scratch.push(' ');
                scratch.push_str(&dim.canonical_symbol());
                cell(scratch, out, delimiter, quote)?;
            }
            Ok(())
        }
        Shape::Variants(_, _, ewire) => {
            let V::Variant(tag, _, _) = value else {
                unreachable!()
            };
            cell(ewire.key(tag), out, delimiter, quote)?;
            Ok(())
        }
        _ => {
            match value {
                V::Lit(L::String(s)) => cell(s, out, delimiter, quote)?,
                V::Lit(L::Char(c)) => {
                    let mut buf = [0u8; 4];
                    cell(c.encode_utf8(&mut buf), out, delimiter, quote)?;
                }
                _ if direct_scalar => {
                    number_or_bool(value, out)?;
                }
                _ => {
                    scratch.clear();
                    number_or_bool(value, scratch)?;
                    if decimal == ',' && scratch.contains('.') {
                        let replaced = scratch.replace('.', ",");
                        cell(&replaced, out, delimiter, quote)?;
                    } else {
                        cell(scratch, out, delimiter, quote)?;
                    }
                }
            }
            Ok(())
        }
    }
}

#[derive(Clone, Copy)]
struct Layout {
    delimiter: char,
    quote: u8,
    decimal: char,
    header: bool,
}
