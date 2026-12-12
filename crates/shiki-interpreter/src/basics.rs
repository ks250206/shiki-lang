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

fn field(value: &V, spec: &str) -> Option<String> {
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
    let s = if mode.is_some() || precision.is_some() {
        let x = match value {
            V::Lit(L::Narrow(_, x)) => *x,
            _ => value.float()?,
        };
        let n = precision.unwrap_or(6);
        if !x.is_finite() || n > 18 {
            return None;
        }
        match mode {
            Some(b'e') => format!("{x:.n$e}"),
            Some(b'E') => format!("{x:.n$E}"),
            _ => format!("{x:.n$}"),
        }
    } else {
        value.to_string()
    };
    let pad = width.saturating_sub(s.chars().count());
    if s.len() + pad > LIMIT {
        return None;
    }
    Some(if pad == 0 { s } else { " ".repeat(pad) + &s })
}

pub(super) fn numeric_format(value: &V, spec: &str, span: Span) -> Fallible<V> {
    if value.float().is_some_and(|x| !x.is_finite()) {
        return optional(None, span);
    }
    optional(field(value, spec).map(text), span)
}

// Only positional fields and doubled braces. The template is data and
// cannot name variables or trigger evaluation of guest expressions.
pub(super) fn format(args: &[V], span: Span) -> Fallible<V> {
    let render = || {
        let mut rest = text_arg(args);
        let mut values = args[1..].iter();
        let mut out = String::new();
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
                append(&mut out, &field(values.next()?, spec)?)?;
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
                    .map(|i| V::Lit(L::Int(s[..i].chars().count() as i64))),
                span,
            );
        }
        "substring" => {
            let start = args[0].integer();
            let end = args[1].integer();
            let valid = start >= 0 && end >= start && end <= s.chars().count() as i64;
            return optional(
                valid.then(|| {
                    text(
                        s.chars()
                            .skip(start as usize)
                            .take((end - start) as usize)
                            .collect(),
                    )
                }),
                span,
            );
        }
        "split_whitespace" => {
            return V::array(s.split_whitespace().map(|w| text(w.into())).collect(), span);
        }
        "to_upper" => s.to_uppercase(),
        "to_lower" => s.to_lowercase(),
        "replace" => {
            let (from, to) = (text_arg(args), text_arg(&args[1..]));
            let mut out = String::new();
            let mut end = 0;
            for (i, part) in s.match_indices(from) {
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
            let pattern = args[1].to_string();
            let mut pad = String::new();
            for ch in pattern
                .chars()
                .cycle()
                .take(n.saturating_sub(s.chars().count()))
            {
                if pad.len() + s.len() + ch.len_utf8() > LIMIT {
                    return Err(too_long());
                }
                pad.push(ch);
            }
            if op == "pad_start" {
                pad + s
            } else {
                s.to_owned() + &pad
            }
        }
        _ => unreachable!("checked string method"),
    };
    if result.len() > LIMIT {
        return Err(too_long());
    }
    Ok(text(result))
}
