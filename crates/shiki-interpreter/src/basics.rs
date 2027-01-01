//! Scalar and text operations shared by the interpreter and generated programs.
use crate::operations::{optional, text_arg};
use crate::value::Value as V;
use shiki_syntax::{Diagnostic, Fallible, Literal as L, Span};

const LIMIT: usize = 1_048_576;
/// The largest output of a replacement or a case conversion: 16 MiB, as the
/// other text operations whose output follows their input (ADR 0221), and
/// 1 MiB on wasm.
const TEXT_LIMIT: usize = if cfg!(target_family = "wasm") {
    1 << 20
} else {
    16 << 20
};
/// The longest array `Array.filled` and `Array.from_fn` make (ADR 0221), and
/// the largest capacity `Array.with_capacity` and `String.with_capacity` take:
/// 2^24 elements, the bytes of the largest byte array of the standard
/// library (`standard::BYTE_LIMIT`).
pub(crate) const ARRAY_LENGTH: usize = 1 << 24;
fn invalid(span: Span, msg: &str) -> Diagnostic {
    Diagnostic::new("SHK-R007", span, msg)
}
fn text(s: String) -> V {
    V::Lit(L::String(s.into()))
}
/// `String.op` would make, or made, `size` bytes, over `TEXT_LIMIT`. Every
/// target words it alike.
fn too_large(op: &str, size: u128, span: Span) -> Diagnostic {
    invalid(
        span,
        &format!(
            "String.{op} output is {size} bytes, over the limit of {TEXT_LIMIT} bytes ({} MiB)",
            TEXT_LIMIT >> 20
        ),
    )
}

/// `s.to_upper()` and `s.to_lower()`.
pub(crate) fn case_mapping(s: &str, op: &str, span: Span) -> Fallible<String> {
    let check = |size: usize| {
        if size > TEXT_LIMIT {
            return Err(too_large(op, size as u128, span));
        }
        Ok(())
    };
    let ascii = s.is_ascii();
    if ascii {
        check(s.len())?;
    }
    let out = match (op == "to_upper", ascii) {
        (true, true) => s.to_ascii_uppercase(),
        (true, false) => s.to_uppercase(),
        (false, true) => s.to_ascii_lowercase(),
        (false, false) => s.to_lowercase(),
    };
    check(out.len())?;
    Ok(out)
}

/// The bytes of a text of `len` bytes after `count` replacements of `from`
/// bytes by `to`. The product can pass 32 bits on wasm, and 64 elsewhere.
fn replaced_size(len: usize, count: usize, from: usize, to: usize) -> u128 {
    let [len, count, from, to] = [len, count, from, to].map(|n| n as u128);
    len - count * from + count * to
}

/// `s` with the first `limit` matches of `from` replaced by `to`.
fn replaced(s: &str, from: &str, to: &str, limit: usize, op: &str, span: Span) -> Fallible<String> {
    // Only a failure counts the remaining matches.
    let size = || {
        let count = s.match_indices(from).take(limit).count();
        replaced_size(s.len(), count, from.len(), to.len())
    };
    let mut out = String::with_capacity(s.len().min(TEXT_LIMIT));
    let mut end = 0;
    for (i, part) in s.match_indices(from).take(limit) {
        if i - end + to.len() > TEXT_LIMIT - out.len() {
            return Err(too_large(op, size(), span));
        }
        out.push_str(&s[end..i]);
        out.push_str(to);
        end = i + part.len();
    }
    if s.len() - end > TEXT_LIMIT - out.len() {
        return Err(too_large(op, size(), span));
    }
    out.push_str(&s[end..]);
    Ok(out)
}

pub(super) fn integer(x: i64, op: &str, args: &[V], span: Span) -> Fallible<V> {
    let value = match op {
        "abs" => x.checked_abs(),
        "min" => Some(x.min(args[0].integer())),
        "max" => Some(x.max(args[0].integer())),
        "pow" => {
            let n = args[0].integer();
            if n < 0 {
                return Err(invalid(span, "negative integer exponent"));
            }
            shiki_syntax::checked_int_pow(x, n)
        }
        _ => unreachable!("checked integer method"),
    };
    Ok(V::Lit(L::Int(value.ok_or_else(|| {
        Diagnostic::new("SHK-R001", span, "integer overflow")
    })?)))
}

// Use all 64 exponent bits, including i64::MIN. Invert first so the
// intermediate positive power cannot overflow for a subnormal result.
pub(super) fn powi(mut x: f64, n: i64) -> f64 {
    if n < 0 {
        x = 1. / x;
    }
    let mut k = n.unsigned_abs();
    let mut y = 1.;
    while k != 0 {
        if k & 1 == 1 {
            y *= x;
        }
        k >>= 1;
        if k != 0 {
            x *= x;
        }
    }
    y
}

pub(super) fn number(base: &V, x: f64, op: &str, args: &[V], span: Span) -> Fallible<V> {
    if (matches!(base, V::Tracked(..)) || args.iter().any(|v| matches!(v, V::Tracked(..))))
        && let Some(value) = tracked(base, x, op, args, span)?
    {
        return Ok(value);
    }
    let y = || args[0].float().unwrap();
    Ok(V::Lit(L::Float(match op {
        "floor" => x.floor(),
        "ceil" => x.ceil(),
        "round" => x.round(),
        "trunc" => x.trunc(),
        "to_int" => {
            let valid = (i64::MIN as f64..-(i64::MIN as f64)).contains(&x);
            return optional(valid.then(|| V::Lit(L::Int(x as i64))), span);
        }
        "min" => {
            if x.is_nan() || y() < x {
                y()
            } else {
                x
            }
        }
        "max" => {
            if x.is_nan() || y() > x {
                y()
            } else {
                x
            }
        }
        "clamp" => {
            let (lo, hi) = (y(), args[1].float().unwrap());
            if lo.is_nan() || hi.is_nan() || lo > hi {
                return Err(invalid(span, "invalid clamp bounds"));
            }
            x.clamp(lo, hi)
        }
        "pow" => crate::fmath::pow(x, y()),
        "powi" => powi(x, args[0].integer()),
        "tan" => crate::fmath::tan(x),
        "asin" => crate::fmath::asin(x),
        "acos" => crate::fmath::acos(x),
        "atan" => crate::fmath::atan(x),
        "atan2" => crate::fmath::atan2(x, y()),
        "sinh" => crate::fmath::sinh(x),
        "cosh" => crate::fmath::cosh(x),
        "log2" => crate::fmath::log2(x),
        "log10" => crate::fmath::log10(x),
        "hypot" => crate::fmath::hypot(x, y()),
        "signum" => x.signum(),
        "cbrt" => crate::fmath::cbrt(x),
        // ADR 0137. Transcendental ones share fmath with every target.
        "fract" => x - x.trunc(),
        "recip" => 1.0 / x,
        "to_degrees" => x * (180.0f64 / std::f64::consts::PI),
        "to_radians" => x * (std::f64::consts::PI / 180.0),
        "exp2" => crate::fmath::exp2(x),
        "ln_1p" => crate::fmath::log1p(x),
        "exp_m1" => crate::fmath::expm1(x),
        "asinh" => crate::fmath::asinh(x),
        "acosh" => crate::fmath::acosh(x),
        "atanh" => crate::fmath::atanh(x),
        "log" => crate::fmath::log(x) / crate::fmath::log(y()),
        "copysign" => x.copysign(y()),
        "mul_add" => crate::fmath::fma(x, y(), args[1].float().unwrap()),
        "is_sign_negative" => return Ok(V::Lit(L::Bool(x.is_sign_negative()))),
        "is_sign_positive" => return Ok(V::Lit(L::Bool(x.is_sign_positive()))),
        _ => unreachable!("checked F64 method"),
    })))
}

// Differentiable F64 methods. Selections forward the chosen operand so its
// gradient flows unchanged. Step functions have a zero derivative almost
// everywhere and return a detached value. Conversions to Int stop tracking.
fn tracked(base: &V, x: f64, op: &str, args: &[V], span: Span) -> Fallible<Option<V>> {
    let pick = |other: bool| Ok(Some(if other { args[0].clone() } else { base.clone() }));
    match op {
        "min" => {
            let y = args[0].float().unwrap();
            pick(x.is_nan() || y < x)
        }
        "max" => {
            let y = args[0].float().unwrap();
            pick(x.is_nan() || y > x)
        }
        "clamp" => {
            let (lo, hi) = (args[0].float().unwrap(), args[1].float().unwrap());
            if lo.is_nan() || hi.is_nan() || lo > hi {
                return Err(invalid(span, "invalid clamp bounds"));
            }
            Ok(Some(if x < lo {
                args[0].clone()
            } else if x > hi {
                args[1].clone()
            } else {
                base.clone()
            }))
        }
        "floor" | "ceil" | "round" | "trunc" | "signum" => Ok(None),
        "powi" => Ok(Some(crate::autodiff::powi(base, args[0].integer()))),
        "pow" | "atan2" | "hypot" => Ok(Some(crate::autodiff::binary(op, base, &args[0]))),
        "tan" | "asin" | "acos" | "atan" | "sinh" | "cosh" | "log2" | "log10" => {
            Ok(Some(crate::autodiff::function(op, base)))
        }
        _ => {
            crate::autodiff::unsupported();
            Ok(None)
        }
    }
}

fn append(output: &mut String, part: &str) -> Option<()> {
    if part.len() > LIMIT - output.len() {
        return None;
    }
    output.push_str(part);
    Some(())
}

#[inline]
pub(crate) fn char_count(s: &str) -> usize {
    if s.is_ascii() {
        s.len()
    } else {
        s.as_bytes().iter().filter(|&&b| (b & 0xC0) != 0x80).count()
    }
}

/// How a field renders its value: `{:x}`, `{:.2e}` and so on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FormatKind {
    /// No type letter and no precision: the value as `println` shows it.
    Display,
    /// `f`, or a precision without a type letter.
    Fixed,
    /// `e` or `E`.
    Exponent(bool),
    /// `x` or `X`.
    Hex(bool),
    /// `b`.
    Binary,
    /// `o`.
    Octal,
    /// `g` or `G`: fixed or exponent notation, whichever is shorter for
    /// the precision, without trailing zeros (ADR 0123).
    General(bool),
    /// `?`: the value as it appears nested in a collection, with strings
    /// and characters quoted (ADR 0123).
    Debug,
}

/// `[[fill]align][+][#][0][width][,|_][.precision][type]`, where width and
/// precision may also be `N$`, the value of argument N (ADR 0123).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FormatSpec {
    pub fill: char,
    /// `<`, `>` or `^`; numbers and text both default to `>`.
    pub align: Option<char>,
    pub plus: bool,
    pub alternate: bool,
    pub zero: bool,
    pub width: usize,
    pub precision: Option<usize>,
    /// The arguments that supply the width and precision (`{:1$.2$}`).
    pub width_arg: Option<usize>,
    pub precision_arg: Option<usize>,
    /// `,` or `_` between groups of digits.
    pub group: Option<char>,
    pub kind: FormatKind,
}

/// The values a field accepts, so the checker can reject a literal
/// template before it runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FormatClass {
    Integer,
    Float,
    Other,
}

impl FormatSpec {
    pub(crate) fn parse(spec: &str) -> Option<Self> {
        let mut out = FormatSpec {
            fill: ' ',
            align: None,
            plus: false,
            alternate: false,
            zero: false,
            width: 0,
            precision: None,
            width_arg: None,
            precision_arg: None,
            group: None,
            kind: FormatKind::Display,
        };
        let is_align = |c: char| matches!(c, '<' | '>' | '^');
        let mut rest = spec;
        let mut chars = rest.chars();
        match (chars.next(), chars.next()) {
            (Some(fill), Some(align)) if is_align(align) => {
                out.fill = fill;
                out.align = Some(align);
                rest = &rest[fill.len_utf8() + 1..];
            }
            (Some(align), _) if is_align(align) => {
                out.align = Some(align);
                rest = &rest[1..];
            }
            _ => {}
        }
        if let Some(r) = rest.strip_prefix('+') {
            out.plus = true;
            rest = r;
        }
        if let Some(r) = rest.strip_prefix('#') {
            out.alternate = true;
            rest = r;
        }
        // `0$` takes the width from argument 0, as in Rust; it is not the
        // zero flag.
        if let Some(r) = rest.strip_prefix('0')
            && !r.starts_with('$')
        {
            out.zero = true;
            rest = r;
        }
        let digits = |s: &str| s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
        let n = digits(rest);
        if n > 0 {
            if let Some(r) = rest[n..].strip_prefix('$') {
                out.width_arg = Some(rest[..n].parse().ok()?);
                rest = r;
            } else {
                out.width = rest[..n].parse().ok().filter(|&w| w <= LIMIT)?;
                rest = &rest[n..];
            }
        }
        if let Some(c @ (',' | '_')) = rest.chars().next() {
            out.group = Some(c);
            rest = &rest[1..];
        }
        if let Some(r) = rest.strip_prefix('.') {
            let n = digits(r);
            if n == 0 {
                return None;
            }
            if let Some(after) = r[n..].strip_prefix('$') {
                out.precision_arg = Some(r[..n].parse().ok()?);
                out.precision = Some(0);
                rest = after;
            } else {
                out.precision = Some(r[..n].parse().ok().filter(|&p| p <= 18)?);
                rest = &r[n..];
            }
        }
        out.kind = match rest {
            "?" if out.precision.is_some() || out.plus || out.alternate || out.zero => {
                return None;
            }
            "?" => FormatKind::Debug,
            "g" => FormatKind::General(false),
            "G" => FormatKind::General(true),
            "" if out.precision.is_some() => FormatKind::Fixed,
            "" => FormatKind::Display,
            "f" => FormatKind::Fixed,
            "e" => FormatKind::Exponent(false),
            "E" => FormatKind::Exponent(true),
            "x" | "X" | "b" | "o" if out.precision.is_some() => return None,
            "x" => FormatKind::Hex(false),
            "X" => FormatKind::Hex(true),
            "b" => FormatKind::Binary,
            "o" => FormatKind::Octal,
            _ => return None,
        };
        // Groups of three decimal digits, or `_` between groups of four
        // binary, octal or hexadecimal digits; never with zero padding.
        if let Some(group) = out.group {
            let radix = matches!(
                out.kind,
                FormatKind::Hex(_) | FormatKind::Binary | FormatKind::Octal
            );
            if out.zero
                || matches!(out.kind, FormatKind::Exponent(_) | FormatKind::Debug)
                || (radix && group == ',')
            {
                return None;
            }
        }
        Some(out)
    }

    /// The spec with its width and precision arguments filled in, or None
    /// when one is not an Int in range.
    fn resolve(&self, values: &[V]) -> Option<Self> {
        let mut spec = *self;
        let arg = |i: usize, limit: usize| match values.get(i)? {
            V::Lit(L::Int(n)) => usize::try_from(*n).ok().filter(|&n| n <= limit),
            // Any integer type, as the checker and JavaScript accept.
            V::Lit(L::Fixed(x)) => x
                .to_int()
                .and_then(|n| usize::try_from(n).ok())
                .filter(|&n| n <= limit),
            _ => None,
        };
        if let Some(i) = self.width_arg {
            spec.width = arg(i, LIMIT)?;
        }
        if let Some(i) = self.precision_arg {
            spec.precision = Some(arg(i, 18)?);
        }
        Some(spec)
    }

    /// Whether a value of this class can fill the field.
    pub(crate) fn accepts(&self, class: FormatClass) -> bool {
        let radix = matches!(
            self.kind,
            FormatKind::Hex(_) | FormatKind::Binary | FormatKind::Octal
        );
        match self.kind {
            FormatKind::Fixed | FormatKind::Exponent(_) | FormatKind::General(_) => {
                class == FormatClass::Float
            }
            FormatKind::Debug => true,
            _ if radix => class == FormatClass::Integer,
            _ => {
                !self.alternate
                    && (class != FormatClass::Other
                        || !(self.plus || self.zero || self.group.is_some()))
            }
        }
    }
}

/// One piece of a template: literal text or a field naming its argument.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Piece<'a> {
    Text(&'a str),
    Field(usize, FormatSpec),
}

/// Split a template into text and fields. `{}` takes the next argument,
/// `{n}` the argument at index n; `{{` and `}}` are braces.
pub(crate) fn parse_template(template: &str) -> Option<Vec<Piece<'_>>> {
    let mut pieces = vec![];
    let mut rest = template;
    let mut next = 0;
    while let Some(index) = rest.find(['{', '}']) {
        if index > 0 {
            pieces.push(Piece::Text(&rest[..index]));
        }
        rest = &rest[index..];
        if rest.starts_with("{{") || rest.starts_with("}}") {
            pieces.push(Piece::Text(&rest[..1]));
            rest = &rest[2..];
            continue;
        }
        let (item, after) = rest.strip_prefix('{')?.split_once('}')?;
        if item.contains('{') {
            return None;
        }
        let (position, spec) = item.split_once(':').unwrap_or((item, ""));
        let position = if position.is_empty() {
            next += 1;
            next - 1
        } else if position.bytes().all(|b| b.is_ascii_digit()) {
            position.parse().ok()?
        } else {
            return None;
        };
        pieces.push(Piece::Field(position, FormatSpec::parse(spec)?));
        rest = after;
    }
    if !rest.is_empty() {
        pieces.push(Piece::Text(rest));
    }
    Some(pieces)
}

/// Whether the fields of a parsed template use exactly the arguments
/// `0..count`, each at least once, as a value, width or precision.
pub(crate) fn uses_all(pieces: &[Piece<'_>], count: usize) -> bool {
    let mut used = vec![false; count];
    for piece in pieces {
        if let Piece::Field(i, spec) = piece {
            for i in [Some(*i), spec.width_arg, spec.precision_arg]
                .into_iter()
                .flatten()
            {
                match used.get_mut(i) {
                    Some(u) => *u = true,
                    None => return false,
                }
            }
        }
    }
    used.into_iter().all(|u| u)
}

/// `{:g}`: `x` with `precision` significant digits (6 by default), in
/// exponent notation when its exponent is below -4 or at least the
/// precision, without trailing zeros unless `#` keeps them.
fn general(x: f64, precision: Option<usize>, upper: bool, keep: bool) -> String {
    let p = precision.unwrap_or(6).max(1);
    let scientific = format!("{x:.*e}", p - 1);
    let (mantissa, exponent) = scientific.split_once('e').unwrap();
    let exponent: i64 = exponent.parse().unwrap();
    let trim = |s: &str| -> String {
        if keep || !s.contains('.') {
            s.to_owned()
        } else {
            s.trim_end_matches('0').trim_end_matches('.').to_owned()
        }
    };
    if exponent < -4 || exponent >= p as i64 {
        let e = if upper { 'E' } else { 'e' };
        format!("{}{e}{exponent}", trim(mantissa))
    } else {
        let decimals = (p as i64 - 1 - exponent).max(0) as usize;
        trim(&format!("{x:.decimals$}"))
    }
}

/// Insert `separator` between groups of `size` digits of the integer
/// part: groups of 4 follow a radix prefix, groups of 3 end at the decimal
/// point.
fn grouped(digits: &str, separator: char, size: usize) -> String {
    let prefix = if ["0x", "0b", "0o"].iter().any(|p| digits.starts_with(p)) {
        2
    } else {
        0
    };
    let end = digits[prefix..]
        .find(|c: char| !c.is_ascii_hexdigit() || (size == 3 && !c.is_ascii_digit()))
        .map_or(digits.len(), |i| i + prefix);
    let whole = &digits[prefix..end];
    let mut out = String::with_capacity(digits.len() + whole.len() / size);
    out.push_str(&digits[..prefix]);
    for (i, c) in whole.chars().enumerate() {
        if i > 0 && (whole.len() - i).is_multiple_of(size) {
            out.push(separator);
        }
        out.push(c);
    }
    out.push_str(&digits[end..]);
    out
}

fn class_of(value: &V) -> FormatClass {
    match value {
        V::Lit(L::Int(_) | L::Fixed(_)) => FormatClass::Integer,
        V::Lit(L::Float(_) | L::Narrow(..)) | V::Tracked(..) => FormatClass::Float,
        _ => FormatClass::Other,
    }
}

/// The sign and the digits of a field, before padding.
fn render_field(value: &V, spec: &FormatSpec) -> Option<(bool, String)> {
    use std::fmt::Write as _;
    if matches!(value, V::Tracked(..)) {
        crate::autodiff::unsupported();
    }
    if !spec.accepts(class_of(value)) {
        return None;
    }
    let split = |s: String| match s.strip_prefix('-') {
        Some(digits) => (true, digits.to_owned()),
        None => (false, s),
    };
    let mut body = String::new();
    let (negative, digits) = match spec.kind {
        FormatKind::Debug => {
            let _ = write!(body, "{}", crate::value::Nested(value));
            (false, body)
        }
        FormatKind::General(upper) => {
            let x = match value {
                V::Lit(L::Narrow(_, x)) => *x,
                _ => value.float()?,
            };
            // Infinity and NaN have no digits: every form shows them alike.
            split(if x.is_finite() {
                general(x, spec.precision, upper, spec.alternate)
            } else {
                x.to_string()
            })
        }
        _ => render_plain(value, spec, body, split)?,
    };
    Some(match spec.group {
        // Exponent forms (`1e21` displayed) keep their digits.
        Some(c) if !digits.contains(['e', 'E']) || matches!(spec.kind, FormatKind::Hex(_)) => {
            let size = if matches!(
                spec.kind,
                FormatKind::Hex(_) | FormatKind::Binary | FormatKind::Octal
            ) {
                4
            } else {
                3
            };
            (negative, grouped(&digits, c, size))
        }
        _ => (negative, digits),
    })
}

/// The fixed, exponent, radix and display forms of a field.
fn render_plain(
    value: &V,
    spec: &FormatSpec,
    mut body: String,
    split: impl Fn(String) -> (bool, String),
) -> Option<(bool, String)> {
    use std::fmt::Write as _;
    Some(match spec.kind {
        FormatKind::Fixed | FormatKind::Exponent(_) => {
            let x = match value {
                V::Lit(L::Narrow(_, x)) => *x,
                _ => value.float()?,
            };
            let n = spec.precision.unwrap_or(6);
            let _ = match spec.kind {
                FormatKind::Exponent(false) => write!(body, "{x:.n$e}"),
                FormatKind::Exponent(true) => write!(body, "{x:.n$E}"),
                _ => write!(body, "{x:.n$}"),
            };
            split(body)
        }
        FormatKind::Hex(_) | FormatKind::Binary | FormatKind::Octal => {
            // Negative integers keep their sign: -255 is -ff at every width.
            let (negative, digits) = split(value.to_string());
            let magnitude: u128 = digits.parse().ok()?;
            let (prefix, _) = match spec.kind {
                FormatKind::Hex(false) => ("0x", write!(body, "{magnitude:x}")),
                FormatKind::Hex(true) => ("0x", write!(body, "{magnitude:X}")),
                FormatKind::Binary => ("0b", write!(body, "{magnitude:b}")),
                _ => ("0o", write!(body, "{magnitude:o}")),
            };
            if spec.alternate {
                body.insert_str(0, prefix);
            }
            (negative, body)
        }
        FormatKind::Display => match value {
            V::Lit(L::String(s)) => {
                append(&mut body, s)?;
                (false, body)
            }
            V::Lit(L::Bool(b)) => (false, b.to_string()),
            _ if class_of(value) == FormatClass::Other => {
                let _ = write!(body, "{value}");
                (false, body)
            }
            _ => split(value.to_string()),
        },
        FormatKind::General(_) | FormatKind::Debug => unreachable!("rendered by render_field"),
    })
}

fn write_field(value: &V, spec: &FormatSpec, out: &mut String) -> Option<()> {
    let (negative, digits) = render_field(value, spec)?;
    let sign = if negative {
        "-"
    } else if spec.plus && digits != "NaN" {
        "+"
    } else {
        ""
    };
    let len = sign.len() + char_count(&digits);
    let pad = spec.width.saturating_sub(len);
    if pad.saturating_mul(spec.fill.len_utf8()) + sign.len() + digits.len() > LIMIT - out.len() {
        return None;
    }
    let fill = |out: &mut String, n: usize, c: char| out.extend(std::iter::repeat_n(c, n));
    if spec.zero {
        // Zeros go between the sign (and radix prefix) and the digits.
        out.push_str(sign);
        let radix = matches!(
            spec.kind,
            FormatKind::Hex(_) | FormatKind::Binary | FormatKind::Octal
        );
        let digits_at = if spec.alternate && radix { 2 } else { 0 };
        out.push_str(&digits[..digits_at]);
        fill(out, pad, '0');
        out.push_str(&digits[digits_at..]);
        return Some(());
    }
    let (before, after) = match spec.align.unwrap_or('>') {
        '<' => (0, pad),
        '^' => (pad / 2, pad - pad / 2),
        _ => (pad, 0),
    };
    fill(out, before, spec.fill);
    out.push_str(sign);
    out.push_str(&digits);
    fill(out, after, spec.fill);
    Some(())
}

pub(super) fn numeric_format(value: &V, spec: &str, span: Span) -> Fallible<V> {
    if value.float().is_some_and(|x| !x.is_finite()) {
        return optional(None, span);
    }
    let mut out = String::new();
    let field = FormatSpec::parse(spec)
        .filter(|spec| spec.width_arg.is_none() && spec.precision_arg.is_none())
        .and_then(|spec| write_field(value, &spec, &mut out));
    optional(field.map(|()| text(out)), span)
}

// Only positional fields and doubled braces. The template is data and
// cannot name variables or trigger evaluation of guest expressions.
pub fn format(args: &[V], span: Span) -> Fallible<V> {
    let render = || {
        let values = &args[1..];
        let pieces = parse_template(text_arg(args))?;
        if !uses_all(&pieces, values.len()) {
            return None;
        }
        let mut out = String::new();
        for piece in &pieces {
            match piece {
                Piece::Text(t) => append(&mut out, t)?,
                Piece::Field(i, spec) => {
                    write_field(&values[*i], &spec.resolve(values)?, &mut out)?
                }
            }
        }
        Some(text(out))
    };
    render().ok_or_else(|| invalid(span, "invalid format, argument count or output length"))
}

pub(super) fn string(s: &str, op: &str, args: &[V], span: Span) -> Fallible<V> {
    let too_long = || invalid(span, "invalid string count or output exceeds 1 MiB");
    let count = || usize::try_from(args[0].integer()).map_err(|_| too_long());
    let result = match op {
        "find" => {
            return optional(
                s.find(text_arg(args))
                    .map(|i| V::Lit(L::Int(char_count(&s[..i]) as i64))),
                span,
            );
        }
        "substring" => {
            let start_i = args[0].integer();
            let end_i = args[1].integer();
            if start_i < 0 || end_i < start_i {
                return optional(None, span);
            }
            let (Ok(start), Ok(end)) = (usize::try_from(start_i), usize::try_from(end_i)) else {
                return optional(None, span);
            };
            if end <= s.len() && s.as_bytes()[..end].is_ascii() {
                return optional(Some(text(s[start..end].to_owned())), span);
            }
            let bytes = s.as_bytes();
            if start == end {
                let valid = if start == 0 {
                    true
                } else {
                    let mut count = 0usize;
                    let mut ok = false;
                    for &b in bytes {
                        if (b & 0xC0) != 0x80 {
                            count += 1;
                            if count == start {
                                ok = true;
                                break;
                            }
                        }
                    }
                    ok
                };
                return optional(valid.then(|| text(String::new())), span);
            }
            let mut start_byte = if start == 0 { Some(0) } else { None };
            let mut end_byte = None;
            let mut ci = 0usize;
            for (bi, &b) in bytes.iter().enumerate() {
                if (b & 0xC0) != 0x80 {
                    if ci == start {
                        start_byte = Some(bi);
                    } else if ci == end {
                        end_byte = Some(bi);
                        break;
                    }
                    ci += 1;
                }
            }
            if end_byte.is_none() && ci == end {
                end_byte = Some(bytes.len());
            }
            return optional(
                match (start_byte, end_byte) {
                    (Some(a), Some(b)) => Some(text(s[a..b].to_owned())),
                    _ => None,
                },
                span,
            );
        }
        "split_whitespace" => {
            return V::array(s.split_whitespace().map(|w| text(w.into())).collect(), span);
        }
        "to_upper" | "to_lower" => return Ok(text(case_mapping(s, op, span)?)),
        "replace" | "replacen" => {
            let limit = if op == "replacen" {
                count_limit(args[2].integer(), op, span)?
            } else {
                usize::MAX
            };
            let (from, to) = (text_arg(args), text_arg(&args[1..]));
            return Ok(text(replaced(s, from, to, limit, op, span)?));
        }
        "repeat" => {
            let n = count()?;
            if n > LIMIT || s.len().saturating_mul(n) > LIMIT {
                return Err(too_long());
            }
            s.repeat(n)
        }
        "pad_start" | "pad_end" => {
            let n = count()?;
            if n > LIMIT {
                return Err(too_long());
            }
            let needed = n.saturating_sub(char_count(s));
            let mut char_buf = [0u8; 4];
            let owned_pat;
            let pattern: &str = match &args[1] {
                V::Lit(L::String(p)) => p.as_str(),
                V::Lit(L::Char(c)) => c.encode_utf8(&mut char_buf),
                other => {
                    owned_pat = other.to_string();
                    owned_pat.as_str()
                }
            };
            if needed == 0 || pattern.is_empty() {
                if s.len() > LIMIT {
                    return Err(too_long());
                }
                return Ok(text(s.to_owned()));
            }
            let pat_chars = char_count(pattern);
            let full = needed / pat_chars;
            let rem_chars = needed % pat_chars;
            let rem_bytes = if rem_chars == 0 {
                0
            } else if pattern.is_ascii() {
                rem_chars
            } else {
                pattern
                    .char_indices()
                    .nth(rem_chars)
                    .map_or(pattern.len(), |(bi, _)| bi)
            };
            let pad_bytes = full
                .checked_mul(pattern.len())
                .and_then(|v| v.checked_add(rem_bytes))
                .ok_or_else(too_long)?;
            let total_bytes = pad_bytes.checked_add(s.len()).ok_or_else(too_long)?;
            if total_bytes > LIMIT {
                return Err(too_long());
            }
            let mut out = String::with_capacity(total_bytes);
            if op == "pad_end" {
                out.push_str(s);
            }
            for _ in 0..full {
                out.push_str(pattern);
            }
            if rem_bytes > 0 {
                out.push_str(&pattern[..rem_bytes]);
            }
            if op == "pad_start" {
                out.push_str(s);
            }
            return Ok(text(out));
        }
        _ => unreachable!("checked string method"),
    };
    if result.len() > LIMIT {
        return Err(too_long());
    }
    Ok(text(result))
}

/// A non-negative count; values beyond the address space saturate, so
/// 32-bit and 64-bit targets agree.
pub(super) fn count_limit(n: i64, op: &str, span: Span) -> Fallible<usize> {
    if n < 0 {
        return Err(invalid(span, &format!("invalid {op} count")));
    }
    Ok(usize::try_from(n).unwrap_or(usize::MAX))
}

/// A Unicode scalar value: negatives, surrogates and values above
/// U+10FFFF are `None`.
pub fn char_from_int(n: i64, span: Span) -> Fallible<V> {
    let c = u32::try_from(n).ok().and_then(char::from_u32);
    optional(c.map(|c| V::Lit(L::Char(c))), span)
}

fn radix(args: &[V], span: Span) -> Fallible<u32> {
    let r = args[0].integer();
    if !(2..=36).contains(&r) {
        return Err(invalid(span, "invalid radix: expected 2..=36"));
    }
    Ok(r as u32)
}

pub(super) fn char_method(c: char, op: &str, args: &[V], span: Span) -> Fallible<V> {
    let flag = |b: bool| Ok(V::Lit(L::Bool(b)));
    match op {
        "is_xid_start" => flag(shiki_syntax::is_xid_start(c)),
        "is_xid_continue" => flag(shiki_syntax::is_xid_continue(c)),
        "is_alphabetic" => flag(c.is_alphabetic()),
        "is_alphanumeric" => flag(c.is_alphanumeric()),
        "is_whitespace" => flag(c.is_whitespace()),
        "is_uppercase" => flag(c.is_uppercase()),
        "is_lowercase" => flag(c.is_lowercase()),
        "is_numeric" => flag(c.is_numeric()),
        "is_ascii" => flag(c.is_ascii()),
        "is_ascii_alphabetic" => flag(c.is_ascii_alphabetic()),
        "is_ascii_alphanumeric" => flag(c.is_ascii_alphanumeric()),
        "is_ascii_digit" => flag(c.is_ascii_digit()),
        "is_ascii_whitespace" => flag(c.is_ascii_whitespace()),
        "is_ascii_uppercase" => flag(c.is_ascii_uppercase()),
        "is_ascii_lowercase" => flag(c.is_ascii_lowercase()),
        "is_ascii_hexdigit" => flag(c.is_ascii_hexdigit()),
        "is_ascii_control" => flag(c.is_ascii_control()),
        "is_ascii_graphic" => flag(c.is_ascii_graphic()),
        "is_ascii_punctuation" => flag(c.is_ascii_punctuation()),
        "is_digit" => flag(c.is_digit(radix(args, span)?)),
        "to_digit" => optional(
            c.to_digit(radix(args, span)?)
                .map(|d| V::Lit(L::Int(i64::from(d)))),
            span,
        ),
        "to_int" => Ok(V::Lit(L::Int(i64::from(u32::from(c))))),
        // Full case mappings may expand one scalar into several ('ß' → "SS").
        // Use the same string mapping as String.to_upper/to_lower.
        "to_upper" => Ok(text(c.encode_utf8(&mut [0; 4]).to_uppercase())),
        "to_lower" => Ok(text(c.encode_utf8(&mut [0; 4]).to_lowercase())),
        _ => unreachable!("checked Char method"),
    }
}

/// Unicode default lowercase mapping of both sides, i.e. the same result
/// as `a.to_lower() == b.to_lower()`.
pub(super) fn eq_ignore_case(a: &str, b: &str) -> bool {
    if a.is_ascii() && b.is_ascii() {
        a.eq_ignore_ascii_case(b)
    } else {
        a.to_lowercase() == b.to_lowercase()
    }
}

/// The static builtins of ADR 0115 (`Array.filled`, `Array.from_fn`,
/// `Array.with_capacity`, `String.with_capacity`,
/// `Int.parse_radix`, `F64.from_bits`) and the diverging `panic`, `todo`
/// and `unreachable`, shared by every evaluator. `None` for another name.
pub fn static_builtin<M: crate::operations::Operations>(
    vm: &mut M,
    name: &str,
    args: &[V],
    span: Span,
) -> Option<Result<V, M::Error>> {
    let length = |n: i64| {
        usize::try_from(n)
            .ok()
            .filter(|&n| n <= ARRAY_LENGTH)
            .ok_or_else(|| invalid(span, "invalid array length: expected 0..=16777216"))
    };
    Some(match name {
        // The later of two equal keys wins (ADR 0208).
        "Map.from" | "SortedMap.from" => (|| {
            let V::Array(items, _) = &args[0] else {
                unreachable!("checked Array argument")
            };
            let mut map = crate::value::ValueMap::with_capacity(items.len());
            for item in items.iter() {
                let V::Variant(_, fields, _) = item else {
                    unreachable!("checked pair")
                };
                map.insert(crate::value::Key::from_value(&fields[0]), fields[1].clone());
                vm.check_comptime_len(map.len(), span)?;
            }
            let depth = V::depth(map.raw_values(), span)?;
            Ok(V::Map(std::sync::Arc::new(map), depth))
        })(),
        "Set.from" | "SortedSet.from" => (|| {
            let V::Array(items, _) = &args[0] else {
                unreachable!("checked Array argument")
            };
            #[allow(clippy::mutable_key_type)] // see `unique`
            let mut set = std::collections::BTreeSet::new();
            for item in items.iter() {
                set.insert(crate::value::Key::from_value(item));
                vm.check_comptime_len(set.len(), span)?;
            }
            Ok(V::Set(std::sync::Arc::new(set)))
        })(),
        "Array.filled" => (|| {
            let n = length(args[0].integer())?;
            vm.check_comptime_len(n, span)?;
            // A scalar fills packed storage directly; any other item is
            // shared by every element, so the depth is the item's plus one.
            if n > 0
                && let Some((kind, word)) = crate::array::Kind::scalar(&args[1])
            {
                return Ok(V::Array(
                    crate::array::Buffer::packed(kind, vec![word; n]),
                    1,
                ));
            }
            if n == 0 {
                return Ok(V::array(Vec::new(), span)?);
            }
            let depth = V::depth(std::iter::once(&args[1]), span)?;
            Ok(V::Array(vec![args[1].clone(); n].into(), depth))
        })(),
        "Array.from_fn" => (|| {
            let n = length(args[0].integer())?;
            vm.check_comptime_len(n, span)?;
            let mut items = Vec::with_capacity(n);
            for i in 0..n {
                items.push(vm.apply(&args[1], vec![V::Lit(L::Int(i as i64))], span)?);
            }
            Ok(V::array(items, span)?)
        })(),
        // The capacity is a hint, but its bounds are checked on every target.
        "Array.with_capacity" => (|| {
            let n = length(args[0].integer())?;
            vm.check_comptime_len(n, span)?;
            Ok(V::Array(Vec::with_capacity(n.min(1 << 20)).into(), 1))
        })(),
        // A text is immutable here, so there is nothing to reserve.
        "String.with_capacity" => usize::try_from(args[0].integer())
            .ok()
            .filter(|&n| n <= ARRAY_LENGTH)
            .map(|_| text(String::new()))
            .ok_or_else(|| invalid(span, "invalid string capacity: expected 0..=16777216").into()),
        "Int.parse_radix" => (|| {
            let V::Lit(L::String(s)) = &args[0] else {
                unreachable!("checked String argument")
            };
            let r = radix(&args[1..], span)?;
            // Rust's from_str_radix also accepts a leading `+`.
            let parsed = i64::from_str_radix(s, r).ok().map(|n| V::Lit(L::Int(n)));
            Ok(optional(parsed, span)?)
        })(),
        "F64.from_bits" => {
            let V::Lit(L::Fixed(bits)) = &args[0] else {
                unreachable!("checked U64 argument")
            };
            let shiki_syntax::Fixed::U64(bits) = **bits else {
                unreachable!("checked U64 argument")
            };
            Ok(V::Lit(L::Float(f64::from_bits(bits))))
        }
        "panic" | "todo" | "unreachable" => {
            let message = match name {
                "panic" => text_arg(args).to_owned(),
                "todo" => "not yet implemented".to_owned(),
                _ => "entered unreachable code".to_owned(),
            };
            Err(Diagnostic::new("SHK-R012", span, message).into())
        }
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_replaced_size_does_not_overflow() {
        assert_eq!(replaced_size(65_536, 65_536, 1, 65_536), 1 << 32);
        assert_eq!(replaced_size(10, 2, 3, 1), 6);
        let n = 100_000_001;
        assert_eq!(replaced_size(n, n, 1, n), 10_000_000_200_000_001);
        let max = usize::MAX;
        assert_eq!(
            replaced_size(max, max, 1, max),
            (max as u128) * (max as u128)
        );
        let error = too_large("replace", u128::MAX, Span::default());
        assert_eq!(error.code, "SHK-R007");
        assert!(
            error
                .message
                .contains(&format!("output is {} bytes", u128::MAX))
        );
    }
}
