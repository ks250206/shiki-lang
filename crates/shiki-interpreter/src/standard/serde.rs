//! `Json.parse_value`, the reader behind `std.serde.parse_json` (ADR 0221).
//! It builds the module's `Value` enum directly, with the messages of the
//! former Shiki implementation and the input and value limits of the typed
//! JSON codec.
use super::{Data, text};
use crate::value::Value as V;
use shiki_syntax::{Fallible, Literal as L, Span, TUPLE};

/// Input bytes and values: the limits of `Json.decode` (`codec.rs`).
pub(crate) const MAX_BYTES: usize = 16 << 20;
pub(crate) const MAX_VALUES: usize = 1 << 20;
/// Arrays and objects nest at most this deep below the top-level value.
const MAX_DEPTH: usize = 64;

pub(crate) fn call(name: &str, args: &[V], span: Span) -> Fallible<V> {
    debug_assert_eq!(name, "Json.parse_value");
    super::result(parse(text(&args[0])), span)
}

/// The variants of `std.serde.Value`, by their linked names.
const NULL: &str = "std::serde::Null";
const BOOL: &str = "std::serde::Bool";
const INT: &str = "std::serde::Int";
const FLOAT: &str = "std::serde::Float";
const TEXT: &str = "std::serde::Text";
const LIST: &str = "std::serde::List";
const OBJECT: &str = "std::serde::Object";

fn variant(tag: &str, field: Option<V>) -> Data<V> {
    let fields = field.into_iter().collect();
    V::variant(tag, fields, Span::default()).map_err(|d| d.message)
}

pub(crate) fn parse(input: &str) -> Data<V> {
    if input.len() > MAX_BYTES {
        return Err("JSON input exceeds 16 MiB".into());
    }
    let mut reader = Reader {
        text: input,
        remaining: MAX_VALUES,
    };
    let (value, next) = reader.value(0, 0)?;
    if reader.space(next) != input.len() {
        return Err("trailing characters after JSON value".into());
    }
    Ok(value)
}

struct Reader<'a> {
    text: &'a str,
    remaining: usize,
}

impl Reader<'_> {
    fn byte(&self, i: usize) -> Option<u8> {
        self.text.as_bytes().get(i).copied()
    }

    fn space(&self, mut i: usize) -> usize {
        while matches!(self.byte(i), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            i += 1;
        }
        i
    }

    fn digits(&self, mut i: usize) -> usize {
        while self.byte(i).is_some_and(|b| b.is_ascii_digit()) {
            i += 1;
        }
        i
    }

    fn literal(&self, i: usize, word: &str, value: V) -> Data<(V, usize)> {
        let end = i + word.len();
        if self.text.as_bytes().get(i..end) == Some(word.as_bytes()) {
            Ok((value, end))
        } else {
            Err("invalid literal".into())
        }
    }

    fn value(&mut self, start: usize, depth: usize) -> Data<(V, usize)> {
        if depth > MAX_DEPTH {
            return Err("JSON nesting limit exceeded".into());
        }
        let i = self.space(start);
        let Some(c) = self.byte(i) else {
            return Err("unexpected end of JSON input".into());
        };
        self.remaining = self.remaining.checked_sub(1).ok_or("too many values")?;
        match c {
            b'n' => self.literal(i, "null", variant(NULL, None)?),
            b't' => self.literal(i, "true", variant(BOOL, Some(V::Lit(L::Bool(true))))?),
            b'f' => self.literal(i, "false", variant(BOOL, Some(V::Lit(L::Bool(false))))?),
            b'"' => {
                let (s, next) = self.string(i)?;
                Ok((variant(TEXT, Some(V::Lit(L::String(s.into()))))?, next))
            }
            b'[' => self.list(i, depth),
            b'{' => self.object(i, depth),
            b'-' | b'0'..=b'9' => self.number(i),
            _ => Err("unexpected character in JSON input".into()),
        }
    }

    fn list(&mut self, i: usize, depth: usize) -> Data<(V, usize)> {
        let mut cur = self.space(i + 1);
        let mut items = vec![];
        if self.byte(cur) != Some(b']') {
            loop {
                let (item, next) = self.value(cur, depth + 1)?;
                items.push(item);
                cur = self.space(next);
                match self.byte(cur) {
                    None => return Err("unterminated JSON array".into()),
                    Some(b']') => break,
                    Some(b',') => cur += 1,
                    Some(_) => return Err("expected ',' or ']' in JSON array".into()),
                }
            }
        }
        let list = V::array(items, Span::default()).map_err(|d| d.message)?;
        Ok((variant(LIST, Some(list))?, cur + 1))
    }

    fn object(&mut self, i: usize, depth: usize) -> Data<(V, usize)> {
        let mut cur = self.space(i + 1);
        let mut entries = vec![];
        if self.byte(cur) != Some(b'}') {
            let mut keys: Vec<String> = vec![];
            loop {
                let (key, after_key) = self.string(self.space(cur))?;
                cur = self.space(after_key);
                if self.byte(cur) != Some(b':') {
                    return Err("expected ':' after object key".into());
                }
                let (value, next) = self.value(cur + 1, depth + 1)?;
                keys.push(key);
                entries.push(value);
                cur = self.space(next);
                match self.byte(cur) {
                    None => return Err("unterminated JSON object".into()),
                    Some(b'}') => break,
                    Some(b',') => cur += 1,
                    Some(_) => return Err("expected ',' or '}' in JSON object".into()),
                }
            }
            // The first key, in document order, that repeats an earlier one.
            let mut seen = std::collections::HashSet::with_capacity(keys.len());
            if let Some(key) = keys.iter().find(|k| !seen.insert(k.as_str())) {
                return Err(format!("duplicate JSON object key: {key}"));
            }
            entries = keys
                .into_iter()
                .zip(entries)
                .map(|(key, value)| {
                    let key = V::Lit(L::String(key.into()));
                    V::variant(TUPLE, vec![key, value], Span::default()).map_err(|d| d.message)
                })
                .collect::<Data<_>>()?;
        }
        let object = V::array(entries, Span::default()).map_err(|d| d.message)?;
        Ok((variant(OBJECT, Some(object))?, cur + 1))
    }

    fn number(&mut self, i: usize) -> Data<(V, usize)> {
        let mut end = i;
        if self.byte(end) == Some(b'-') {
            end += 1;
            if !self.byte(end).is_some_and(|b| b.is_ascii_digit()) {
                return Err("invalid JSON number".into());
            }
        }
        if self.byte(end) == Some(b'0') {
            end += 1;
            if self.byte(end).is_some_and(|b| b.is_ascii_digit()) {
                return Err("leading zero in JSON number".into());
            }
        } else {
            end = self.digits(end);
        }
        let mut float = false;
        if self.byte(end) == Some(b'.') {
            float = true;
            end += 1;
            if !self.byte(end).is_some_and(|b| b.is_ascii_digit()) {
                return Err("invalid fractional JSON number".into());
            }
            end = self.digits(end);
        }
        if matches!(self.byte(end), Some(b'e' | b'E')) {
            float = true;
            end += 1;
            if matches!(self.byte(end), Some(b'+' | b'-')) {
                end += 1;
            }
            if !self.byte(end).is_some_and(|b| b.is_ascii_digit()) {
                return Err("invalid exponent in JSON number".into());
            }
            end = self.digits(end);
        }
        let token = &self.text[i..end];
        // An integer beyond Int reads as a Float, as before.
        if !float && let Ok(n) = token.parse::<i64>() {
            return Ok((variant(INT, Some(V::Lit(L::Int(n))))?, end));
        }
        let f: f64 = token.parse().map_err(|_| "invalid JSON number")?;
        if !f.is_finite() {
            return Err("invalid JSON number".into());
        }
        Ok((variant(FLOAT, Some(V::Lit(L::Float(f))))?, end))
    }

    /// A string at `start` and the position after its closing quote. The
    /// closing quote is found first, so an unterminated string is reported
    /// before an invalid escape in it.
    fn string(&self, start: usize) -> Data<(String, usize)> {
        if self.byte(start) != Some(b'"') {
            return Err("expected opening quote".into());
        }
        let bytes = self.text.as_bytes();
        let mut i = start + 1;
        let mut plain = true;
        while i < bytes.len() {
            match bytes[i] {
                b'"' => {
                    let body = &self.text[start + 1..i];
                    let s = if plain {
                        body.to_owned()
                    } else {
                        unescape(body, start + 1)?
                    };
                    return Ok((s, i + 1));
                }
                b'\\' => {
                    plain = false;
                    i += 2;
                    continue;
                }
                b if b < 0x20 => plain = false,
                _ => {}
            }
            i += 1;
        }
        Err("unterminated JSON string".into())
    }
}

/// The body of a string with escapes or control characters, which starts
/// at byte `base` of the document. The messages are the typed codec's
/// (`Json.decode`), at the byte after the character that ends the escape.
fn unescape(body: &str, base: usize) -> Data<String> {
    let mut out = String::with_capacity(body.len());
    type Chars<'a> = std::iter::Peekable<std::str::CharIndices<'a>>;
    let mut chars = body.char_indices().peekable();
    // The next character and the byte after it; past the body, the closing
    // quote's, which ends a short escape.
    let at = |chars: &mut Chars<'_>| {
        let next = chars.next();
        let end = next.map_or(body.len() + 1, |(i, c)| i + c.len_utf8());
        (next.map(|(_, c)| c), base + end)
    };
    let fail = |end: usize, message: &str| format!("JSON byte {end}: {message}");
    let hex = |chars: &mut Chars<'_>| -> Data<u32> {
        let mut n = 0;
        for _ in 0..4 {
            let (c, end) = at(chars);
            match c.and_then(|c| c.to_digit(16)) {
                Some(d) => n = n * 16 + d,
                None => return Err(fail(end, "invalid unicode escape")),
            }
        }
        Ok(n)
    };
    while let Some((i, c)) = chars.next() {
        let end = base + i + c.len_utf8();
        let c = match c {
            '\\' => match at(&mut chars) {
                (Some(c @ ('"' | '\\' | '/')), _) => c,
                (Some('b'), _) => '\x08',
                (Some('f'), _) => '\x0c',
                (Some('n'), _) => '\n',
                (Some('r'), _) => '\r',
                (Some('t'), _) => '\t',
                (Some('u'), _) => {
                    let mut n = hex(&mut chars)?;
                    if (0xd800..=0xdbff).contains(&n) {
                        for expected in ['\\', 'u'] {
                            match chars.peek() {
                                Some(&(_, c)) if c == expected => {
                                    chars.next();
                                }
                                Some(&(i, _)) => {
                                    return Err(fail(base + i, "missing low surrogate"));
                                }
                                None => {
                                    return Err(fail(base + body.len(), "missing low surrogate"));
                                }
                            }
                        }
                        let low = hex(&mut chars)?;
                        if !(0xdc00..=0xdfff).contains(&low) {
                            let end = chars.peek().map_or(body.len(), |&(i, _)| i);
                            return Err(fail(base + end, "invalid low surrogate"));
                        }
                        n = 0x10000 + (n - 0xd800) * 1024 + (low - 0xdc00);
                    }
                    match char::from_u32(n) {
                        Some(c) => c,
                        None => {
                            let end = chars.peek().map_or(body.len(), |&(i, _)| i);
                            return Err(fail(base + end, "invalid unicode scalar"));
                        }
                    }
                }
                (_, end) => return Err(fail(end, "invalid string escape")),
            },
            '\0'..='\x1f' => return Err(fail(end, "unescaped control character")),
            c => c,
        };
        out.push(c);
    }
    Ok(out)
}
