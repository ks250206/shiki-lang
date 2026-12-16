//! Shiki's public wrappers keep their canonical encodings private. Validate
//! even direct primitive calls, and never use binary floats to parse decimals.
use super::{Data, int, string, text};
use crate::value::{Value as V, exact_kind, exact_text};
use num_bigint::BigInt;
use num_rational::BigRational as Ratio;
use num_traits::{One, Signed, ToPrimitive, Zero};
use shiki_syntax::{Diagnostic, Fallible, Literal, Span, TUPLE};
use std::{collections::BTreeMap, sync::Arc};

const LIMIT: usize = 4096;
// Every canonical value has at most LIMIT bytes, so at most 4096 decimal
// digits: below 13_607 bits. A power whose lower bound exceeds this is
// rejected before any multiplication runs.
const LIMIT_BITS: u64 = 13_607;
const MAX_SCALE: i64 = 1024;

pub(crate) fn call(name: &str, a: &[V], span: Span) -> Fallible<V> {
    let (kind, op) = name.split_once('.').unwrap();
    let value = match kind {
        "BigInt" => integer_op(op, a),
        "Rational" | "Decimal" | "BigFloat" => ratio_op(kind, op, a),
        "Interval" => interval_op(op, a, span),
        _ => unreachable!(),
    };
    super::result(value, span)
}

fn bounded(s: &str) -> Data<&str> {
    if s.len() > LIMIT {
        Err("exact number exceeds 4096 bytes".into())
    } else {
        Ok(s)
    }
}

fn encode(s: String) -> Data<V> {
    bounded(&s)?;
    Ok(string(s))
}

fn digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit())
}

fn integer(s: &str) -> Data<BigInt> {
    if !digits(bounded(s)?.strip_prefix(['-', '+']).unwrap_or(s)) {
        return Err("invalid integer".into());
    }
    s.parse().map_err(|_| "invalid integer".into())
}

fn integer_op(op: &str, a: &[V]) -> Data<V> {
    let x = integer(text(&a[0]))?;
    match op {
        "parse" => return encode(x.to_string()),
        "isqrt" if x.is_negative() => return Err("isqrt of a negative number".into()),
        "isqrt" => return encode(x.sqrt().to_string()),
        "pow" => return encode(power_bounded(x, a[1].integer())?.to_string()),
        _ => {}
    }
    let y = integer(text(&a[1]))?;
    let z = match op {
        "compare" => return Ok(int(x.cmp(&y) as i64)),
        "add" => x + y,
        "sub" => x - y,
        "mul" => x * y,
        "div" | "rem" if y.is_zero() => return Err("division by zero".into()),
        "div" => x / y,
        "rem" => x % y,
        "gcd" => gcd(x, y),
        _ => unreachable!(),
    };
    encode(z.to_string())
}

// Reject an exponent from the bit length of the base before multiplying:
// `2.pow(100000000)` fails at once with no allocation (ADR 0086).
fn power_bounded(x: BigInt, e: i64) -> Data<BigInt> {
    if e < 0 {
        return Err("negative exponent".into());
    }
    if x.bits() <= 1 {
        // 0, 1 and -1 have bounded powers for every exponent; 0^0 = 1.
        return Ok(if e == 0 || x.is_negative() && e % 2 == 0 {
            BigInt::one()
        } else {
            x
        });
    }
    // |x| >= 2, so |x|^e >= 2^((bits-1)*e).
    if (x.bits() - 1).saturating_mul(e as u64) > LIMIT_BITS {
        return Err("exact number exceeds 4096 bytes".into());
    }
    Ok(x.pow(e as u32))
}

// Euclid on magnitudes; inputs are bounded, so the loop is too.
fn gcd(mut x: BigInt, mut y: BigInt) -> BigInt {
    while !y.is_zero() {
        let r = &x % &y;
        x = y;
        y = r;
    }
    x.abs()
}

/// Evaluate a binary operator. `std.exact` records take exact arithmetic
/// and ordering here; every other operand keeps the scalar rules. Division
/// by zero traps with SHK-R002, a result over the size cap with SHK-R001.
pub(crate) fn binary(left: V, op: &str, right: V, span: Span) -> Fallible<V> {
    // Hot scalar fast path for plain Int/F64 arithmetic & comparisons.
    match (&left, &right) {
        (V::Lit(Literal::Int(a)), V::Lit(Literal::Int(b))) => match op.as_bytes() {
            b"+" => {
                return a
                    .checked_add(*b)
                    .map(|n| V::Lit(Literal::Int(n)))
                    .ok_or_else(|| Diagnostic::new("SHK-R001", span, "integer overflow"));
            }
            b"-" => {
                return a
                    .checked_sub(*b)
                    .map(|n| V::Lit(Literal::Int(n)))
                    .ok_or_else(|| Diagnostic::new("SHK-R001", span, "integer overflow"));
            }
            b"*" => {
                return a
                    .checked_mul(*b)
                    .map(|n| V::Lit(Literal::Int(n)))
                    .ok_or_else(|| Diagnostic::new("SHK-R001", span, "integer overflow"));
            }
            // The checks and messages of `Value::binary`.
            b"/" | b"%" => {
                if *b == 0 {
                    return Err(Diagnostic::new("SHK-R002", span, "division by zero"));
                }
                let result = if op == "/" {
                    a.checked_div(*b)
                } else {
                    a.checked_rem(*b)
                };
                return result
                    .map(|n| V::Lit(Literal::Int(n)))
                    .ok_or_else(|| Diagnostic::new("SHK-R001", span, "integer overflow"));
            }
            b"<" => return Ok(V::Lit(Literal::Bool(a < b))),
            b"<=" => return Ok(V::Lit(Literal::Bool(a <= b))),
            b">" => return Ok(V::Lit(Literal::Bool(a > b))),
            b">=" => return Ok(V::Lit(Literal::Bool(a >= b))),
            b"==" => return Ok(V::Lit(Literal::Bool(a == b))),
            b"!=" => return Ok(V::Lit(Literal::Bool(a != b))),
            _ => return left.binary(op, right, span),
        },
        (V::Lit(Literal::Float(a)), V::Lit(Literal::Float(b))) => match op.as_bytes() {
            b"+" => return Ok(V::Lit(Literal::Float(a + b))),
            b"-" => return Ok(V::Lit(Literal::Float(a - b))),
            b"*" => return Ok(V::Lit(Literal::Float(a * b))),
            b"/" => return Ok(V::Lit(Literal::Float(a / b))),
            b"<" => return Ok(V::Lit(Literal::Bool(a < b))),
            b"<=" => return Ok(V::Lit(Literal::Bool(a <= b))),
            b">" => return Ok(V::Lit(Literal::Bool(a > b))),
            b">=" => return Ok(V::Lit(Literal::Bool(a >= b))),
            b"==" => return Ok(V::Lit(Literal::Bool(a == b))),
            b"!=" => return Ok(V::Lit(Literal::Bool(a != b))),
            _ => return left.binary(op, right, span),
        },
        _ => {}
    }
    let (V::Record(name, a, depth), V::Record(_, b, _)) = (&left, &right) else {
        return left.binary(op, right, span);
    };
    // BigFloat has no operators (ADR 0053), and `==` stays structural.
    let Some(kind) = exact_kind(name).filter(|k| *k != "BigFloat" && !matches!(op, "==" | "!="))
    else {
        return left.binary(op, right, span);
    };
    let left_s = exact_text(a);
    let right_s = exact_text(b);
    let method = match op {
        "+" => "add",
        "-" => "sub",
        "*" => "mul",
        "/" => "div",
        "%" => "rem",
        _ => "compare",
    };
    let value = match kind {
        "BigInt" => integer_binary(method, left_s, right_s),
        "Decimal" => decimal_binary(method, left_s, right_s),
        _ => rational_binary(method, left_s, right_s),
    };
    let value = value.map_err(|message| {
        let code = if message == "division by zero" {
            "SHK-R002"
        } else {
            "SHK-R001"
        };
        Diagnostic::new(code, span, message)
    })?;
    if method == "compare" {
        let order = value.integer();
        return Ok(V::Lit(Literal::Bool(match op {
            "<" => order < 0,
            "<=" => order <= 0,
            ">" => order > 0,
            _ => order >= 0,
        })));
    }
    let fields = BTreeMap::from([("canonical".to_owned(), value)]);
    Ok(V::Record(name.clone(), Arc::new(fields.into()), *depth))
}

/// Compare two values for `assert l OP r`, dispatching `std.exact` ordering
/// without dropping the operands needed for an assertion diff (ADR 0086).
pub(crate) fn compare(left: &V, op: &str, right: &V, span: Span) -> Fallible<bool> {
    if let (V::Record(name, a, _), V::Record(_, b, _)) = (left, right)
        && let Some(kind) = exact_kind(name).filter(|k| *k != "BigFloat")
        && !matches!(op, "==" | "!=")
    {
        let left_s = exact_text(a);
        let right_s = exact_text(b);
        let value = match kind {
            "BigInt" => integer_binary("compare", left_s, right_s),
            "Decimal" => decimal_binary("compare", left_s, right_s),
            _ => rational_binary("compare", left_s, right_s),
        }
        .map_err(|message| Diagnostic::new("SHK-R001", span, message))?;
        let order = value.integer();
        return Ok(match op {
            "<" => order < 0,
            "<=" => order <= 0,
            ">" => order > 0,
            _ => order >= 0,
        });
    }
    left.compare(op, right, span)
}

fn integer_binary(op: &str, left: &str, right: &str) -> Data<V> {
    let x = integer(left)?;
    let y = integer(right)?;
    match op {
        "compare" => Ok(int(x.cmp(&y) as i64)),
        "add" => encode((x + y).to_string()),
        "sub" => encode((x - y).to_string()),
        "mul" => encode((x * y).to_string()),
        "div" if y.is_zero() => Err("division by zero".into()),
        "rem" if y.is_zero() => Err("division by zero".into()),
        "div" => encode((x / y).to_string()),
        "rem" => encode((x % y).to_string()),
        _ => unreachable!(),
    }
}

fn rational_binary(op: &str, left: &str, right: &str) -> Data<V> {
    let x = rational(left)?;
    let y = rational(right)?;
    match op {
        "compare" => Ok(int(x.cmp(&y) as i64)),
        "add" => encode((x + y).to_string()),
        "sub" => encode((x - y).to_string()),
        "mul" => encode((x * y).to_string()),
        "div" if y.is_zero() => Err("division by zero".into()),
        "div" => encode((x / y).to_string()),
        _ => unreachable!(),
    }
}

fn decimal_scaled(s: &str) -> Data<(BigInt, u32)> {
    let (mantissa, n) = decimal_parts(bounded(s)?)?;
    scale(n.into())?;
    Ok((mantissa, n))
}

fn align_decimals(mut mx: BigInt, sx: u32, mut my: BigInt, sy: u32) -> (BigInt, BigInt, u32) {
    if sx < sy {
        mx *= power(sy - sx);
        (mx, my, sy)
    } else if sy < sx {
        my *= power(sx - sy);
        (mx, my, sx)
    } else {
        (mx, my, sx)
    }
}

fn decimal_binary(op: &str, left: &str, right: &str) -> Data<V> {
    let (mx, sx) = decimal_scaled(left)?;
    let (my, sy) = decimal_scaled(right)?;
    match op {
        "compare" => {
            let (mx, my, _) = align_decimals(mx, sx, my, sy);
            Ok(int(mx.cmp(&my) as i64))
        }
        "add" => {
            let (mx, my, n) = align_decimals(mx, sx, my, sy);
            encode(format_decimal(mx + my, n))
        }
        "sub" => {
            let (mx, my, n) = align_decimals(mx, sx, my, sy);
            encode(format_decimal(mx - my, n))
        }
        "mul" => {
            let n = scale(i64::from(sx) + i64::from(sy))?;
            encode(format_decimal(mx * my, n))
        }
        _ => unreachable!(),
    }
}

fn rational(s: &str) -> Data<Ratio> {
    let (numer, denom) = bounded(s)?.split_once('/').unwrap_or((s, "1"));
    let denominator = integer(denom)?;
    if denominator.is_zero() {
        return Err("zero denominator".into());
    }
    Ok(Ratio::new(integer(numer)?, denominator))
}

fn scale(n: i64) -> Data<u32> {
    if (0..=MAX_SCALE).contains(&n) {
        Ok(n as u32)
    } else {
        Err("expected scale in 0..1024".into())
    }
}

fn power(n: u32) -> BigInt {
    if n <= 18 {
        BigInt::from(10u64.pow(n))
    } else {
        BigInt::from(10u8).pow(n)
    }
}

// Each caller first bounds the full input, including any exponent.
fn decimal_parts(s: &str) -> Data<(BigInt, u32)> {
    let (whole, fraction) = match s.split_once('.') {
        Some((whole, fraction)) if digits(fraction) => (whole, fraction),
        Some(_) => return Err("invalid decimal".into()),
        None => (s, ""),
    };
    if !digits(whole.strip_prefix(['-', '+']).unwrap_or(whole)) {
        return Err("invalid decimal".into());
    }
    let mantissa = if fraction.is_empty() {
        whole.parse().map_err(|_| "invalid decimal")?
    } else {
        let mut combined = String::with_capacity(whole.len() + fraction.len());
        combined.push_str(whole);
        combined.push_str(fraction);
        combined.parse().map_err(|_| "invalid decimal")?
    };
    Ok((mantissa, fraction.len() as u32))
}

fn decimal(s: &str) -> Data<(Ratio, u32)> {
    let (mantissa, n) = decimal_scaled(s)?;
    Ok((Ratio::new(mantissa, power(n)), n))
}

// Round once, after the exact operation. The remainder has the sign of the
// numerator. This handles negative ties and avoids printing a negative zero.
fn round_integer(units: BigInt, denom: &BigInt, mode: &str) -> Data<BigInt> {
    let mut q = &units / denom;
    let rem = &units - &q * denom;
    let step = match mode {
        "toward_zero" => false,
        "floor" => rem.is_negative(),
        "ceil" => rem.is_positive(),
        "half_even" => {
            let twice = rem.abs() * 2;
            twice > *denom || (twice == *denom && !(&q % 2u8).is_zero())
        }
        _ => return Err("unknown rounding mode".into()),
    };
    if step {
        q += units.signum();
    }
    Ok(q)
}

fn format_decimal(q: BigInt, n: u32) -> String {
    let n = n as usize;
    let mut s = format!("{:0width$}", q.abs(), width = n + 1);
    if n > 0 {
        s.insert(s.len() - n, '.');
    }
    if q.is_negative() {
        s.insert(0, '-');
    }
    s
}

fn quantize(value: Ratio, n: u32, mode: &str) -> Data<V> {
    let q = round_integer(value.numer() * power(n), value.denom(), mode)?;
    encode(format_decimal(q, n))
}

// A p-bit significand with leading bit at 2^e has a least significant
// bit at 2^(e+1-p). The smallest possible unit, 2^-12287, needs at most
// 12287 fractional digits in decimal. Every result fits the input limit.
const FLOAT_LIMIT: usize = 16384;
const MAX_BITS: i64 = 4096;
const EXP_LIMIT: i32 = 8192;

fn float_input(s: &str) -> Data<Ratio> {
    if s.len() > FLOAT_LIMIT {
        return Err("BigFloat input exceeds 16384 bytes".into());
    }
    let (mantissa, exponent) = s.split_once(['e', 'E']).unwrap_or((s, "0"));
    let exp = exponent
        .parse::<i32>()
        .ok()
        .filter(|e| (-EXP_LIMIT..=EXP_LIMIT).contains(e))
        .ok_or("invalid BigFloat decimal exponent")?;
    let (n, places) = decimal_parts(mantissa)?;
    let shift = exp - places as i32;
    Ok(if shift >= 0 {
        Ratio::from_integer(n * power(shift as u32))
    } else {
        Ratio::new(n, power(shift.unsigned_abs()))
    })
}

fn round_float(value: Ratio, bits: i64, mode: &str) -> Data<V> {
    if !(2..=MAX_BITS).contains(&bits) {
        return Err("expected BigFloat precision in 2..4096 bits".into());
    }
    // Normalize the exact fraction to [1, 2) in magnitude using integer
    // comparisons. The bit-length estimate can be one too large.
    let (mut n, mut d) = value.into_raw();
    let mut exp = n.bits() as i32 - d.bits() as i32;
    if exp < 0 {
        n <<= exp.unsigned_abs();
    } else {
        d <<= exp as u32;
    }
    if n.magnitude() < d.magnitude() {
        n <<= 1u32;
        exp -= 1;
    }
    let places = bits as u32 - 1;
    let q = round_integer(n << places, &d, mode)?;
    if q.is_zero() {
        return Ok(string("0".into()));
    }

    // Account for a carry into the next exponent *after* rounding.
    let shift = exp - places as i32;
    let rounded_exp = shift + q.bits() as i32 - 1;
    if !(-EXP_LIMIT..EXP_LIMIT).contains(&rounded_exp) {
        return Err("BigFloat exponent out of range".into());
    }
    // Render q * 2^shift exactly. Cancel factors of two before converting
    // 1/2^k to 5^k/10^k so the canonical encoding has no trailing fraction zeros.
    if shift >= 0 {
        return Ok(string((q << shift as u32).to_string()));
    }
    let k = shift.unsigned_abs();
    let cancel = (q.trailing_zeros().unwrap() as u32).min(k);
    let k = k - cancel;
    let digits = (q >> cancel) * BigInt::from(5).pow(k);
    Ok(string(format_decimal(digits, k)))
}

fn decimal_op(op: &str, a: &[V]) -> Data<V> {
    match op {
        "parse" => {
            let (mx, sx) = decimal_scaled(text(&a[0]))?;
            encode(format_decimal(mx, sx))
        }
        "round" | "to_decimal" => {
            let (mx, sx) = decimal_scaled(text(&a[0]))?;
            let target = scale(a[1].integer())?;
            let mode = text(&a[2]);
            if !matches!(mode, "toward_zero" | "floor" | "ceil" | "half_even") {
                return Err("unknown rounding mode".into());
            }
            if target >= sx {
                let scaled = if target == sx {
                    mx
                } else {
                    mx * power(target - sx)
                };
                encode(format_decimal(scaled, target))
            } else {
                let q = round_integer(mx, &power(sx - target), mode)?;
                encode(format_decimal(q, target))
            }
        }
        "to_bigfloat" => {
            let (x, _) = decimal(text(&a[0]))?;
            round_float(x, a[1].integer(), text(&a[2]))
        }
        "compare" | "add" | "sub" | "mul" => decimal_binary(op, text(&a[0]), text(&a[1])),
        "div" => {
            let (mut mx, sx) = decimal_scaled(text(&a[0]))?;
            let (mut my, sy) = decimal_scaled(text(&a[1]))?;
            if my.is_zero() {
                return Err("division by zero".into());
            }
            let target = scale(a[2].integer())?;
            let mode = text(&a[3]);
            if my.is_negative() {
                mx = -mx;
                my = -my;
            }
            let shift = i64::from(target) + i64::from(sy) - i64::from(sx);
            let q = if shift >= 0 {
                round_integer(mx * power(shift as u32), &my, mode)?
            } else {
                round_integer(mx, &(my * power((-shift) as u32)), mode)?
            };
            encode(format_decimal(q, target))
        }
        _ => unreachable!(),
    }
}

fn ratio_op(kind: &str, op: &str, a: &[V]) -> Data<V> {
    if kind == "Decimal" {
        return decimal_op(op, a);
    }
    let parse = |value| match kind {
        "Rational" => rational(text(value)).map(|r| (r, 0)),
        "BigFloat" => float_input(text(value)).map(|r| (r, 0)),
        _ => decimal(text(value)),
    };
    let (x, sx) = parse(&a[0])?;
    let (value, n) = match op {
        "parse" if kind != "BigFloat" => (x, sx),
        "parse" | "to_bigfloat" => return round_float(x, a[1].integer(), text(&a[2])),
        "round" | "to_decimal" => return quantize(x, scale(a[1].integer())?, text(&a[2])),
        _ => {
            let (y, sy) = parse(&a[1])?;
            match op {
                "compare" => return Ok(int(x.cmp(&y) as i64)),
                "add" => (x + y, sx.max(sy)),
                "sub" => (x - y, sx.max(sy)),
                "mul" => (x * y, scale(i64::from(sx + sy))?),
                "div" if y.is_zero() => return Err("division by zero".into()),
                "div" if kind == "Decimal" => {
                    return quantize(x / y, scale(a[2].integer())?, text(&a[3]));
                }
                "div" => (x / y, 0),
                _ => unreachable!(),
            }
        }
    };
    match kind {
        "Decimal" => quantize(value, n, "toward_zero"),
        "BigFloat" => round_float(value, a[2].integer(), text(&a[3])),
        _ => encode(value.to_string()),
    }
}

// Convert the rounded binary value back to its exact fraction before deciding
// whether one outward ULP is needed. Exactly representable bounds stay tight.
fn outward(r: &Ratio, lower: bool) -> Data<f64> {
    let overflow = "interval has no finite enclosure";
    let x = r.to_f64().ok_or(overflow)?;
    let nearest = Ratio::from_float(x).ok_or(overflow)?;
    let bound = if lower && nearest > *r {
        x.next_down()
    } else if !lower && nearest < *r {
        x.next_up()
    } else {
        x
    };
    bound
        .is_finite()
        .then_some(bound)
        .ok_or_else(|| overflow.into())
}

fn interval_op(op: &str, a: &[V], span: Span) -> Data<V> {
    let bounds = |pair: &[V]| -> Data<[Ratio; 2]> {
        let endpoint = |v: &V| {
            if matches!(v, V::Tracked(..)) {
                crate::autodiff::unsupported();
            }
            Ratio::from_float(v.float().unwrap()).ok_or("non-finite interval endpoint")
        };
        let lo = endpoint(&pair[0])?;
        let hi = endpoint(&pair[1])?;
        if lo > hi {
            return Err("reversed interval".into());
        }
        Ok([lo, hi])
    };
    let [x, y] = bounds(a)?;
    let [lo, hi] = if op == "new" {
        [x, y]
    } else {
        let [u, v] = bounds(&a[2..])?;
        match op {
            "add" => [x + u, y + v],
            "sub" => [x - v, y - u],
            "div" if !u.is_positive() && !v.is_negative() => {
                return Err("divisor interval contains zero".into());
            }
            "mul" | "div" => {
                let f = |a: &Ratio, b: &Ratio| if op == "mul" { a * b } else { a / b };
                let mut candidates = [f(&x, &u), f(&x, &v), f(&y, &u), f(&y, &v)];
                candidates.sort_unstable();
                let [lo, _, _, hi] = candidates;
                [lo, hi]
            }
            _ => unreachable!(),
        }
    };
    let float = |x| V::Lit(Literal::Float(x));
    V::variant(
        TUPLE,
        vec![float(outward(&lo, true)?), float(outward(&hi, false)?)],
        span,
    )
    .map_err(|d| d.message)
}
