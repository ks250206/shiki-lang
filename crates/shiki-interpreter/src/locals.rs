//! The local variables a debugger shows (`shiki debug`).
//!
//! A snapshot renders on demand, so an expression the debugger does not stop
//! at costs nothing. Both renderings are bounded: a local can hold millions
//! of elements, and the debugger may show it once per expression.

use crate::value::{Fields, QUANTITY, QUANTITY_F32, Value, exact_kind};
use serde_json::{Map, Value as Json, json};
use shiki_syntax::{Literal, Numeric, TUPLE, variant_name};
use std::collections::BTreeMap;
use std::fmt::{self, Write};

/// Characters of one string.
const TEXT: usize = 120;
/// Characters of one compound value written as text.
const LINE: usize = 400;
/// Elements, entries or fields shown at each level.
const ITEMS: usize = 100;
/// Levels of nesting shown.
const DEPTH: usize = 16;
/// Values shown in one local.
const NODES: usize = 2000;
/// The key that counts what a bound left out. No Shiki name contains `@`.
const OMITTED: &str = "@omitted";

/// The bindings in scope at one expression, innermost last.
pub struct Locals<'a>(pub(crate) &'a [crate::eval::ScopeFrame]);

impl Locals<'_> {
    fn collect<T>(&self, render: impl Fn(&Value) -> T) -> BTreeMap<String, T> {
        let mut visible = BTreeMap::new();
        for frame in self.0 {
            // An inner binding replaces the outer one it shadows.
            frame.for_each(|name, value| {
                visible.insert(name.to_owned(), render(value));
            });
        }
        visible
    }

    /// Each local as Shiki prints it.
    pub fn text(&self) -> BTreeMap<String, String> {
        self.collect(|value| scalar(value).unwrap_or_else(|| line(value)))
    }

    /// Each local as JSON. A scalar is its text (`"41"`), and a compound
    /// value has the structure `Json.encode` gives it: arrays for sequences
    /// and tuples, objects for structs and maps, and `{"Variant": [..]}`
    /// for enums.
    pub fn json(&self) -> BTreeMap<String, Json> {
        self.collect(|value| match scalar(value) {
            Some(text) => Json::String(text),
            None => {
                let mut nodes = NODES;
                structure(value, DEPTH, &mut nodes)
            }
        })
    }
}

fn scalar(value: &Value) -> Option<String> {
    match value {
        Value::Lit(Literal::String(s)) => {
            Some(format!("{:?}", s.chars().take(TEXT).collect::<String>()))
        }
        Value::Lit(_) => Some(value.to_string()),
        _ => None,
    }
}

/// A writer that stops the value's own formatter at the bound.
struct Bounded {
    text: String,
    left: usize,
}

impl Write for Bounded {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        for c in s.chars() {
            if self.left == 0 {
                self.text.push('…');
                return Err(fmt::Error);
            }
            self.left -= 1;
            self.text.push(c);
        }
        Ok(())
    }
}

fn line(value: &Value) -> String {
    let mut out = Bounded {
        text: String::new(),
        left: LINE,
    };
    let _ = write!(out, "{value}");
    out.text
}

fn string(text: &str) -> Json {
    match text.char_indices().nth(TEXT) {
        Some((end, _)) => Json::String(format!("{}…", &text[..end])),
        None => Json::String(text.to_owned()),
    }
}

fn float(x: f64) -> Json {
    // JSON has no NaN and no infinity.
    serde_json::Number::from_f64(x).map_or_else(|| Json::String(x.to_string()), Json::Number)
}

fn sequence(
    len: usize,
    items: impl Iterator<Item = Value>,
    depth: usize,
    nodes: &mut usize,
) -> Json {
    let mut out = vec![];
    for item in items.take(ITEMS) {
        if *nodes == 0 {
            break;
        }
        out.push(structure(&item, depth, nodes));
    }
    if out.len() < len {
        out.push(json!({OMITTED: len - out.len()}));
    }
    Json::Array(out)
}

fn object<'a>(
    len: usize,
    entries: impl Iterator<Item = (String, &'a Value)>,
    depth: usize,
    nodes: &mut usize,
) -> Json {
    let mut out = Map::new();
    for (key, value) in entries.take(ITEMS) {
        if *nodes == 0 {
            break;
        }
        out.insert(key, structure(value, depth, nodes));
    }
    if out.len() < len {
        let left = len - out.len();
        out.insert(OMITTED.to_owned(), json!(left));
    }
    Json::Object(out)
}

fn record(fields: &Fields, depth: usize, nodes: &mut usize) -> Json {
    // A newtype is its value, and a tuple struct is its values in order.
    if fields.len() == 1
        && let Some(inner) = fields.get("@inner")
    {
        return structure(inner, depth, nodes);
    }
    if fields.contains_key("0") {
        let items = (0..fields.len()).filter_map(|i| fields.get(&i.to_string()).cloned());
        return sequence(fields.len(), items, depth, nodes);
    }
    let entries = fields.written().map(|(name, v)| (name.to_owned(), v));
    object(fields.len(), entries, depth, nodes)
}

fn structure(value: &Value, depth: usize, nodes: &mut usize) -> Json {
    *nodes = nodes.saturating_sub(1);
    match value {
        Value::Lit(literal) => {
            return match literal {
                Literal::Unit => Json::Null,
                Literal::Int(n) => json!(n),
                Literal::Fixed(n) => {
                    let text = n.to_string();
                    text.parse::<i64>()
                        .map(Json::from)
                        .or_else(|_| text.parse::<u64>().map(Json::from))
                        .unwrap_or(Json::String(text))
                }
                Literal::Narrow(dtype, x) => float(dtype.shortest(*x)),
                Literal::Float(x) => float(*x),
                Literal::Bool(b) => json!(b),
                Literal::String(s) => string(s),
                Literal::Char(c) => json!(c.to_string()),
            };
        }
        Value::Tracked(x, _) => return float(*x),
        Value::StrView(v) => return string(v.as_str()),
        _ => {}
    }
    let Some(depth) = depth.checked_sub(1) else {
        return json!({OMITTED: 1});
    };
    match value {
        Value::Array(xs, _) => sequence(xs.len(), (0..xs.len()).map(|i| xs.item(i)), depth, nodes),
        Value::Slice(w, _) => sequence(w.len(), w.items(), depth, nodes),
        Value::Queue(queue, _) if queue.is_heap() => {
            sequence(queue.len(), queue.priority_order(), depth, nodes)
        }
        Value::Queue(queue, _) => {
            let items = (0..queue.len()).filter_map(|i| queue.get(i));
            sequence(queue.len(), items, depth, nodes)
        }
        Value::Soa(soa, _) => {
            let rows = (0..soa.len()).filter_map(|i| soa.row(i, Default::default()).ok());
            sequence(soa.len(), rows, depth, nodes)
        }
        Value::Set(set) => sequence(set.len(), set.iter().map(|k| k.value()), depth, nodes),
        Value::EnumSet(set) => Json::Array(
            set.iter_indices()
                .into_iter()
                .map(|i| json!(variant_name(&set.layout.variants[i])))
                .collect(),
        ),
        // JSON keys are strings: a key of another type is its text.
        Value::Map(map, _) => {
            let entries = map.iter().map(|(k, v)| {
                let key = k.value();
                let key = match &key {
                    Value::Lit(Literal::String(s)) => s.to_string(),
                    key => line(key),
                };
                (key, v)
            });
            object(map.len(), entries, depth, nodes)
        }
        Value::EnumMap(map, _) => {
            let entries = map.layout.variants.iter().zip(&map.values);
            object(
                map.values.len(),
                entries.map(|(tag, v)| (variant_name(tag).to_owned(), v)),
                depth,
                nodes,
            )
        }
        Value::Data(data) => match &data.spec {
            Numeric::Tensor(..) => {
                let values = data.values.iter().map(|x| Value::Lit(Literal::Float(*x)));
                json!({
                    "type": data.spec.to_string(),
                    "values": sequence(data.values.len(), values, depth, nodes),
                })
            }
            _ => Json::String(line(value)),
        },
        Value::Variant(tag, args, _) if tag == TUPLE => {
            sequence(args.len(), args.iter().cloned(), depth, nodes)
        }
        Value::Variant(tag, args, _) => {
            let payload = match (tag.fields(), &args[..]) {
                (Some(fields), _) => object(
                    fields.len(),
                    fields
                        .iter()
                        .map(|(slot, name)| (name.clone(), &args[*slot])),
                    depth,
                    nodes,
                ),
                // A struct-like variant holds one hidden struct `E@V`.
                (None, [Value::Record(name, fields, _)]) if hidden(name) => {
                    record(fields, depth, nodes)
                }
                _ => sequence(args.len(), args.iter().cloned(), depth, nodes),
            };
            json!({variant_name(tag): payload})
        }
        Value::Record(name, fields, _) if !builtin(name) => record(fields, depth, nodes),
        // Numbers with their own notation, and values without a structure
        // to show: functions, iterators, cells and handles.
        Value::Record(..)
        | Value::NamedFn(_)
        | Value::Handle(..)
        | Value::Closure(..)
        | Value::Cell(_)
        | Value::Iterator(..)
        | Value::Lit(_)
        | Value::Tracked(..)
        | Value::StrView(_) => Json::String(line(value)),
    }
}

fn hidden(record: &str) -> bool {
    !builtin(record)
        && record
            .rsplit("::")
            .next()
            .is_some_and(|name| name.contains('@'))
}

/// Records of the implementation that print in a notation of their own.
fn builtin(name: &str) -> bool {
    exact_kind(name).is_some()
        || name.starts_with(QUANTITY)
        || name.starts_with(QUANTITY_F32)
        || name == "@ComplexQuantity"
        || name.starts_with("<prelude>::")
        || name.starts_with("std::wasmgc_prelude::")
}
