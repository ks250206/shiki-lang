//! Scalar and text operations shared by the interpreter and generated programs.
use crate::operations::{optional, text_arg};
use crate::value::Value as V;
use shiki_syntax::{Diagnostic, Fallible, Literal as L, Span};

const LIMIT: usize = 1_048_576;
fn invalid(span: Span, msg: &str) -> Diagnostic {
    Diagnostic::new("SHK-R007", span, msg)
}
fn text(s: String) -> V {
    V::Lit(L::String(s))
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
        "pow" => x.powf(y()),
        "powi" => powi(x, args[0].integer()),
        "tan" => x.tan(),
        "asin" => x.asin(),
        "acos" => x.acos(),
        "atan" => x.atan(),
        "atan2" => x.atan2(y()),
        "sinh" => x.sinh(),
        "cosh" => x.cosh(),
        "log2" => x.log2(),
        "log10" => x.log10(),
        "hypot" => x.hypot(y()),
        "signum" => x.signum(),
        "cbrt" => x.cbrt(),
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

fn write_field(value: &V, spec: &str, out: &mut String) -> Option<()> {
    use std::fmt::Write as _;
    if matches!(value, V::Tracked(..)) {
        crate::autodiff::unsupported();
    }
    let digits = |s: &str| {
        s.bytes()
            .all(|c| c.is_ascii_digit())
            .then(|| s.parse::<usize>().ok())
            .flatten()
    };
    let (spec, mode) = match spec.as_bytes().last() {
        Some(&mode @ (b'f' | b'e' | b'E')) => (&spec[..spec.len() - 1], Some(mode)),
        _ => (spec, None),
    };
    let (width, precision) = if let Some((w, p)) = spec.split_once('.') {
        (w, Some(digits(p)?))
    } else {
        (spec, None)
    };
    let width = if width.is_empty() { 0 } else { digits(width)? };
    if width > LIMIT {
        return None;
    }
    let start_len = out.len();
    if mode.is_some() || precision.is_some() {
        let x = match value {
            V::Lit(L::Narrow(_, x)) => *x,
            _ => value.float()?,
        };
        let n = precision.unwrap_or(6);
        if !x.is_finite() || n > 18 {
            return None;
        }
        match mode {
            Some(b'e') => {
                let _ = write!(out, "{x:.n$e}");
            }
            Some(b'E') => {
                let _ = write!(out, "{x:.n$E}");
            }
            _ => {
                let _ = write!(out, "{x:.n$}");
            }
        }
    } else {
        match value {
            V::Lit(L::String(s)) => append(out, s)?,
            V::Lit(L::Int(n)) => {
                let _ = write!(out, "{n}");
            }
            V::Lit(L::Bool(b)) => out.push_str(if *b { "true" } else { "false" }),
            _ => {
                let _ = write!(out, "{value}");
            }
        }
    }
    if out.len() > LIMIT {
        return None;
    }
    if width > 0 {
        let rendered_chars = char_count(&out[start_len..]);
        let pad = width.saturating_sub(rendered_chars);
        if pad > 0 {
            if pad > LIMIT - out.len() {
                return None;
            }
            out.insert_str(start_len, &" ".repeat(pad));
        }
    }
    Some(())
}

pub(super) fn numeric_format(value: &V, spec: &str, span: Span) -> Fallible<V> {
    if value.float().is_some_and(|x| !x.is_finite()) {
        return optional(None, span);
    }
    let mut out = String::new();
    optional(write_field(value, spec, &mut out).map(|()| text(out)), span)
}

// Only positional fields and doubled braces. The template is data and
// cannot name variables or trigger evaluation of guest expressions.
pub(super) fn format(args: &[V], span: Span) -> Fallible<V> {
    let render = || {
        let mut rest = text_arg(args);
        let mut values = args[1..].iter();
        let mut out = String::with_capacity(rest.len().min(LIMIT));
        while let Some(index) = rest.find(['{', '}']) {
            append(&mut out, &rest[..index])?;
            rest = &rest[index..];
            if rest.starts_with("{{") || rest.starts_with("}}") {
                append(&mut out, &rest[..1])?;
                rest = &rest[2..];
            } else {
                let (item, next) = rest.strip_prefix('{')?.split_once('}')?;
                let spec = if item.is_empty() {
                    ""
                } else {
                    item.strip_prefix(':')?
                };
                write_field(values.next()?, spec, &mut out)?;
                rest = next;
            }
        }
        append(&mut out, rest)?;
        values.next().is_none().then_some(text(out))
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
        "to_upper" => {
            if s.is_ascii() {
                if s.len() > LIMIT {
                    return Err(too_long());
                }
                return Ok(text(s.to_ascii_uppercase()));
            }
            s.to_uppercase()
        }
        "to_lower" => {
            if s.is_ascii() {
                if s.len() > LIMIT {
                    return Err(too_long());
                }
                return Ok(text(s.to_ascii_lowercase()));
            }
            s.to_lowercase()
        }
        "replace" | "replacen" => {
            let (from, to) = (text_arg(args), text_arg(&args[1..]));
            let limit = if op == "replacen" {
                count_limit(args[2].integer(), op, span)?
            } else {
                usize::MAX
            };
            let mut matches = s.match_indices(from).take(limit);
            let Some((first_i, first_part)) = matches.next() else {
                if s.len() > LIMIT {
                    return Err(too_long());
                }
                return Ok(text(s.to_owned()));
            };
            let mut out = String::with_capacity(s.len().min(LIMIT));
            append(&mut out, &s[..first_i]).ok_or_else(too_long)?;
            append(&mut out, to).ok_or_else(too_long)?;
            let mut end = first_i + first_part.len();
            for (i, part) in matches {
                append(&mut out, &s[end..i]).ok_or_else(too_long)?;
                append(&mut out, to).ok_or_else(too_long)?;
                end = i + part.len();
            }
            append(&mut out, &s[end..]).ok_or_else(too_long)?;
            out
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
pub(crate) fn char_from_int(n: i64, span: Span) -> Fallible<V> {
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
/// `Int.parse_radix`, `F64.from_bits`) and the diverging `panic`, `todo`
/// and `unreachable`, shared by every evaluator. `None` for another name.
pub(crate) fn static_builtin<M: crate::operations::Operations>(
    vm: &mut M,
    name: &str,
    args: &[V],
    span: Span,
) -> Option<Result<V, M::Error>> {
    let length = |n: i64| {
        usize::try_from(n)
            .ok()
            .filter(|&n| n <= LIMIT)
            .ok_or_else(|| invalid(span, "invalid array length: expected 0..=1048576"))
    };
    Some(match name {
        "Array.filled" => (|| {
            let n = length(args[0].integer())?;
            vm.check_comptime_len(n, span)?;
            Ok(V::array(vec![args[1].clone(); n], span)?)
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
