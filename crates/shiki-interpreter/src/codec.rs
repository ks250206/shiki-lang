//! Shared by the interpreter and standalone targets. Read directly into a
//! checked shape, never through a dynamically typed intermediate object.
use crate::value::Value as V;
use shiki_syntax::{Fallible, Literal as L, Span, TUPLE};
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fmt::Write;

const MAX_BYTES: usize = 4 * 1024 * 1024;
const MAX_VALUES: usize = 262144;
// Ignored values have no schema to bound their nesting (ADR 0078).
const MAX_IGNORED_DEPTH: usize = 64;
type Data<T> = Result<T, String>;

pub enum Shape {
    Int,
    Float,
    Bool,
    Char,
    Text,
    Maybe(Box<Self>),
    Array(Box<Self>),
    Tuple(Vec<Self>),
    Record(String, BTreeMap<String, Self>, Box<Wire>),
    Variants(BTreeMap<String, Vec<Self>>),
    EnumSet(String, Vec<String>),
    EnumMap(String, Vec<String>, Box<Self>),
}

/// A constant used when a JSON key is absent (ADR 0078).
#[derive(Clone, Debug, PartialEq)]
pub enum Fallback {
    Lit(L),
    Empty,
}

impl Fallback {
    fn value(&self) -> Data<V> {
        match self {
            Self::Lit(lit) => Ok(V::Lit(lit.clone())),
            Self::Empty => checked(V::array(vec![], Span::default())),
        }
    }
}

/// The JSON form of one record declaration (ADR 0078). Host records have no
/// declaration, so they keep lexical order and their field names.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Wire {
    /// Field names in declaration order; empty means lexical order.
    pub order: Vec<String>,
    /// External keys of renamed fields, keyed by field name.
    pub rename: BTreeMap<String, String>,
    /// Values for absent keys, keyed by field name.
    pub default: BTreeMap<String, Fallback>,
    lookup: BTreeMap<String, String>,
    /// Field names pre-sorted by external wire key (only populated when `rename` is non-empty).
    lexical_order: Vec<String>,
}

impl Wire {
    pub fn new(
        order: Vec<String>,
        rename: BTreeMap<String, String>,
        default: BTreeMap<String, Fallback>,
    ) -> Self {
        let lookup = rename.iter().map(|(f, k)| (k.clone(), f.clone())).collect();
        let lexical_order = if rename.is_empty() {
            vec![]
        } else {
            let mut sorted = order.clone();
            sorted.sort_by(|a, b| {
                let ka = rename.get(a).map_or(a.as_str(), String::as_str);
                let kb = rename.get(b).map_or(b.as_str(), String::as_str);
                ka.cmp(kb)
            });
            sorted
        };
        Self {
            order,
            rename,
            default,
            lookup,
            lexical_order,
        }
    }
    pub fn is_plain(&self) -> bool {
        self.rename.is_empty() && self.default.is_empty()
    }
    pub fn key<'s>(&'s self, field: &'s str) -> &'s str {
        self.rename.get(field).map_or(field, String::as_str)
    }
    // A renamed field answers only to its external key.
    fn field<'s>(
        &self,
        key: &str,
        fields: &'s BTreeMap<String, Shape>,
    ) -> Option<(&'s String, &'s Shape)> {
        match self.lookup.get(key) {
            Some(name) => fields.get_key_value(name),
            None if self.rename.contains_key(key) => None,
            None => fields.get_key_value(key),
        }
    }
    fn declared(&self, fields: &BTreeMap<String, Shape>, declared: bool) -> bool {
        declared && self.order.len() == fields.len()
    }
    fn lexical(&self, fields: &BTreeMap<String, Shape>, declared: bool) -> bool {
        self.rename.is_empty() && !self.declared(fields, declared)
    }
    // Lexical order sorts external keys; declared order follows the source.
    fn keys<'s>(&'s self, fields: &'s BTreeMap<String, Shape>, declared: bool) -> Vec<&'s str> {
        if self.declared(fields, declared) {
            return self.order.iter().map(String::as_str).collect();
        }
        let mut keys = fields.keys().map(String::as_str).collect::<Vec<_>>();
        if !self.rename.is_empty() {
            keys.sort_by_key(|f| self.key(f));
        }
        keys
    }
}

fn unknown(kind: &str, key: &str) -> String {
    let preview = key.chars().take(64).collect::<String>();
    format!("unknown {kind} {preview:?}")
}
fn short(name: &str) -> &str {
    name.rsplit("::").next().unwrap()
}
fn string(s: String) -> V {
    V::Lit(L::String(s))
}
fn checked(value: Fallible<V>) -> Data<V> {
    value.map_err(|d| d.message)
}
fn variant(name: &str, fields: Vec<V>) -> Data<V> {
    checked(V::variant(name, fields, Span::default()))
}

impl Shape {
    pub fn run_args(
        &self,
        name: &str,
        args: &[V],
        columns: &[(&str, &str)],
        span: Span,
    ) -> Fallible<V> {
        let result = match name {
            "Json.encode" | "Json.encode_declared" => {
                let mut output = String::with_capacity(256);
                self.write(&args[0], &mut output, name == "Json.encode_declared")
                    .map(|()| string(output))
            }
            "Json.decode" | "Json.decode_lenient" => Reader::input(&args[0]).and_then(|mut r| {
                r.lenient = name == "Json.decode_lenient";
                r.document(self)
            }),
            _ => self.csv_run(name, args, columns),
        };
        match result {
            Ok(value) => V::variant("Ok", vec![value], span),
            Err(e) => V::variant("Err", vec![string(e)], span),
        }
    }

    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn host_json(&self, text: &str, require_all: bool) -> Data<V> {
        Reader {
            rest: text,
            remaining: MAX_VALUES,
            require_all,
            lenient: false,
        }
        .document(self)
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
            return Err("input exceeds 4 MiB".into());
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
    fn eat_word(&mut self, word: &str) -> bool {
        if let Some(rest) = self.rest.strip_prefix(word) {
            self.rest = rest;
            true
        } else {
            false
        }
    }

    fn json_fields(&mut self, fields: &[Shape]) -> Data<Vec<V>> {
        self.expect('[')?;
        let mut values = vec![];
        for (i, field) in fields.iter().enumerate() {
            if i > 0 {
                self.expect(',')?;
            }
            values.push(self.json(field)?);
        }
        self.expect(']')?;
        Ok(values)
    }

    fn document(&mut self, shape: &Shape) -> Data<V> {
        let len = self.rest.len();
        self.json(shape)
            .and_then(|v| {
                self.space();
                if self.rest.is_empty() {
                    Ok(v)
                } else {
                    Err("trailing data".into())
                }
            })
            .map_err(|e| format!("JSON byte {}: {e}", len - self.rest.len()))
    }

    fn json(&mut self, shape: &Shape) -> Data<V> {
        self.count()?;
        self.space();
        match shape {
            Shape::Text => Ok(string(self.quoted_cow()?.into_owned())),
            Shape::Char => shape.scalar(&self.quoted_cow()?),
            Shape::Bool => {
                for word in ["true", "false"] {
                    if let Some(rest) = self.rest.strip_prefix(word) {
                        self.rest = rest;
                        return shape.scalar(word);
                    }
                }
                Err("expected true or false".into())
            }
            Shape::Int | Shape::Float => {
                let token = self.number()?;
                shape.scalar(token)
            }
            Shape::Maybe(inner) => {
                if let Some(rest) = self.rest.strip_prefix("null") {
                    self.rest = rest;
                    variant("None", vec![])
                } else {
                    variant("Some", vec![self.json(inner)?])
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
                            let val = self.json(item)?;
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
                            values.push(self.json(item)?);
                            self.space();
                            if self.eat(']') {
                                break;
                            }
                            self.expect(',')?;
                        }
                    }
                    checked(V::array(values, Span::default()))
                }
            }
            Shape::Tuple(fields) => variant(TUPLE, self.json_fields(fields)?),
            Shape::Record(name, fields, wire) => {
                self.expect('{')?;
                self.space();
                let mut values = BTreeMap::new();
                // Keys stay unique even when their values are ignored.
                let mut ignored = std::collections::BTreeSet::new();
                if !self.eat('}') {
                    loop {
                        let key = self.quoted_cow()?;
                        match wire.field(&key, fields) {
                            Some((field, shape)) => {
                                if values.contains_key(field) {
                                    return Err(format!("duplicate field {key}"));
                                }
                                self.expect(':')?;
                                let v = self.json(shape).map_err(|e| format!("{key}: {e}"))?;
                                values.insert(field.clone(), v);
                            }
                            None if self.lenient => {
                                if !ignored.insert(key.clone()) {
                                    return Err(format!("duplicate field {key}"));
                                }
                                self.expect(':')?;
                                self.skip().map_err(|e| format!("{key}: {e}"))?;
                            }
                            None => return Err(unknown("field", &key)),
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
                        let value = match wire.default.get(field) {
                            Some(fallback) if !self.require_all => fallback.value()?,
                            _ if self.require_all || !matches!(shape, Shape::Maybe(_)) => {
                                return Err(format!("missing field {}", wire.key(field)));
                            }
                            _ => variant("None", vec![])?,
                        };
                        self.count()?;
                        values.insert(field.clone(), value);
                    }
                }
                checked(V::record(name, values, Span::default()))
            }
            Shape::Variants(tags) => {
                self.expect('{')?;
                let key = self.quoted_cow()?;
                let (tag, fields) = tags
                    .iter()
                    .find(|(tag, _)| short(tag) == key.as_ref())
                    .ok_or_else(|| unknown("variant", &key))?;
                self.expect(':')?;
                let values = self.json_fields(fields)?;
                self.expect('}')?;
                variant(tag, values)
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
                            .ok_or_else(|| unknown("variant", &key))?;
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
                                    return Err(format!("duplicate variant {key}"));
                                }
                                self.expect(':')?;
                                let v =
                                    self.json(value_shape).map_err(|e| format!("{key}: {e}"))?;
                                slots[idx] = Some(v);
                            }
                            None if self.lenient => {
                                if !ignored.insert(key.clone()) {
                                    return Err(format!("duplicate key {key}"));
                                }
                                self.expect(':')?;
                                self.skip().map_err(|e| format!("{key}: {e}"))?;
                            }
                            None => return Err(unknown("variant", &key)),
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
                        None => return Err(format!("missing variant {}", short(&variants[i]))),
                    }
                }
                let layout = crate::value::EnumLayout::new(name.as_str(), variants.clone());
                checked(V::enum_map(layout, values, Span::default()))
            }
        }
    }
}

fn limit(out: &str) -> Data<()> {
    if out.len() > MAX_BYTES {
        Err("output exceeds 4 MiB".into())
    } else {
        Ok(())
    }
}

fn quote(text: &str, out: &mut String) -> Data<()> {
    if text.len() > MAX_BYTES {
        return Err("output exceeds 4 MiB".into());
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

fn write_fields(shapes: &[Shape], values: &[V], out: &mut String, declared: bool) -> Data<()> {
    out.push('[');
    for (i, (shape, v)) in shapes.iter().zip(values).enumerate() {
        if i > 0 {
            out.push(',');
        }
        shape.write(v, out, declared)?;
    }
    out.push(']');
    limit(out)
}

impl Shape {
    pub(crate) fn write_json(&self, value: &V, out: &mut String) -> Data<()> {
        self.write(value, out, false)
    }

    fn write(&self, value: &V, out: &mut String, declared: bool) -> Data<()> {
        match (self, value) {
            (Self::Text, V::Lit(L::String(s))) => quote(s, out)?,
            (Self::Char, V::Lit(L::Char(c))) => {
                let mut buf = [0u8; 4];
                quote(c.encode_utf8(&mut buf), out)?;
            }
            (Self::Bool | Self::Int | Self::Float, _) => number_or_bool(value, out)?,
            (Self::Maybe(inner), V::Variant(_, fields, _)) => {
                if let Some(v) = fields.first() {
                    inner.write(v, out, declared)?;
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
                                return Err("expected finite number or boolean".into());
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
                            item.write(v, out, declared)?;
                        }
                    }
                }
                out.push(']');
            }
            (Self::Tuple(fields), V::Variant(_, values, _)) => {
                write_fields(fields, values, out, declared)?
            }
            (Self::Record(_, fields, wire), V::Record(_, values, _)) => {
                out.push('{');
                if wire.lexical(fields, declared) {
                    // Both maps share the field-name order.
                    for (i, ((key, field), value)) in fields.iter().zip(values.values()).enumerate()
                    {
                        if i > 0 {
                            out.push(',');
                        }
                        quote(key, out)?;
                        out.push(':');
                        field.write(value, out, declared)?;
                    }
                } else if wire.declared(fields, declared) {
                    for (i, field) in wire.order.iter().enumerate() {
                        if i > 0 {
                            out.push(',');
                        }
                        quote(wire.key(field), out)?;
                        out.push(':');
                        fields[field].write(&values[field], out, declared)?;
                    }
                } else if !wire.lexical_order.is_empty() && wire.lexical_order.len() == fields.len()
                {
                    for (i, field) in wire.lexical_order.iter().enumerate() {
                        if i > 0 {
                            out.push(',');
                        }
                        quote(wire.key(field), out)?;
                        out.push(':');
                        fields[field].write(&values[field], out, declared)?;
                    }
                } else {
                    for (i, field) in wire.keys(fields, declared).into_iter().enumerate() {
                        if i > 0 {
                            out.push(',');
                        }
                        quote(wire.key(field), out)?;
                        out.push(':');
                        fields[field].write(&values[field], out, declared)?;
                    }
                }
                out.push('}');
            }
            (Self::Variants(tags), V::Variant(tag, values, _)) => {
                out.push('{');
                quote(short(tag), out)?;
                out.push(':');
                write_fields(&tags[tag], values, out, declared)?;
                out.push('}');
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
                    value_shape.write(val, out, declared)?;
                }
                out.push('}');
            }
            _ => unreachable!("checked shape"),
        }
        limit(out)
    }
}

// CSV preserves the distinction between an absent optional cell (unquoted
// empty) and a present empty string (quoted empty).
impl<'a> Reader<'a> {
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
        let mut seen = std::collections::BTreeSet::new();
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
        let names = self.header(delimiter, None)?;
        let width = names.len();
        let max_rows = 65_536 / width;
        let est_rows = (self.rest.len() / (width * 6).max(8)).clamp(16, max_rows);
        let mut columns: Vec<Vec<V>> = (0..width).map(|_| Vec::with_capacity(est_rows)).collect();
        let mut cells = Vec::with_capacity(width);
        while !self.rest.is_empty() {
            let n = columns[0].len();
            if n >= 65_536 / width {
                return Err("table exceeds 65536 cells".into());
            }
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

    fn csv(
        &mut self,
        shape: &Shape,
        columns: &[(&str, &str)],
        delimiter: char,
        decimal: char,
    ) -> Data<V> {
        let Shape::Array(row) = shape else {
            unreachable!()
        };
        let Shape::Record(name, fields, _) = row.as_ref() else {
            unreachable!()
        };
        let labels = columns
            .iter()
            .map(|&(key, label)| (label, key))
            .collect::<BTreeMap<_, _>>();
        let mut header = Vec::with_capacity(fields.len());
        for label in self.header(delimiter, Some(fields.len()))? {
            let key = labels
                .get(label.as_str())
                .ok_or_else(|| unknown("CSV header", &label))?;
            header.push((label, *key, &fields[*key]));
        }
        let mut rows = vec![];
        let mut cells = Vec::with_capacity(fields.len());
        while !self.rest.is_empty() {
            let index = rows.len() + 2;
            self.row_into(delimiter, Some(fields.len()), &mut cells)
                .map_err(|e| format!("CSV record {index}: {e}"))?;
            let mut values = BTreeMap::new();
            for ((text, quoted), (label, key, ty)) in cells.drain(..).zip(&header) {
                let v = ty
                    .csv_cell(text, quoted, decimal)
                    .map_err(|e| format!("CSV record {index}, {label}: {e}"))?;
                values.insert((*key).to_owned(), v);
            }
            rows.push(checked(V::record(name, values, Span::default()))?);
        }
        checked(V::array(rows, Span::default()))
    }
}

fn cell(s: &str, out: &mut String, delimiter: char, quote: u8) -> Data<()> {
    if s.len() > MAX_BYTES {
        return Err("output exceeds 4 MiB".into());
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

    pub(crate) fn delimiter(self) -> char {
        self.delimiter
    }

    pub(crate) fn quote(self) -> u8 {
        self.quote
    }

    /// Parse exactly one record and its optional CRLF or LF terminator into
    /// `Array[Option[String]]`. The caller strips a leading BOM.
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

/// Assigns each cell position of a record to a field (or to nothing when
/// unknown columns are ignored). Optional fields without a column are None,
/// as for a missing optional JSON key.
struct Plan<'s> {
    record: &'s str,
    slots: Vec<Option<(&'s str, String, &'s Shape)>>,
    absent: Vec<&'s str>,
    exact: bool,
}

impl<'s> Plan<'s> {
    fn new(
        shape: &'s Shape,
        columns: &[(&str, &str)],
        header: Option<&[String]>,
        ignore_unknown: bool,
    ) -> Data<Self> {
        let Shape::Array(row) = shape else {
            unreachable!()
        };
        let Shape::Record(record, fields, _) = row.as_ref() else {
            unreachable!()
        };
        let field = |key: &str| {
            let (key, shape) = fields.get_key_value(key).expect("checked CSV column");
            (key.as_str(), shape)
        };
        let mut slots = Vec::with_capacity(columns.len());
        let mut absent = vec![];
        let Some(header) = header else {
            // Without a header, cells follow declaration order.
            for &(key, label) in columns {
                let (key, ty) = field(key);
                slots.push(Some((key, label.to_owned(), ty)));
            }
            return Ok(Self {
                record,
                slots,
                absent,
                exact: !ignore_unknown,
            });
        };
        if header.is_empty() {
            return Err("missing CSV header".into());
        }
        let labels = columns
            .iter()
            .map(|&(key, label)| (label, key))
            .collect::<BTreeMap<_, _>>();
        let mut seen = std::collections::BTreeSet::new();
        let mut used = std::collections::BTreeSet::new();
        for label in header {
            if label.is_empty() || !seen.insert(label.as_str()) {
                return Err("CSV headers must be nonempty and unique".into());
            }
            match labels.get(label.as_str()) {
                Some(&key) => {
                    let (key, ty) = field(key);
                    used.insert(key);
                    slots.push(Some((key, label.clone(), ty)));
                }
                None if ignore_unknown => slots.push(None),
                None => return Err(unknown("CSV header", label)),
            }
        }
        for &(key, label) in columns {
            let (key, ty) = field(key);
            if used.contains(key) {
                continue;
            }
            if !matches!(ty, Shape::Maybe(_)) {
                return Err(format!("missing CSV column {label:?}"));
            }
            absent.push(key);
        }
        Ok(Self {
            record,
            slots,
            absent,
            exact: true,
        })
    }

    // Errors carry the column label when one cell is at fault.
    fn build(
        &self,
        cells: &mut Vec<(Cow<'_, str>, bool)>,
        decimal: char,
    ) -> Result<V, (Option<&str>, String)> {
        let width = self.slots.len();
        if cells.len() < width || self.exact && cells.len() != width {
            let found = cells.len();
            return Err((None, format!("expected {width} columns, found {found}")));
        }
        let mut values = BTreeMap::new();
        for ((text, quoted), slot) in cells.drain(..).zip(&self.slots) {
            if let Some((key, label, ty)) = slot {
                let v = ty
                    .csv_cell(text, quoted, decimal)
                    .map_err(|e| (Some(label.as_str()), e))?;
                values.insert((*key).to_owned(), v);
            }
        }
        for key in &self.absent {
            let none = variant("None", vec![]).map_err(|e| (None, e))?;
            values.insert((*key).to_owned(), none);
        }
        checked(V::record(self.record, values, Span::default())).map_err(|e| (None, e))
    }
}

impl Reader<'_> {
    fn table(&mut self, shape: &Shape, columns: &[(&str, &str)], options: &Options) -> Data<V> {
        let Dialect { delimiter, quote } = options.dialect;
        self.eat('\u{feff}');
        let mut cells = Vec::new();
        let mut index = 1;
        let header = if options.header {
            if self.rest.is_empty() {
                return Err("missing CSV header".into());
            }
            self.record_into(delimiter, quote, None, RECORD_CELLS, &mut cells)
                .map_err(|e| format!("CSV header: {e}"))?;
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
        let plan = Plan::new(shape, columns, header.as_deref(), options.ignore_unknown)?;
        let mut rows = vec![];
        while !self.rest.is_empty() {
            self.record_into(delimiter, quote, None, RECORD_CELLS, &mut cells)
                .map_err(|e| format!("CSV record {index}: {e}"))?;
            let row =
                plan.build(&mut cells, options.decimal)
                    .map_err(|(label, e)| match label {
                        Some(label) => format!("CSV record {index}, {label}: {e}"),
                        None => format!("CSV record {index}: {e}"),
                    })?;
            rows.push(row);
            index += 1;
        }
        checked(V::array(rows, Span::default()))
    }

    // Every record as cells, the header included. Records are numbered from 1.
    fn records(&mut self, dialect: Dialect) -> Data<V> {
        self.eat('\u{feff}');
        let mut out = vec![];
        let mut cells = Vec::new();
        while !self.rest.is_empty() {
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
    fn csv_cell(&self, text: Cow<'_, str>, quoted: bool, decimal: char) -> Data<V> {
        if let Self::Maybe(inner) = self {
            if text.is_empty() && !quoted {
                variant("None", vec![])
            } else {
                inner
                    .csv_scalar_cow(text, decimal)
                    .and_then(|v| variant("Some", vec![v]))
            }
        } else {
            self.csv_scalar_cow(text, decimal)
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

    fn csv_run(&self, name: &str, args: &[V], columns: &[(&str, &str)]) -> Data<V> {
        match name {
            "Csv.decode_options" => {
                let options = Options::read(&args[1])?;
                return Reader::input(&args[0])?.table(self, columns, &options);
            }
            "Csv.decode_record" => {
                let options = Options::read(&args[2])?;
                return self.decode_record(&args[0], &args[1], columns, &options);
            }
            "Csv.records" => {
                let options = Options::read(&args[1])?;
                return Reader::input(&args[0])?.records(options.dialect);
            }
            "Csv.encode_options" => {
                let options = Options::read(&args[1])?;
                let layout = Layout {
                    delimiter: options.dialect.delimiter,
                    quote: options.dialect.quote,
                    decimal: options.decimal,
                    header: options.header,
                };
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
                Self::write_csv(&args[0], &mut output, columns, layout)?;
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
            return Err("invalid CSV delimiter".into());
        }
        if !matches!(decimal, '.' | ',') {
            return Err("expected '.' or ',' decimal mark".into());
        }
        match name {
            "Csv.columns" => Reader::input(&args[0])?.columns(delimiter),
            "Csv.decode" | "Csv.decode_with" => {
                Reader::input(&args[0])?.csv(self, columns, delimiter, decimal)
            }
            "Csv.encode" | "Csv.encode_with" | "Csv.encode_sorted" => {
                let row_count = match &args[0] {
                    V::Array(rows, _) => rows.len(),
                    _ => 0,
                };
                let cap = row_count
                    .saturating_mul(columns.len())
                    .saturating_mul(8)
                    .min(MAX_BYTES);
                let mut output = String::with_capacity(cap);
                let mut columns = columns.to_vec();
                if name == "Csv.encode_sorted" {
                    columns.sort_unstable();
                }
                let layout = Layout {
                    delimiter,
                    quote: b'"',
                    decimal,
                    header: true,
                };
                Self::write_csv(&args[0], &mut output, &columns, layout)?;
                Ok(string(output))
            }
            _ => unreachable!("checked CSV operation"),
        }
    }

    // One record of cells from `Csv.records` or the `Fs.csv` stream.
    fn decode_record(
        &self,
        header: &V,
        cells: &V,
        columns: &[(&str, &str)],
        options: &Options,
    ) -> Data<V> {
        let (V::Array(names, _), V::Array(values, _)) = (header, cells) else {
            unreachable!("checked CSV record")
        };
        let header = options.header.then(|| {
            names
                .iter()
                .map(|name| match name {
                    V::Lit(L::String(s)) => s.clone(),
                    _ => unreachable!("checked CSV header"),
                })
                .collect::<Vec<_>>()
        });
        let plan = Plan::new(self, columns, header.as_deref(), options.ignore_unknown)?;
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
        plan.build(&mut row, options.decimal)
            .map_err(|(label, e)| match label {
                Some(label) => format!("CSV column {label}: {e}"),
                None => format!("CSV record: {e}"),
            })
    }

    fn write_csv(
        value: &V,
        out: &mut String,
        columns: &[(&str, &str)],
        layout: Layout,
    ) -> Data<()> {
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
            for (i, &(_, label)) in columns.iter().enumerate() {
                if i > 0 {
                    out.push(delimiter);
                }
                cell(label, out, delimiter, quote)?;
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
            let V::Record(_, values, _) = row else {
                unreachable!()
            };
            for (i, &(key, _)) in columns.iter().enumerate() {
                if i > 0 {
                    out.push(delimiter);
                }
                let value = match &values[key] {
                    V::Variant(_, fields, _) => match fields.first() {
                        Some(v) => v,
                        None => continue,
                    },
                    v => v,
                };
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
                        number_or_bool(value, &mut scratch)?;
                        if decimal == ',' && scratch.contains('.') {
                            let replaced = scratch.replace('.', ",");
                            cell(&replaced, out, delimiter, quote)?;
                        } else {
                            cell(&scratch, out, delimiter, quote)?;
                        }
                    }
                }
            }
            out.push_str("\r\n");
            limit(out)?;
        }
        limit(out)
    }
}

#[derive(Clone, Copy)]
struct Layout {
    delimiter: char,
    quote: u8,
    decimal: char,
    header: bool,
}
