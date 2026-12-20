//! Zero-copy views (ADR 0252). A `Slice[T]` reads the items `lo..hi` of an
//! `Array[T]`'s storage and a `StrView` the bytes `lo..hi` of a `String`'s
//! text. Making a view, narrowing it, trimming it or splitting it copies no
//! item and no byte: the view shares the storage of the value it was made
//! from and keeps only the bounds. `to_array` and `to_string` make the copy
//! a program asks for.

use crate::array::Buffer;
use crate::value::{Source, Value};
use shiki_syntax::{Diagnostic, Fallible, Literal, Span, Text};
use std::sync::Arc;

/// The items `lo..hi` of an array's storage: the payload of `Slice[T]`.
#[derive(Clone)]
pub struct Window {
    pub buffer: Buffer,
    pub lo: usize,
    pub hi: usize,
}

impl Window {
    pub fn whole(buffer: Buffer) -> Self {
        let hi = buffer.len();
        Self { buffer, lo: 0, hi }
    }

    pub fn len(&self) -> usize {
        self.hi - self.lo
    }

    pub fn is_empty(&self) -> bool {
        self.lo == self.hi
    }

    /// The item at `i`, which the caller checked is below `len()`.
    pub fn item(&self, i: usize) -> Value {
        self.buffer.item(self.lo + i)
    }

    pub fn items(&self) -> impl DoubleEndedIterator<Item = Value> + '_ {
        (self.lo..self.hi).map(|i| self.buffer.item(i))
    }

    /// The items `lo..hi` of this window, which the caller checked.
    pub fn sub(&self, lo: usize, hi: usize) -> Self {
        Self {
            buffer: self.buffer.clone(),
            lo: self.lo + lo,
            hi: self.lo + hi,
        }
    }

    /// The items as an array's storage. A window over the whole storage
    /// shares it; any other copies its items.
    pub fn to_buffer(&self) -> Buffer {
        if self.lo == 0 && self.hi == self.buffer.len() {
            return self.buffer.clone();
        }
        match &self.buffer {
            Buffer::Bytes(d) => Buffer::Bytes(Arc::new(d.slice(self.lo, self.hi))),
            Buffer::Dense(p) => p.slice(self.lo..self.hi),
            Buffer::Packed(p) => Buffer::packed(p.kind, p.data[self.lo..self.hi].to_vec()),
            Buffer::Values(v) => Buffer::Values(Arc::new(v[self.lo..self.hi].to_vec())),
            Buffer::Nullable(n) => {
                Buffer::Values(Arc::new((self.lo..self.hi).map(|i| n.item(i)).collect()))
            }
        }
    }

    pub fn same(&self, other: &Self) -> bool {
        self.len() == other.len() && self.items().zip(other.items()).all(|(a, b)| a == b)
    }
}

/// The bytes `byte_lo..byte_hi` of a text: the payload of `StrView`. It
/// also keeps the char offset of its start and its length in chars, so
/// `len()` is O(1) and `v[i]` reuses the cached position of the text it
/// views (ADR 0227). Offsets are 32-bit, so a view keeps `Value` at its
/// size; a text over 4 GiB cannot be viewed (SHK-R007).
#[derive(Clone)]
pub struct TextView {
    text: Text,
    byte_lo: u32,
    byte_hi: u32,
    char_lo: u32,
    chars: u32,
}

impl TextView {
    /// A view of all of `text`.
    pub fn whole(text: Text, span: Span) -> Fallible<Self> {
        let bytes = text.len();
        let Ok(byte_hi) = u32::try_from(bytes) else {
            return Err(Diagnostic::new(
                "SHK-R007",
                span,
                format!("a StrView covers at most 4 GiB of text; this text has {bytes} bytes"),
            ));
        };
        let chars = text.char_len() as u32;
        Ok(Self {
            text,
            byte_lo: 0,
            byte_hi,
            char_lo: 0,
            chars,
        })
    }

    pub fn as_str(&self) -> &str {
        &self.text.as_str()[self.byte_lo as usize..self.byte_hi as usize]
    }

    /// The length in chars.
    pub fn len(&self) -> usize {
        self.chars as usize
    }

    pub fn is_empty(&self) -> bool {
        self.chars == 0
    }

    fn ascii(&self) -> bool {
        self.chars == self.byte_hi - self.byte_lo
    }

    /// The char at index `i`.
    pub fn char_at(&self, i: usize) -> Option<char> {
        if i >= self.len() {
            return None;
        }
        if self.ascii() {
            return Some(char::from(self.as_str().as_bytes()[i]));
        }
        self.text.char_at(self.char_lo as usize + i)
    }

    /// The chars `lo..hi`, if `lo <= hi <= len()`.
    pub fn chars(&self, lo: usize, hi: usize) -> Option<Self> {
        if lo > hi || hi > self.len() {
            return None;
        }
        let (a, b) = if self.ascii() {
            let start = self.byte_lo as usize;
            (start + lo, start + hi)
        } else {
            let start = self.char_lo as usize;
            (
                self.text.byte_offset(start + lo)?,
                self.text.byte_offset(start + hi)?,
            )
        };
        Some(Self {
            text: self.text.clone(),
            byte_lo: a as u32,
            byte_hi: b as u32,
            char_lo: self.char_lo + lo as u32,
            chars: (hi - lo) as u32,
        })
    }

    /// The view of `part`, a part of `self.as_str()`.
    fn part(&self, part: &str) -> Self {
        Parts::new(self).take(part)
    }

    /// A `String` with the text of the view. A view of a whole text shares
    /// it; any other copies its bytes.
    pub fn to_text(&self) -> Text {
        if self.byte_lo == 0 && self.byte_hi as usize == self.text.len() {
            return self.text.clone();
        }
        Text::from(self.as_str())
    }
}

/// Views of parts of one view, taken left to right, which count the chars
/// before each part once in all.
struct Parts<'a> {
    view: &'a TextView,
    text: &'a str,
    byte: usize,
    chars: usize,
}

impl<'a> Parts<'a> {
    fn new(view: &'a TextView) -> Self {
        Self {
            view,
            text: view.as_str(),
            byte: 0,
            chars: 0,
        }
    }

    /// The view of `part`, a part of the view's text at or after the end
    /// of the last part taken.
    fn take(&mut self, part: &str) -> TextView {
        let a = part.as_ptr() as usize - self.text.as_ptr() as usize;
        let b = a + part.len();
        let (skip, chars) = if self.view.ascii() {
            (a, part.len())
        } else {
            self.chars += crate::basics::char_count(&self.text[self.byte..a]);
            let n = crate::basics::char_count(part);
            let skip = self.chars;
            self.chars += n;
            self.byte = b;
            (skip, n)
        };
        TextView {
            text: self.view.text.clone(),
            byte_lo: self.view.byte_lo + a as u32,
            byte_hi: self.view.byte_lo + b as u32,
            char_lo: self.view.char_lo + skip as u32,
            chars: chars as u32,
        }
    }
}

fn int(n: usize) -> Value {
    Value::Lit(Literal::Int(n as i64))
}

fn boolean(b: bool) -> Value {
    Value::Lit(Literal::Bool(b))
}

fn optional(value: Option<Value>, span: Span) -> Fallible<Value> {
    crate::operations::optional(value, span)
}

/// `lo..hi` from two `Int` arguments, if `0 <= lo <= hi <= len`.
fn range(args: &[Value], len: usize) -> Option<(usize, usize)> {
    let lo = usize::try_from(args[0].integer()).ok()?;
    let hi = usize::try_from(args[1].integer()).ok()?;
    (lo <= hi && hi <= len).then_some((lo, hi))
}

fn bad_range(args: &[Value], len: usize, span: Span) -> Diagnostic {
    Diagnostic::new(
        "SHK-R007",
        span,
        format!(
            "view {}..<{} out of bounds for length {len}",
            args[0].integer(),
            args[1].integer()
        ),
    )
}

/// The text of a pattern argument: a `String`, a `StrView` or a `Char`.
fn with_pattern<R>(arg: &Value, f: impl FnOnce(&str) -> R) -> R {
    match arg {
        Value::Lit(Literal::String(s)) => f(s),
        Value::StrView(v) => f(v.as_str()),
        Value::Lit(Literal::Char(c)) => f(c.encode_utf8(&mut [0; 4])),
        _ => unreachable!("checked pattern"),
    }
}

/// The methods of `Slice[T]` and `StrView`.
const METHODS: &[&str] = &[
    "as_slice",
    "as_view",
    "byte_len",
    "chars",
    "contains",
    "ends_with",
    "find",
    "first",
    "get",
    "index_of",
    "is_empty",
    "iter",
    "last",
    "len",
    "lines",
    "rfind",
    "rsplit_once",
    "slice",
    "split",
    "split_at",
    "split_once",
    "split_whitespace",
    "starts_with",
    "strip_prefix",
    "strip_suffix",
    "to_array",
    "to_f64",
    "to_int",
    "to_string",
    "trim",
    "trim_end",
    "trim_start",
    "view",
];

/// Whether `op` is a method of `Slice[T]` or `StrView`.
#[cfg_attr(target_family = "wasm", allow(dead_code))] // Used by the native backend and its emitted runtime.
pub fn is_method(op: &str) -> bool {
    METHODS.contains(&op)
}

/// Whether `op` on `base` is a view method, run by [`method`].
pub fn handles(base: &Value, op: &str) -> bool {
    match base {
        Value::Slice(..) | Value::StrView(_) => METHODS.contains(&op),
        Value::Array(..) => matches!(op, "as_slice" | "as_view" | "view"),
        Value::Lit(Literal::String(_)) => matches!(op, "as_view" | "view"),
        _ => false,
    }
}

/// `s.as_view()` and `s.view(lo, hi)` on a `String`.
pub fn of_string(text: &Text, op: &str, args: &[Value], span: Span) -> Fallible<Value> {
    let view = TextView::whole(text.clone(), span)?;
    match op {
        "as_view" => Ok(Value::StrView(view)),
        _ => {
            let len = view.len();
            let part = range(args, len)
                .and_then(|(lo, hi)| view.chars(lo, hi))
                .ok_or_else(|| bad_range(args, len, span))?;
            Ok(Value::StrView(part))
        }
    }
}

/// A view method (ADR 0252). None of them runs a callback, so a caller
/// can run one on a borrowed receiver.
pub fn method(base: &Value, op: &str, args: &[Value], span: Span) -> Fallible<Value> {
    match base {
        Value::Array(xs, depth) => {
            let window = Window::whole(xs.clone());
            match op {
                "as_slice" | "as_view" => Ok(Value::Slice(window, *depth)),
                _ => {
                    let (lo, hi) =
                        range(args, window.len()).ok_or_else(|| bad_range(args, xs.len(), span))?;
                    Ok(Value::Slice(window.sub(lo, hi), *depth))
                }
            }
        }
        Value::Lit(Literal::String(text)) => of_string(text, op, args, span),
        Value::Slice(window, depth) => slice_method(window, *depth, op, args, span),
        Value::StrView(view) => text_method(view, op, args, span),
        _ => unreachable!("checked view receiver"),
    }
}

fn slice_method(w: &Window, depth: usize, op: &str, args: &[Value], span: Span) -> Fallible<Value> {
    let slice = |w: Window| Value::Slice(w, depth);
    Ok(match op {
        "len" => int(w.len()),
        "is_empty" => boolean(w.is_empty()),
        "get" => {
            let i = usize::try_from(args[0].integer())
                .ok()
                .filter(|&i| i < w.len());
            optional(i.map(|i| w.item(i)), span)?
        }
        "first" => optional((!w.is_empty()).then(|| w.item(0)), span)?,
        "last" => optional((!w.is_empty()).then(|| w.item(w.len() - 1)), span)?,
        "as_slice" => slice(w.clone()),
        "view" => {
            let (lo, hi) = range(args, w.len()).ok_or_else(|| bad_range(args, w.len(), span))?;
            slice(w.sub(lo, hi))
        }
        "slice" => optional(
            range(args, w.len()).map(|(lo, hi)| slice(w.sub(lo, hi))),
            span,
        )?,
        "split_at" => {
            let i = args[0].integer();
            let at = usize::try_from(i)
                .ok()
                .filter(|&j| j <= w.len())
                .ok_or_else(|| {
                    Diagnostic::new(
                        "SHK-R007",
                        span,
                        format!("index {i} out of bounds for length {}", w.len()),
                    )
                })?;
            Value::variant(
                shiki_syntax::TUPLE,
                vec![slice(w.sub(0, at)), slice(w.sub(at, w.len()))],
                span,
            )?
        }
        "contains" => boolean(w.items().any(|x| x == args[0])),
        "index_of" => optional(w.items().position(|x| x == args[0]).map(int), span)?,
        "starts_with" | "ends_with" => {
            let Value::Slice(other, _) = &args[0] else {
                unreachable!("checked Slice argument")
            };
            let n = other.len();
            boolean(
                n <= w.len() && {
                    let at = if op == "starts_with" { 0 } else { w.len() - n };
                    w.sub(at, at + n).same(other)
                },
            )
        }
        "iter" => Value::Iterator(Source::Window(w.clone()).pipeline(), depth),
        "to_array" => Value::Array(w.to_buffer(), depth),
        "to_string" => Value::Lit(Literal::String(
            Value::Slice(w.clone(), depth).to_string().into(),
        )),
        _ => unreachable!("checked Slice method {op}"),
    })
}

fn text_method(v: &TextView, op: &str, args: &[Value], span: Span) -> Fallible<Value> {
    let s = v.as_str();
    let view = Value::StrView;
    let pair = |a: TextView, b: TextView| {
        Value::variant(shiki_syntax::TUPLE, vec![view(a), view(b)], span)
    };
    Ok(match op {
        "len" => int(v.len()),
        "byte_len" => int(s.len()),
        "is_empty" => boolean(v.is_empty()),
        "get" => {
            let c = usize::try_from(args[0].integer())
                .ok()
                .and_then(|i| v.char_at(i));
            optional(c.map(|c| Value::Lit(Literal::Char(c))), span)?
        }
        "as_view" => view(v.clone()),
        "view" => view(
            range(args, v.len())
                .and_then(|(lo, hi)| v.chars(lo, hi))
                .ok_or_else(|| bad_range(args, v.len(), span))?,
        ),
        "slice" => optional(
            range(args, v.len())
                .and_then(|(lo, hi)| v.chars(lo, hi))
                .map(view),
            span,
        )?,
        "trim" => view(v.part(s.trim())),
        "trim_start" => view(v.part(s.trim_start())),
        "trim_end" => view(v.part(s.trim_end())),
        "contains" => boolean(with_pattern(&args[0], |p| s.contains(p))),
        "starts_with" => boolean(with_pattern(&args[0], |p| s.starts_with(p))),
        "ends_with" => boolean(with_pattern(&args[0], |p| s.ends_with(p))),
        "find" | "rfind" => {
            let at = with_pattern(
                &args[0],
                |p| if op == "find" { s.find(p) } else { s.rfind(p) },
            );
            optional(at.map(|i| int(crate::basics::char_count(&s[..i]))), span)?
        }
        "strip_prefix" | "strip_suffix" => {
            let rest = with_pattern(&args[0], |p| {
                if op == "strip_prefix" {
                    s.strip_prefix(p)
                } else {
                    s.strip_suffix(p)
                }
            });
            optional(rest.map(|r| view(v.part(r))), span)?
        }
        "split_once" | "rsplit_once" => {
            let parts = with_pattern(&args[0], |p| {
                if op == "split_once" {
                    s.split_once(p)
                } else {
                    s.rsplit_once(p)
                }
            });
            match parts {
                Some((a, b)) => {
                    let mut parts = Parts::new(v);
                    let a = parts.take(a);
                    optional(Some(pair(a, parts.take(b))?), span)?
                }
                None => optional(None, span)?,
            }
        }
        "split" | "split_whitespace" | "lines" => {
            let mut parts = Parts::new(v);
            let items: Vec<Value> = match op {
                "split" => with_pattern(&args[0], |p| {
                    s.split(p).map(|part| view(parts.take(part))).collect()
                }),
                "split_whitespace" => s
                    .split_whitespace()
                    .map(|part| view(parts.take(part)))
                    .collect(),
                _ => s.lines().map(|part| view(parts.take(part))).collect(),
            };
            Value::array(items, span)?
        }
        "chars" => Value::Iterator(Source::Text(v.clone()).pipeline(), 1),
        "to_string" => Value::Lit(Literal::String(v.to_text())),
        "to_int" => optional(
            s.parse::<i64>().ok().map(|n| Value::Lit(Literal::Int(n))),
            span,
        )?,
        "to_f64" => optional(
            s.parse::<f64>()
                .ok()
                .filter(|x| x.is_finite())
                .map(|x| Value::Lit(Literal::Float(x))),
            span,
        )?,
        _ => unreachable!("checked StrView method {op}"),
    })
}

/// The chars of a view, front to back or back to front.
pub fn chars(view: TextView, rev: bool) -> Box<dyn Iterator<Item = Value>> {
    let (mut start, mut end) = (0, view.as_str().len());
    Box::new(std::iter::from_fn(move || {
        let mut chars = view.as_str()[start..end].chars();
        let c = if rev {
            let c = chars.next_back()?;
            end -= c.len_utf8();
            c
        } else {
            let c = chars.next()?;
            start += c.len_utf8();
            c
        };
        Some(Value::Lit(Literal::Char(c)))
    }))
}
