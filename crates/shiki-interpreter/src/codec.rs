//! Shared by the interpreter and standalone targets. Read directly into a
//! checked shape, never through a dynamically typed intermediate object.
use crate::value::Value as V;
use shiki_syntax::{Fallible, Literal as L, Span, TUPLE};
use std::collections::BTreeMap;
use std::fmt::Write;

const MAX_BYTES: usize = 4 * 1024 * 1024;
const MAX_VALUES: usize = 262144;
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
    Record(String, BTreeMap<String, Self>),
    Variants(BTreeMap<String, Vec<Self>>),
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
    pub fn run(&self, name: &str, input: &V, span: Span) -> Fallible<V> {
        self.run_args(name, std::slice::from_ref(input), &[], span)
    }
    pub fn run_args(
        &self,
        name: &str,
        args: &[V],
        columns: &[(&str, &str)],
        span: Span,
    ) -> Fallible<V> {
        let result = match name {
            "Json.encode" => {
                let mut output = String::new();
                self.write_json(&args[0], &mut output)
                    .map(|()| string(output))
            }
            "Json.decode" => Reader::input(&args[0]).and_then(|mut r| r.document(self)),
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
        self.rest = self.rest.trim_start_matches([' ', '\n', '\r', '\t']);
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
    fn quoted(&mut self) -> Data<String> {
        self.expect('"')?;
        let mut s = String::new();
        loop {
            let c = match self.next()? {
                '"' => return Ok(s),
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
    fn digits(&mut self) -> Data<()> {
        let start = self.rest.len();
        self.rest = self.rest.trim_start_matches(|c: char| c.is_ascii_digit());
        if self.rest.len() == start {
            return Err("expected decimal digits".into());
        }
        Ok(())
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
            Shape::Text | Shape::Char => shape.scalar(&self.quoted()?),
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
                shape.scalar(&start[..start.len() - self.rest.len()])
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
            Shape::Tuple(fields) => variant(TUPLE, self.json_fields(fields)?),
            Shape::Record(name, fields) => {
                self.expect('{')?;
                self.space();
                let mut values = BTreeMap::new();
                if !self.eat('}') {
                    loop {
                        let key = self.quoted()?;
                        let field = fields.get(&key).ok_or_else(|| unknown("field", &key))?;
                        if values.contains_key(&key) {
                            return Err(format!("duplicate field {key}"));
                        }
                        self.expect(':')?;
                        let v = self.json(field).map_err(|e| format!("{key}: {e}"))?;
                        values.insert(key, v);
                        self.space();
                        if self.eat('}') {
                            break;
                        }
                        self.expect(',')?;
                    }
                }
                for (key, field) in fields {
                    if !values.contains_key(key) {
                        if self.require_all || !matches!(field, Shape::Maybe(_)) {
                            return Err(format!("missing field {key}"));
                        }
                        self.count()?;
                        values.insert(key.clone(), variant("None", vec![])?);
                    }
                }
                checked(V::record(name, values, Span::default()))
            }
            Shape::Variants(tags) => {
                self.expect('{')?;
                let key = self.quoted()?;
                let (tag, fields) = tags
                    .iter()
                    .find(|(tag, _)| short(tag) == key)
                    .ok_or_else(|| unknown("variant", &key))?;
                self.expect(':')?;
                let values = self.json_fields(fields)?;
                self.expect('}')?;
                variant(tag, values)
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
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\0'..='\x1f' => write!(out, "\\u{:04x}", c as u32).unwrap(),
            _ => out.push(c),
        }
        limit(out)?;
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

fn write_fields(shapes: &[Shape], values: &[V], out: &mut String) -> Data<()> {
    out.push('[');
    for (i, (shape, v)) in shapes.iter().zip(values).enumerate() {
        if i > 0 {
            out.push(',');
        }
        shape.write_json(v, out)?;
    }
    out.push(']');
    limit(out)
}

impl Shape {
    pub(crate) fn write_json(&self, value: &V, out: &mut String) -> Data<()> {
        match (self, value) {
            (Self::Text, V::Lit(L::String(s))) => quote(s, out)?,
            (Self::Char, V::Lit(L::Char(c))) => quote(&c.to_string(), out)?,
            (Self::Bool | Self::Int | Self::Float, _) => number_or_bool(value, out)?,
            (Self::Maybe(inner), V::Variant(_, fields, _)) => {
                if let Some(v) = fields.first() {
                    inner.write_json(v, out)?;
                } else {
                    out.push_str("null");
                }
            }
            (Self::Array(item), V::Array(values, _)) => {
                out.push('[');
                for (i, v) in values.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    item.write_json(v, out)?;
                }
                out.push(']');
            }
            (Self::Tuple(fields), V::Variant(_, values, _)) => write_fields(fields, values, out)?,
            (Self::Record(_, fields), V::Record(_, values, _)) => {
                out.push('{');
                for (i, (key, field)) in fields.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    quote(key, out)?;
                    out.push(':');
                    field.write_json(&values[key], out)?;
                }
                out.push('}');
            }
            (Self::Variants(tags), V::Variant(tag, values, _)) => {
                out.push('{');
                quote(short(tag), out)?;
                out.push(':');
                write_fields(&tags[tag], values, out)?;
                out.push('}');
            }
            _ => unreachable!("checked shape"),
        }
        limit(out)
    }
}

// CSV preserves the distinction between an absent optional cell (unquoted
// empty) and a present empty string (quoted empty).
impl Reader<'_> {
    fn row(&mut self, delimiter: char, width: Option<usize>) -> Data<Vec<(String, bool)>> {
        let mut row = vec![];
        loop {
            if row.len() == width.unwrap_or(64) {
                return Err("too many columns".into());
            }
            self.count()?;
            let quoted = self.eat('"');
            let mut value = String::new();
            if quoted {
                loop {
                    let c = self.next()?;
                    if c == '"' && !self.eat('"') {
                        break;
                    }
                    value.push(c);
                }
            } else {
                let end = self
                    .rest
                    .find([delimiter, '\r', '\n', '"'])
                    .unwrap_or(self.rest.len());
                value.push_str(&self.rest[..end]);
                self.rest = &self.rest[end..];
            }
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
        Ok(row)
    }

    fn header(&mut self, delimiter: char, width: Option<usize>) -> Data<Vec<String>> {
        self.eat('\u{feff}');
        if self.rest.is_empty() {
            return Err("missing CSV header".into());
        }
        let mut names = vec![];
        let mut seen = std::collections::BTreeSet::new();
        for (name, _) in self
            .row(delimiter, width)
            .map_err(|e| format!("CSV header: {e}"))?
        {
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
        let mut columns = vec![Vec::new(); width];
        while !self.rest.is_empty() {
            let n = columns[0].len();
            if n >= 65_536 / width {
                return Err("table exceeds 65536 cells".into());
            }
            let cells = self
                .row(delimiter, Some(width))
                .map_err(|e| format!("CSV record {}: {e}", n + 2))?;
            for ((value, quoted), column) in cells.into_iter().zip(&mut columns) {
                column.push(if value.is_empty() && !quoted {
                    variant("None", vec![])?
                } else {
                    variant("Some", vec![string(value)])?
                });
            }
        }
        let mut pairs = vec![];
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
        let Shape::Record(name, fields) = row.as_ref() else {
            unreachable!()
        };
        let labels = columns
            .iter()
            .map(|&(key, label)| (label, key))
            .collect::<BTreeMap<_, _>>();
        let mut header = vec![];
        for label in self.header(delimiter, Some(fields.len()))? {
            let key = labels
                .get(label.as_str())
                .ok_or_else(|| unknown("CSV header", &label))?;
            header.push((label, *key, &fields[*key]));
        }
        let mut rows = vec![];
        while !self.rest.is_empty() {
            let index = rows.len() + 2;
            let cells = self
                .row(delimiter, Some(fields.len()))
                .map_err(|e| format!("CSV record {index}: {e}"))?;
            let mut values = BTreeMap::new();
            for ((text, quoted), (label, key, ty)) in cells.into_iter().zip(&header) {
                let cell = if let Shape::Maybe(inner) = ty {
                    if text.is_empty() && !quoted {
                        variant("None", vec![])
                    } else {
                        inner
                            .csv_scalar(&text, decimal)
                            .and_then(|v| variant("Some", vec![v]))
                    }
                } else {
                    ty.csv_scalar(&text, decimal)
                };
                let v = cell.map_err(|e| format!("CSV record {index}, {label}: {e}"))?;
                values.insert((*key).to_owned(), v);
            }
            rows.push(checked(V::record(name, values, Span::default()))?);
        }
        checked(V::array(rows, Span::default()))
    }
}

fn cell(s: &str, out: &mut String, delimiter: char) -> Data<()> {
    if s.len() > MAX_BYTES {
        return Err("output exceeds 4 MiB".into());
    }
    if s.is_empty() || s.starts_with('\u{feff}') || s.contains([delimiter, '"', '\r', '\n']) {
        out.push('"');
        for c in s.chars() {
            if c == '"' {
                out.push('"');
            }
            out.push(c);
            limit(out)?;
        }
        out.push('"');
    } else {
        out.push_str(s);
    }
    limit(out)
}

impl Shape {
    fn csv_scalar(&self, text: &str, decimal: char) -> Data<V> {
        if decimal == ',' && matches!(self, Self::Float) {
            if text.contains('.') {
                return Err("expected decimal comma".into());
            }
            return self.scalar(&text.replace(',', "."));
        }
        self.scalar(text)
    }

    fn csv_run(&self, name: &str, args: &[V], columns: &[(&str, &str)]) -> Data<V> {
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
                let mut output = String::new();
                let mut columns = columns.to_vec();
                if name == "Csv.encode_sorted" {
                    columns.sort_unstable();
                }
                Self::write_csv(&args[0], &mut output, &columns, delimiter, decimal)?;
                Ok(string(output))
            }
            _ => unreachable!("checked CSV operation"),
        }
    }

    fn write_csv(
        value: &V,
        out: &mut String,
        columns: &[(&str, &str)],
        delimiter: char,
        decimal: char,
    ) -> Data<()> {
        let V::Array(rows, _) = value else {
            unreachable!()
        };
        for (i, &(_, label)) in columns.iter().enumerate() {
            if i > 0 {
                out.push(delimiter);
            }
            cell(label, out, delimiter)?;
        }
        out.push_str("\r\n");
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
                    V::Lit(L::String(s)) => cell(s, out, delimiter)?,
                    V::Lit(L::Char(c)) => cell(&c.to_string(), out, delimiter)?,
                    _ => {
                        let mut text = String::new();
                        number_or_bool(value, &mut text)?;
                        if decimal == ',' {
                            text = text.replace('.', ",");
                        }
                        cell(&text, out, delimiter)?;
                    }
                }
            }
            out.push_str("\r\n");
            limit(out)?;
        }
        limit(out)
    }
}
