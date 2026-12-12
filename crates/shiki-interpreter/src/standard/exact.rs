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
        "Rational" | "Decimal" => ratio_op(kind, op, a),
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

fn decimal(s: &str) -> Data<(Ratio, u32)> {
    let Some((whole, fraction)) = bounded(s)?.split_once('.') else {
        return Ok((Ratio::from_integer(integer(s)?), 0));
    };
    if !digits(whole.strip_prefix(['-', '+']).unwrap_or(whole)) || !digits(fraction) {
        return Err("invalid decimal".into());
    }
    let n = scale(fraction.len() as i64)?;
    let mantissa = integer(&format!("{whole}{fraction}"))?;
    Ok((Ratio::new(mantissa, power(n)), n))
}

// Round once, after the exact operation. The remainder has the sign of the
// numerator. This handles negative ties and avoids printing a negative zero.
fn quantize(value: Ratio, n: u32, mode: &str) -> Data<V> {
    let units = value.numer() * power(n);
    let denom = value.denom();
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
    let n = n as usize;
    let mut s = format!("{:0width$}", q.abs(), width = n + 1);
    if n > 0 {
        s.insert(s.len() - n, '.');
    }
    if q.is_negative() {
        s.insert(0, '-');
    }
    encode(s)
}

fn ratio_op(kind: &str, op: &str, a: &[V]) -> Data<V> {
    let parse = |value| {
        if kind == "Rational" {
            rational(text(value)).map(|r| (r, 0))
        } else {
            decimal(text(value))
        }
    };
    let (x, sx) = parse(&a[0])?;
    let (value, n) = match op {
        "parse" => (x, sx),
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
    if kind == "Decimal" {
        quantize(value, n, "toward_zero")
    } else {
        encode(value.to_string())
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
