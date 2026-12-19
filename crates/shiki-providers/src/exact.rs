//! Text ABI for std.exact. Keep rounding in sync with standard/exact.rs.
//! All arithmetic before the final rounding step is exact.
use super::abi::{Output, text};
use num_bigint::BigInt;
use num_rational::BigRational as Ratio;
use num_traits::{One, Signed, ToPrimitive, Zero};

const LIMIT: usize = 1 << 20;
const LIMIT_BITS: u64 = 3_483_295;
const MAX_SCALE: u32 = 1024;

fn digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit())
}
fn integer(s: &str) -> Option<BigInt> {
    if !digits(s.strip_prefix(['-', '+']).unwrap_or(s)) {
        return None;
    }
    s.parse().ok()
}

fn bigint(op: &str, x: BigInt, args: &[&str]) -> Option<String> {
    let [s] = args else {
        return match (op, args) {
            ("parse" | "format", []) => Some(x.to_string()),
            ("neg", []) => Some((-x).to_string()),
            ("abs", []) => Some(x.abs().to_string()),
            ("isqrt", []) if !x.is_negative() => Some(x.sqrt().to_string()),
            _ => None,
        };
    };
    let result = if op == "pow" {
        let e = s.parse::<i64>().ok()?;
        if e < 0 {
            return None;
        }
        if x.bits() <= 1 {
            if e == 0 || (x.is_negative() && e % 2 == 0) {
                BigInt::one()
            } else {
                x
            }
        } else {
            // |x|^e >= 2^((bits-1)*e). Check before allocating the power.
            if (x.bits() - 1).saturating_mul(e as u64) > LIMIT_BITS {
                return None;
            }
            x.pow(e as u32)
        }
    } else {
        let y = integer(s)?;
        match op {
            "add" => x + y,
            "sub" => x - y,
            "mul" => x * y,
            "div" if !y.is_zero() => x / y,
            "rem" if !y.is_zero() => x % y,
            "cmp" => BigInt::from(x.cmp(&y) as i8),
            "gcd" => {
                let (mut a, mut b) = (x.abs(), y.abs());
                while !b.is_zero() {
                    let r = a % &b;
                    a = b;
                    b = r;
                }
                a
            }
            _ => return None,
        }
    };
    (result.bits() <= LIMIT_BITS).then(|| result.to_string())
}

fn rational(s: &str) -> Option<Ratio> {
    let (n, d) = s.split_once('/').unwrap_or((s, "1"));
    let d = integer(d)?;
    if d.is_zero() {
        return None;
    }
    Some(Ratio::new(integer(n)?, d))
}

fn decimal_parts(s: &str) -> Option<(BigInt, u32)> {
    let Some((whole, frac)) = s.split_once('.') else {
        return Some((integer(s)?, 0));
    };
    if !digits(frac) || !digits(whole.strip_prefix(['-', '+']).unwrap_or(whole)) {
        return None;
    }
    Some((format!("{whole}{frac}").parse().ok()?, frac.len() as u32))
}

fn scale(n: &str) -> Option<u32> {
    n.parse().ok().filter(|n| *n <= MAX_SCALE)
}
fn power(n: u32) -> BigInt {
    BigInt::from(10).pow(n)
}
// Round once, after the exact operation. The remainder has the sign of the
// numerator. This handles negative ties and avoids printing a negative zero.
fn round_integer(units: BigInt, denom: &BigInt, mode: &str) -> Option<BigInt> {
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
        _ => return None,
    };
    if step {
        q += units.signum();
    }
    Some(q)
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

// A p-bit significand with leading bit at 2^e has a least significant
// bit at 2^(e+1-p). The smallest possible unit, 2^-12287, needs at most
// 12287 fractional digits in decimal. Every result fits the input limit.
const FLOAT_LIMIT: usize = 16384;
const MAX_BITS: i64 = 4096;
const EXP_LIMIT: i32 = 8192;

fn float_input(s: &str) -> Option<Ratio> {
    if s.len() > FLOAT_LIMIT {
        return None;
    }
    let (mantissa, exponent) = s.split_once(['e', 'E']).unwrap_or((s, "0"));
    let exp = exponent
        .parse::<i32>()
        .ok()
        .filter(|e| (-EXP_LIMIT..=EXP_LIMIT).contains(e))?;
    let (n, places) = decimal_parts(mantissa)?;
    let shift = exp - places as i32;
    Some(if shift >= 0 {
        Ratio::from_integer(n * power(shift as u32))
    } else {
        Ratio::new(n, power(shift.unsigned_abs()))
    })
}

fn round_float(value: Ratio, bits: i64, mode: &str) -> Option<String> {
    if !(2..=MAX_BITS).contains(&bits) {
        return None;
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
        return Some("0".into());
    }

    // Account for a carry into the next exponent *after* rounding.
    let shift = exp - places as i32;
    let rounded_exp = shift + q.bits() as i32 - 1;
    if !(-EXP_LIMIT..EXP_LIMIT).contains(&rounded_exp) {
        return None;
    }
    // Render q * 2^shift exactly. Cancel factors of two before converting
    // 1/2^k to 5^k/10^k so the canonical encoding has no trailing fraction zeros.
    if shift >= 0 {
        return Some((q << shift as u32).to_string());
    }
    let k = shift.unsigned_abs();
    let cancel = (q.trailing_zeros().unwrap() as u32).min(k);
    let k = k - cancel;
    let digits = (q >> cancel) * BigInt::from(5).pow(k);
    Some(format_decimal(digits, k))
}

// Convert the rounded binary value back to its exact fraction before deciding
// whether one outward ULP is needed. Exactly representable bounds stay tight.
fn outward(r: &Ratio, lower: bool) -> Option<f64> {
    let x = r.to_f64()?;
    let nearest = Ratio::from_float(x)?;
    let bound = if lower && nearest > *r {
        x.next_down()
    } else if !lower && nearest < *r {
        x.next_up()
    } else {
        x
    };
    bound.is_finite().then_some(bound)
}

fn interval(op: &str, args: &[&str]) -> Option<String> {
    let bounds = |a: &str, b: &str| {
        let x = Ratio::from_float(a.parse::<f64>().ok()?)?;
        let y = Ratio::from_float(b.parse::<f64>().ok()?)?;
        (x <= y).then_some((x, y))
    };
    let [a, b, rest @ ..] = args else {
        return None;
    };
    let (x, y) = bounds(a, b)?;
    let (lo, hi) = match (op, rest) {
        ("new", []) => (x, y),
        (_, [c, d]) => {
            let (u, v) = bounds(c, d)?;
            match op {
                "add" => (x + u, y + v),
                "sub" => (x - v, y - u),
                "div" if !u.is_positive() && !v.is_negative() => return None,
                "mul" | "div" => {
                    let f = |a: &Ratio, b: &Ratio| if op == "mul" { a * b } else { a / b };
                    let mut values = [f(&x, &u), f(&x, &v), f(&y, &u), f(&y, &v)];
                    values.sort_unstable();
                    let [lo, _, _, hi] = values;
                    (lo, hi)
                }
                _ => return None,
            }
        }
        _ => return None,
    };
    Some(format!(
        "[{},{}]",
        outward(&lo, true)?,
        outward(&hi, false)?
    ))
}

fn quantize(value: &Ratio, n: u32, mode: &str) -> Option<String> {
    Some(format_decimal(
        round_integer(value.numer() * power(n), value.denom(), mode)?,
        n,
    ))
}

fn number(kind: &str, s: &str) -> Option<(Ratio, u32)> {
    match kind {
        "decimal" => {
            let (m, n) = decimal_parts(s)?;
            if n > MAX_SCALE {
                return None;
            }
            Some((Ratio::new(m, power(n)), n))
        }
        "rational" => Some((rational(s)?, 0)),
        "bigfloat" => Some((float_input(s)?, 0)),
        _ => None,
    }
}

fn arithmetic(op: &str, kind: &str, s: &str, args: &[&str]) -> Option<String> {
    let (x, sx) = number(kind, s)?;
    match (op, args) {
        ("parse" | "format" | "to_bigfloat", [bits, mode])
            if kind == "bigfloat" || op == "to_bigfloat" =>
        {
            return round_float(x, bits.parse().ok()?, mode);
        }
        ("round" | "to_decimal", [n, mode]) => return quantize(&x, scale(n)?, mode),
        ("numer", []) if kind == "rational" => return Some(x.numer().to_string()),
        ("denom", []) if kind == "rational" => return Some(x.denom().to_string()),
        _ => {}
    }
    let (value, n) = match (op, args) {
        ("parse" | "format", []) if kind != "bigfloat" => (x, sx),
        ("neg", []) if kind != "bigfloat" => (-x, sx),
        ("abs", []) if kind != "bigfloat" => (x.abs(), sx),
        (_, [s, rest @ ..]) => {
            let (y, sy) = number(kind, s)?;
            if op == "cmp" && rest.is_empty() {
                return Some((x.cmp(&y) as i8).to_string());
            }
            let result = match op {
                "add" => x + y,
                "sub" => x - y,
                "mul" => x * y,
                "div" if !y.is_zero() => x / y,
                _ => return None,
            };
            match (kind, op, rest) {
                ("bigfloat", _, [bits, mode]) => {
                    return round_float(result, bits.parse().ok()?, mode);
                }
                ("decimal", "div", [n, mode]) => return quantize(&result, scale(n)?, mode),
                ("decimal", "div", []) => {
                    // ABI v1 also accepts exact terminating division without a rounding mode.
                    let mut scaled = result;
                    for n in 0..=MAX_SCALE {
                        if scaled.is_integer() {
                            return Some(format_decimal(scaled.to_integer(), n));
                        }
                        scaled *= BigInt::from(10);
                    }
                    return None;
                }
                ("rational" | "decimal", _, []) => {
                    (result, if op == "mul" { sx + sy } else { sx.max(sy) })
                }
                _ => return None,
            }
        }
        _ => return None,
    };
    match kind {
        "decimal" if n <= MAX_SCALE => quantize(&value, n, "toward_zero"),
        "rational" => Some(value.to_string()),
        _ => None,
    }
}

pub(super) fn run(op: &str, args: &[&[u8]]) -> Output {
    if args.iter().any(|s| s.len() > LIMIT) {
        return None;
    }
    let args = args.iter().map(|s| text(s)).collect::<Option<Vec<_>>>()?;
    let [kind, x, rest @ ..] = args.as_slice() else {
        return None;
    };
    let op = if op == "compare" { "cmp" } else { op };
    let out = match *kind {
        "interval" => interval(op, &args[1..])?,
        "bigint" => bigint(op, integer(x)?, rest)?,
        _ => arithmetic(op, kind, x, rest)?,
    };
    (out.len() <= LIMIT).then(|| out.into_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn check(op: &str, args: &[&str], want: &str) {
        let bytes = args.iter().map(|s| s.as_bytes()).collect::<Vec<_>>();
        assert_eq!(
            run(op, &bytes).as_deref(),
            Some(want.as_bytes()),
            "{op} {args:?}"
        );
    }
    #[test]
    fn integers() {
        for (op, a, b, want) in [
            ("div", "-17", "5", "-3"),
            ("rem", "-17", "5", "-2"),
            ("gcd", "-42", "30", "6"),
            ("pow", "-1", "9223372036854775807", "-1"),
            ("pow", "0", "0", "1"),
            ("cmp", "1", "2", "-1"),
        ] {
            check(op, &["bigint", a, b], want);
        }
        check("isqrt", &["bigint", "80"], "8");
        check("neg", &["bigint", "+001"], "-1");
        assert!(run("pow", &[b"bigint", b"2", b"100000000"]).is_none());
        assert!(run("parse", &[b"bigint", &vec![b'0'; LIMIT + 1]]).is_none());
        assert!(run("rem", &[b"bigint", b"1", b"0"]).is_none());
    }
    #[test]
    fn decimals() {
        for s in ["1.", ".5", "1_0.5", "--1", "-", "1.+5", "1.２"] {
            assert!(run("parse", &[b"decimal", s.as_bytes()]).is_none());
        }
        check("add", &["decimal", "1.20", "0.3"], "1.50");
        check("sub", &["decimal", "0.1", "1.20"], "-1.10");
        check("abs", &["decimal", "-0.010"], "0.010");
        check("cmp", &["decimal", "1.0", "1"], "0");
        for (mode, want) in [
            ("toward_zero", "-1.2"),
            ("ceil", "-1.2"),
            ("floor", "-1.3"),
            ("half_even", "-1.2"),
        ] {
            check("round", &["decimal", "-1.25", "1", mode], want);
        }
        assert!(run("round", &[b"decimal", b"1", b"1025", b"floor"]).is_none());
        assert!(run("div", &[b"decimal", b"1", b"3"]).is_none());
    }
    #[test]
    fn fractions_and_floats() {
        check("numer", &["rational", "4/-6"], "-2");
        check("denom", &["rational", "4/-6"], "3");
        check("to_decimal", &["rational", "1/8", "2", "half_even"], "0.12");
        check("to_bigfloat", &["rational", "1/3", "3", "ceil"], "0.375");
        check(
            "parse",
            &["bigfloat", "125e-2", "4096", "half_even"],
            "1.25",
        );
        check("add", &["bigfloat", "1", "0.25", "2", "half_even"], "1");
        assert!(run("parse", &[b"bigfloat", b"1", b"4097", b"ceil"]).is_none());
        assert!(run("parse", &[b"bigfloat", b"1e8192", b"2", b"ceil"]).is_none());
    }
    #[test]
    fn intervals() {
        check("new", &["interval", "1", "2"], "[1,2]");
        check(
            "div",
            &["interval", "1", "1", "3", "3"],
            "[0.3333333333333333,0.33333333333333337]",
        );
        check("sub", &["interval", "1", "2", "3", "5"], "[-4,-1]");
        assert!(run("div", &[b"interval", b"1", b"2", b"-1", b"1"]).is_none());
        assert!(run("new", &[b"interval", b"2", b"1"]).is_none());
    }
}
