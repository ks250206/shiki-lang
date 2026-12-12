//! Shiki's public wrappers keep their canonical encodings private. Validate
//! even direct primitive calls, and never use binary floats to parse decimals.
use super::{Data, int, string, text};
use crate::value::Value as V;
use num_bigint::BigInt;
use num_rational::BigRational as Ratio;
use num_traits::{Signed, ToPrimitive, Zero};
use shiki_syntax::{Fallible, Literal, Span, TUPLE};

const LIMIT: usize = 4096;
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
    if op == "parse" {
        return encode(x.to_string());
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
        _ => unreachable!(),
    };
    encode(z.to_string())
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
    BigInt::from(10).pow(n)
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
    let mantissa = format!("{whole}{fraction}")
        .parse()
        .map_err(|_| "invalid decimal")?;
    Ok((mantissa, fraction.len() as u32))
}

fn decimal(s: &str) -> Data<(Ratio, u32)> {
    let (mantissa, n) = decimal_parts(bounded(s)?)?;
    scale(n.into())?;
    Ok((Ratio::new(mantissa, power(n)), n))
}

// Round once, after the exact operation. The remainder has the sign of the
// numerator. This handles negative ties and avoids printing a negative zero.
fn round_integer(units: BigInt, denom: &BigInt, mode: &str) -> Data<BigInt> {
    let mut q = &units / denom;
    let rem = &units % denom;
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

fn ratio_op(kind: &str, op: &str, a: &[V]) -> Data<V> {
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
