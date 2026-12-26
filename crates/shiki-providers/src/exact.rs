//! Text and packed BigInt ABI for std.exact. Keep rounding in sync with standard/exact.rs.
//! All arithmetic before the final rounding step is exact.
use super::abi::{Output, text};
use super::interval_math;
use num_bigint::{BigInt, BigUint, Sign};
use num_rational::BigRational as Ratio;
use num_traits::{One, Signed, ToPrimitive, Zero};
use std::cmp::Ordering;

const LIMIT: usize = 1 << 20;
const LIMIT_BITS: u64 = 3_483_295;
const MAX_SCALE: u32 = 1024;
const OVER: &str = "exact number exceeds 1048576 bytes";
const SCALE: &str = "expected scale in 0..1024";
const PRECISION: &str = "expected BigFloat precision in 2..4096 bits";
const ZERO_DIVISOR: &str = "division by zero";
type Exact<T> = Result<T, &'static str>;

fn digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit())
}
fn integer(s: &str) -> Option<BigInt> {
    if !digits(s.strip_prefix(['-', '+']).unwrap_or(s)) {
        return None;
    }
    s.parse().ok()
}

// Preserve the text ABI. The facade uses bigint-le for intermediate values:
// Ints are canonical ASCII (including bigint_from_int), larger magnitudes
// are a sign byte and little-endian words. No process-local handles.
fn fits(x: &BigInt) -> bool {
    // 10^1048576 and 10^1048575 have 3483295 and 3483291 bits.
    let negative = x.is_negative();
    let boundary = if negative { LIMIT_BITS - 4 } else { LIMIT_BITS };
    if x.bits() != boundary {
        return x.bits() < boundary;
    }
    x.magnitude() < &BigUint::from(10u8).pow((LIMIT - usize::from(negative)) as u32)
}

fn unpack(bytes: &[u8]) -> Option<BigInt> {
    match bytes.split_first()? {
        (sign @ (0 | 1), words) if words.len().is_multiple_of(8) && !words.is_empty() => {
            if words.ends_with(&[0; 8]) {
                return None;
            }
            let sign = if *sign == 0 { Sign::Plus } else { Sign::Minus };
            let digits = words
                .as_chunks::<4>()
                .0
                .iter()
                .copied()
                .map(u32::from_le_bytes)
                .collect();
            let x = BigInt::new(sign, digits);
            (x.to_i64().is_none() && fits(&x)).then_some(x)
        }
        _ => text(bytes)?.parse::<i64>().ok().map(BigInt::from),
    }
}

fn pack(x: BigInt) -> Vec<u8> {
    if let Some(n) = x.to_i64() {
        return n.to_string().into_bytes();
    }
    let mut bytes = vec![0; 1 + 8 * x.iter_u64_digits().len()];
    bytes[0] = u8::from(x.is_negative());
    for (dst, word) in bytes[1..]
        .as_chunks_mut::<8>()
        .0
        .iter_mut()
        .zip(x.iter_u64_digits())
    {
        *dst = word.to_le_bytes();
    }
    bytes
}

// Spigot-style programs combine a large value with a small or similar one.
// Work on the transfer words directly so these operations neither decode
// their operands nor allocate anything but the reply. None selects BigInt.
type Word = [u8; 8];
struct Packed<'a> {
    negative: bool,
    small: [Word; 1],
    large: &'a [Word],
}

impl<'a> Packed<'a> {
    fn new(bytes: &'a [u8]) -> Option<Self> {
        if let (sign @ (0 | 1), words) = bytes.split_first()? {
            let (large, rest) = words.as_chunks::<8>();
            let bits = bit_len(large);
            let canonical = rest.is_empty() && !words.ends_with(&[0; 8]);
            // Leave malformed or boundary values to the complete checks.
            return (canonical && bits > 64 && bits < LIMIT_BITS - 4).then_some(Self {
                negative: *sign == 1,
                small: [[0; 8]],
                large,
            });
        }
        let n = text(bytes)?.parse::<i64>().ok()?;
        Some(Self {
            negative: n < 0,
            small: [n.unsigned_abs().to_le_bytes()],
            large: &[],
        })
    }
    /// Little-endian magnitude without leading zeros. Zero has no words.
    fn words(&self) -> &[Word] {
        if !self.large.is_empty() {
            self.large
        } else if self.small == [[0; 8]] {
            &[]
        } else {
            &self.small
        }
    }
}

fn bit_len(words: &[Word]) -> u64 {
    words.last().map_or(0, |w| {
        64 * words.len() as u64 - u64::from(u64::from_le_bytes(*w).leading_zeros())
    })
}

fn compare(a: &[Word], b: &[Word]) -> Ordering {
    a.len().cmp(&b.len()).then_with(|| {
        let word = |w: &Word| u64::from_le_bytes(*w);
        a.iter().rev().map(word).cmp(b.iter().rev().map(word))
    })
}

// v1 supplies a Vec. Native slots supply fresh, disjoint storage. Neither
// representation exposes partially initialized or non-canonical replies.
trait Destination {
    fn reserve_bytes(&mut self, len: usize) -> Option<&mut [u8]>;

    fn copy(&mut self, bytes: &[u8]) -> Option<usize> {
        self.reserve_bytes(bytes.len())?.copy_from_slice(bytes);
        Some(bytes.len())
    }
}
impl Destination for Vec<u8> {
    fn reserve_bytes(&mut self, len: usize) -> Option<&mut [u8]> {
        self.resize(len, 0);
        Some(self)
    }
}
impl Destination for &mut [u8] {
    fn reserve_bytes(&mut self, len: usize) -> Option<&mut [u8]> {
        self.get_mut(..len)
    }
}

/// Fill the reply from the low word up. The last word may be zero.
fn reply(
    dst: &mut impl Destination,
    negative: bool,
    len: usize,
    fill: impl FnOnce(&mut [Word]),
) -> Option<usize> {
    let bytes = dst.reserve_bytes(1 + 8 * len)?;
    bytes[0] = u8::from(negative);
    fill(bytes[1..].as_chunks_mut::<8>().0);
    // Restore the canonical form: no zero words, and text within i64.
    let words = bytes[1..].as_chunks::<8>().0;
    let len = words
        .iter()
        .rposition(|w| *w != [0; 8])
        .map_or(0, |i| i + 1);
    let bits = bit_len(&words[..len]);
    if bits >= LIMIT_BITS - 4 {
        return None;
    }
    if bits <= 64 {
        let n = words[..len].first().map_or(0, |w| u64::from_le_bytes(*w));
        let n = if bytes[0] == 1 {
            -i128::from(n)
        } else {
            i128::from(n)
        };
        if let Ok(n) = i64::try_from(n) {
            return dst.copy(n.to_string().as_bytes());
        }
    }
    Some(1 + 8 * len)
}

fn add(dst: &mut impl Destination, a: &[Word], b: &[Word], negative: bool) -> Option<usize> {
    let (a, b) = if a.len() < b.len() { (b, a) } else { (a, b) };
    // Reserve a carry word only if the leading words can overflow.
    let top = |s: &[Word]| {
        let word = if s.len() == a.len() { s.last() } else { None };
        word.map_or(0, |w| u64::from_le_bytes(*w))
    };
    let spill = top(a).checked_add(top(b)).is_none_or(|sum| sum == u64::MAX);
    reply(dst, negative, a.len() + usize::from(spill), |out| {
        combine(out, a, b, u64::carrying_add);
    })
}

/// Requires a >= b.
fn subtract(dst: &mut impl Destination, a: &[Word], b: &[Word], negative: bool) -> Option<usize> {
    reply(dst, negative, a.len(), |out| {
        combine(out, a, b, u64::borrowing_sub);
    })
}

// Split at the end of the shorter magnitude so the carry chain needs no
// per-word tests. Once it clears, the rest of the longer operand is unchanged.
fn combine(out: &mut [Word], a: &[Word], b: &[Word], step: impl Fn(u64, u64, bool) -> (u64, bool)) {
    let (common, tail) = out.split_at_mut(b.len());
    let mut carry = false;
    for ((dst, x), y) in common.iter_mut().zip(a).zip(b) {
        let (word, next) = step(u64::from_le_bytes(*x), u64::from_le_bytes(*y), carry);
        *dst = word.to_le_bytes();
        carry = next;
    }
    let rest = &a[b.len()..];
    for (i, x) in rest.iter().enumerate() {
        if !carry {
            tail[i..rest.len()].copy_from_slice(&rest[i..]);
            break;
        }
        let (word, next) = step(u64::from_le_bytes(*x), 0, carry);
        tail[i] = word.to_le_bytes();
        carry = next;
    }
    if let Some(last) = tail.get_mut(rest.len()) {
        *last = u64::from(carry).to_le_bytes();
    }
}

fn scale_words(dst: &mut impl Destination, a: &[Word], n: u64, negative: bool) -> Option<usize> {
    // The product has either this many bits or one fewer.
    let bits = bit_len(a) + u64::from(64 - n.leading_zeros());
    reply(dst, negative, bits.div_ceil(64) as usize, |out| {
        let mut carry = 0;
        for (dst, x) in out.iter_mut().zip(a) {
            let (word, next) = u64::from_le_bytes(*x).carrying_mul(n, carry);
            *dst = word.to_le_bytes();
            carry = next;
        }
        if let Some(last) = out.get_mut(a.len()) {
            *last = carry.to_le_bytes();
        }
    })
}

/// Truncated quotient below 2^61. Dividing the leading 64 bits of the divisor
/// into the matching bits of the dividend overestimates it by at most one.
fn short_quotient(a: &[Word], b: &[Word]) -> Option<u64> {
    let (n, d) = (bit_len(a), bit_len(b));
    if d <= 128 || n > d + 60 {
        return None;
    }
    let shift = (d - 64) as usize;
    let word = |s: &[Word], i: usize| s.get(i).map_or(0, |w| u64::from_le_bytes(*w));
    let window = |s: &[Word], i: usize| {
        let (at, bits) = (shift / 64 + i, shift % 64);
        let pair = u128::from(word(s, at)) | (u128::from(word(s, at + 1)) << 64);
        (pair >> bits) as u64
    };
    let top = u128::from(window(a, 0)) | (u128::from(window(a, 1)) << 64);
    let divisor = u128::from(window(b, 0));
    let q = (top / divisor) as u64;
    // Each discarded suffix is below 2^shift. If the leading remainder
    // covers q units of that size, even q maximal suffixes cannot borrow.
    if top % divisor >= u128::from(q) {
        return Some(q);
    }
    // Subtract b * q from a. A final borrow means that q is one too large.
    let (mut carry, mut borrow) = (0, false);
    for i in 0..a.len().max(b.len() + 1) {
        let product = u128::from(word(b, i)) * u128::from(q) + u128::from(carry);
        carry = (product >> 64) as u64;
        let (rest, c) = word(a, i).overflowing_sub(product as u64);
        borrow = c | rest.overflowing_sub(u64::from(borrow)).1;
    }
    Some(q - u64::from(borrow))
}

fn packed_binary(op: &str, x: &[u8], y: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let len = packed_into(op, x, y, &mut out)?;
    out.truncate(len);
    Some(out)
}

fn packed_into(op: &str, x: &[u8], y: &[u8], dst: &mut impl Destination) -> Option<usize> {
    let (x, y) = (Packed::new(x)?, Packed::new(y)?);
    let (a, b) = (x.words(), y.words());
    match op {
        "cmp" => {
            let order = match (x.negative, y.negative) {
                (false, true) => Ordering::Greater,
                (true, false) => Ordering::Less,
                (false, false) => compare(a, b),
                (true, true) => compare(b, a),
            };
            dst.copy(match order {
                Ordering::Less => b"-1",
                Ordering::Equal => b"0",
                Ordering::Greater => b"1",
            })
        }
        "add" | "sub" => {
            let flipped = y.negative != (op == "sub");
            if x.negative == flipped {
                add(dst, a, b, x.negative)
            } else if compare(a, b).is_ge() {
                subtract(dst, a, b, x.negative)
            } else {
                subtract(dst, b, a, flipped)
            }
        }
        "mul" => {
            let negative = x.negative != y.negative;
            match (a, b) {
                ([n], other) | (other, [n]) => {
                    scale_words(dst, other, u64::from_le_bytes(*n), negative)
                }
                _ => None,
            }
        }
        "div" => reply(dst, x.negative != y.negative, 1, {
            let q = short_quotient(a, b)?;
            move |words| words[0] = q.to_le_bytes()
        }),
        _ => None,
    }
}

// The full path also handles single-word binary operands, division with a
// large quotient, remainders, two large factors and the decimal limit.
#[cfg(not(target_family = "wasm"))]
pub(super) fn binary(op: &str, a: &[u8], b: &[u8], mut dst: &mut [u8]) -> Option<usize> {
    if a.len() > LIMIT || b.len() > LIMIT {
        return None;
    }
    let op = match op {
        "compare" => "cmp",
        "add" | "sub" | "mul" | "div" | "rem" => op,
        _ => return None,
    };
    packed_into(op, a, b, &mut dst).or_else(|| dst.copy(&bigint_full(op, true, a, &[b]).ok()?))
}

fn bigint(op: &str, packed: bool, bytes: &[u8], args: &[&[u8]]) -> Exact<Vec<u8>> {
    if packed
        && let [other] = args
        && let Some(result) = packed_binary(op, bytes, other)
    {
        return Ok(result);
    }
    bigint_full(op, packed, bytes, args)
}

fn bigint_full(op: &str, packed: bool, bytes: &[u8], args: &[&[u8]]) -> Exact<Vec<u8>> {
    let parse = |s| {
        if packed {
            unpack(s)
        } else {
            text(s).and_then(integer)
        }
        .ok_or("invalid integer")
    };
    let x = if op == "parse" {
        text(bytes).and_then(integer).ok_or("invalid integer")?
    } else {
        parse(bytes)?
    };
    let result = match (op, args) {
        ("parse" | "format", []) => x,
        ("neg", []) => -x,
        ("abs", []) => x.abs(),
        ("isqrt", []) if x.is_negative() => return Err("isqrt of a negative number"),
        ("isqrt", []) => x.sqrt(),
        ("pow", [s]) => {
            let e = text(s)
                .and_then(|s| s.parse::<i64>().ok())
                .ok_or("invalid integer")?;
            if e < 0 {
                return Err("negative exponent");
            }
            if x.bits() <= 1 {
                if e == 0 || (x.is_negative() && e % 2 == 0) {
                    BigInt::one()
                } else {
                    x
                }
            } else {
                if (x.bits() - 1).saturating_mul(e as u64) > LIMIT_BITS {
                    return Err(OVER);
                }
                x.pow(e as u32)
            }
        }
        (_, [s]) => {
            let y = parse(s)?;
            match op {
                "add" => x + y,
                "sub" => x - y,
                "mul" => x * y,
                "div" | "rem" if y.is_zero() => return Err(ZERO_DIVISOR),
                "div" => x / y,
                "rem" => x % y,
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
                _ => return Err("invalid BigInt operation"),
            }
        }
        _ => return Err("invalid BigInt operation"),
    };
    if !fits(&result) {
        return Err(OVER);
    }
    Ok(if packed && op != "format" {
        pack(result)
    } else {
        result.to_string().into_bytes()
    })
}

fn rational(s: &str) -> Exact<Ratio> {
    let (n, d) = s.split_once('/').unwrap_or((s, "1"));
    let d = integer(d).ok_or("invalid integer")?;
    if d.is_zero() {
        return Err("zero denominator");
    }
    Ok(Ratio::new(integer(n).ok_or("invalid integer")?, d))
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

fn scale(n: &str) -> Exact<u32> {
    n.parse().ok().filter(|n| *n <= MAX_SCALE).ok_or(SCALE)
}
fn power(n: u32) -> BigInt {
    BigInt::from(10).pow(n)
}
// Round once, after the exact operation. The remainder has the sign of the
// numerator. This handles negative ties and avoids printing a negative zero.
fn round_integer(units: BigInt, denom: &BigInt, mode: &str) -> Exact<BigInt> {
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
        _ => return Err("unknown rounding mode"),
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

// A p-bit significand with leading bit at 2^e has a least significant
// bit at 2^(e+1-p). The smallest possible unit, 2^-12287, needs at most
// 12287 fractional digits in decimal. Every result fits the input limit.
const FLOAT_LIMIT: usize = 16384;
const MAX_BITS: i64 = 4096;
const EXP_LIMIT: i32 = 8192;

fn float_input(s: &str) -> Exact<Ratio> {
    if s.len() > FLOAT_LIMIT {
        return Err("BigFloat input exceeds 16384 bytes");
    }
    let (mantissa, exponent) = s.split_once(['e', 'E']).unwrap_or((s, "0"));
    let exp = exponent
        .parse::<i32>()
        .ok()
        .filter(|e| (-EXP_LIMIT..=EXP_LIMIT).contains(e))
        .ok_or("invalid BigFloat decimal exponent")?;
    let (n, places) = decimal_parts(mantissa).ok_or("invalid decimal")?;
    let shift = exp - places as i32;
    Ok(if shift >= 0 {
        Ratio::from_integer(n * power(shift as u32))
    } else {
        Ratio::new(n, power(shift.unsigned_abs()))
    })
}

fn round_float(value: Ratio, bits: i64, mode: &str) -> Exact<String> {
    if !(2..=MAX_BITS).contains(&bits) {
        return Err(PRECISION);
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
        return Ok("0".into());
    }

    // Account for a carry into the next exponent *after* rounding.
    let shift = exp - places as i32;
    let rounded_exp = shift + q.bits() as i32 - 1;
    if !(-EXP_LIMIT..EXP_LIMIT).contains(&rounded_exp) {
        return Err("BigFloat exponent out of range");
    }
    // Render q * 2^shift exactly. Cancel factors of two before converting
    // 1/2^k to 5^k/10^k so the canonical encoding has no trailing fraction zeros.
    if shift >= 0 {
        return Ok((q << shift as u32).to_string());
    }
    let k = shift.unsigned_abs();
    let cancel = (q.trailing_zeros().unwrap() as u32).min(k);
    let k = k - cancel;
    let digits = (q >> cancel) * BigInt::from(5).pow(k);
    Ok(format_decimal(digits, k))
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

// "interval" carries decimal text. "interval-bits" carries each endpoint as its
// IEEE 754 word in a signed Int, for guests whose decimal conversions round.
fn interval(op: &str, bits: bool, args: &[&str]) -> Exact<String> {
    let parse_f64 = |s: &str| -> Exact<f64> {
        if bits {
            let word = s.parse::<i64>().map_err(|_| "invalid integer")?;
            Ok(f64::from_bits(word as u64))
        } else {
            s.parse().map_err(|_| "non-finite interval endpoint")
        }
    };
    let format_pair = |(lo, hi): (f64, f64)| -> String {
        if bits {
            format!("{},{}", lo.to_bits() as i64, hi.to_bits() as i64)
        } else {
            format!("[{lo},{hi}]")
        }
    };
    let [a, b, rest @ ..] = args else {
        return Err("invalid interval operation");
    };
    match (op, rest) {
        ("sqr", []) => {
            return interval_math::interval_sqr(parse_f64(a)?, parse_f64(b)?).map(format_pair);
        }
        ("sqrt", []) => {
            return interval_math::interval_sqrt(parse_f64(a)?, parse_f64(b)?).map(format_pair);
        }
        ("exp", []) => {
            return interval_math::interval_exp(parse_f64(a)?, parse_f64(b)?).map(format_pair);
        }
        ("ln", []) => {
            return interval_math::interval_ln(parse_f64(a)?, parse_f64(b)?).map(format_pair);
        }
        ("sin", []) => {
            return interval_math::interval_sin(parse_f64(a)?, parse_f64(b)?).map(format_pair);
        }
        ("cos", []) => {
            return interval_math::interval_cos(parse_f64(a)?, parse_f64(b)?).map(format_pair);
        }
        ("atan", []) => {
            return interval_math::interval_atan(parse_f64(a)?, parse_f64(b)?).map(format_pair);
        }
        ("sinh", []) => {
            return interval_math::interval_sinh(parse_f64(a)?, parse_f64(b)?).map(format_pair);
        }
        ("cosh", []) => {
            return interval_math::interval_cosh(parse_f64(a)?, parse_f64(b)?).map(format_pair);
        }
        ("powi", [exp_s]) => {
            let n = exp_s.parse::<i64>().map_err(|_| "invalid integer")?;
            return interval_math::interval_powi(parse_f64(a)?, parse_f64(b)?, n).map(format_pair);
        }
        _ => {}
    }
    let bounds = |a: &str, b: &str| {
        let endpoint = |s: &str| {
            let value = parse_f64(s)?;
            Ratio::from_float(value).ok_or("non-finite interval endpoint")
        };
        let x = endpoint(a)?;
        let y = endpoint(b)?;
        (x <= y).then_some((x, y)).ok_or("reversed interval")
    };
    let (x, y) = bounds(a, b)?;
    let (lo, hi) = match (op, rest) {
        ("new", []) => (x, y),
        (_, [c, d]) => {
            let (u, v) = bounds(c, d)?;
            match op {
                "add" => (x + u, y + v),
                "sub" => (x - v, y - u),
                "div" if !u.is_positive() && !v.is_negative() => {
                    return Err("divisor interval contains zero");
                }
                "mul" | "div" => {
                    let f = |a: &Ratio, b: &Ratio| if op == "mul" { a * b } else { a / b };
                    let mut values = [f(&x, &u), f(&x, &v), f(&y, &u), f(&y, &v)];
                    values.sort_unstable();
                    let [lo, _, _, hi] = values;
                    (lo, hi)
                }
                _ => return Err("invalid interval operation"),
            }
        }
        _ => return Err("invalid interval operation"),
    };
    let lo = outward(&lo, true).ok_or("interval has no finite enclosure")?;
    let hi = outward(&hi, false).ok_or("interval has no finite enclosure")?;
    Ok(format_pair((lo, hi)))
}

fn quantize(value: &Ratio, n: u32, mode: &str) -> Exact<String> {
    Ok(format_decimal(
        round_integer(value.numer() * power(n), value.denom(), mode)?,
        n,
    ))
}

fn number(kind: &str, s: &str) -> Exact<(Ratio, u32)> {
    match kind {
        "decimal" => {
            let (m, n) = decimal_parts(s).ok_or("invalid decimal")?;
            if n > MAX_SCALE {
                return Err(SCALE);
            }
            Ok((Ratio::new(m, power(n)), n))
        }
        "rational" => Ok((rational(s)?, 0)),
        "bigfloat" => Ok((float_input(s)?, 0)),
        _ => Err("invalid exact number kind"),
    }
}

fn arithmetic(op: &str, kind: &str, s: &str, args: &[&str]) -> Exact<String> {
    let (x, sx) = number(kind, s)?;
    match (op, args) {
        ("parse" | "format" | "to_bigfloat", [bits, mode])
            if kind == "bigfloat" || op == "to_bigfloat" =>
        {
            return round_float(x, bits.parse().map_err(|_| PRECISION)?, mode);
        }
        ("round" | "to_decimal", [n, mode]) => return quantize(&x, scale(n)?, mode),
        ("numer", []) if kind == "rational" => return Ok(x.numer().to_string()),
        ("denom", []) if kind == "rational" => return Ok(x.denom().to_string()),
        _ => {}
    }
    let (value, n) = match (op, args) {
        ("parse" | "format", []) if kind != "bigfloat" => (x, sx),
        ("neg", []) if kind != "bigfloat" => (-x, sx),
        ("abs", []) if kind != "bigfloat" => (x.abs(), sx),
        (_, [s, rest @ ..]) => {
            let (y, sy) = number(kind, s)?;
            if op == "cmp" && rest.is_empty() {
                return Ok((x.cmp(&y) as i8).to_string());
            }
            let result = match op {
                "add" => x + y,
                "sub" => x - y,
                "mul" => x * y,
                "div" if y.is_zero() => return Err(ZERO_DIVISOR),
                "div" => x / y,
                _ => return Err("invalid exact operation"),
            };
            match (kind, op, rest) {
                ("bigfloat", _, [bits, mode]) => {
                    return round_float(result, bits.parse().map_err(|_| PRECISION)?, mode);
                }
                ("decimal", "div", [n, mode]) => return quantize(&result, scale(n)?, mode),
                ("decimal", "div", []) => {
                    // ABI v1 also accepts exact terminating division without a rounding mode.
                    let mut scaled = result;
                    for n in 0..=MAX_SCALE {
                        if scaled.is_integer() {
                            return Ok(format_decimal(scaled.to_integer(), n));
                        }
                        scaled *= BigInt::from(10);
                    }
                    return Err(SCALE);
                }
                ("rational" | "decimal", _, []) => {
                    (result, if op == "mul" { sx + sy } else { sx.max(sy) })
                }
                _ => return Err("invalid exact operation"),
            }
        }
        _ => return Err("invalid exact operation"),
    };
    match kind {
        "decimal" if n <= MAX_SCALE => quantize(&value, n, "toward_zero"),
        "rational" => Ok(value.to_string()),
        "decimal" => Err(SCALE),
        _ => Err("invalid exact operation"),
    }
}

fn execute(op: &str, args: &[&[u8]]) -> Exact<Vec<u8>> {
    if args.iter().any(|s| s.len() > LIMIT) {
        return Err(OVER);
    }
    let [kind, x, rest @ ..] = args else {
        return Err("missing exact operand");
    };
    let op = if op == "compare" { "cmp" } else { op };
    if *kind == b"bigint" || *kind == b"bigint-le" {
        return bigint(op, *kind == b"bigint-le", x, rest);
    }
    let args = args
        .iter()
        .map(|s| text(s))
        .collect::<Option<Vec<_>>>()
        .ok_or("invalid UTF-8")?;
    let out = match args[0] {
        kind @ ("interval" | "interval-bits") => interval(op, kind != "interval", &args[1..])?,
        kind => arithmetic(op, kind, args[1], &args[2..])?,
    };
    (out.len() <= LIMIT).then(|| out.into_bytes()).ok_or(OVER)
}

pub(super) fn run(op: &str, args: &[&[u8]]) -> Output {
    // As in pattern, the v1 error status has no payload. Only failed
    // facade calls request a diagnostic, leaving the success path unchanged.
    if op == "error" {
        let (op, args) = args.split_first()?;
        return execute(text(op)?, args)
            .err()
            .map(|e| e.as_bytes().to_vec());
    }
    execute(op, args).ok()
}

/// Borrow the two bigint-le operands and return the canonical byte count.
/// Zero requests normal v1 error handling. Never publish a partial reply.
///
/// # Safety
/// Each nonempty input is readable for its length. The output is a disjoint
/// initialized byte buffer writable for capacity bytes until return.
#[cfg(not(target_family = "wasm"))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shiki_bigint_binary(
    op: *const u8,
    op_len: usize,
    a: *const u8,
    a_len: usize,
    b: *const u8,
    b_len: usize,
    dst: *mut u8,
    capacity: usize,
) -> usize {
    if op.is_null()
        || a.is_null()
        || b.is_null()
        || dst.is_null()
        || op_len > 7
        || a_len > LIMIT
        || b_len > LIMIT
        || capacity > isize::MAX as usize
    {
        return 0;
    }
    match std::panic::catch_unwind(|| {
        // SAFETY: the caller keeps these ranges live and disjoint from dst.
        unsafe {
            binary(
                text(std::slice::from_raw_parts(op, op_len))?,
                std::slice::from_raw_parts(a, a_len),
                std::slice::from_raw_parts(b, b_len),
                std::slice::from_raw_parts_mut(dst, capacity),
            )
        }
    }) {
        Ok(len) => len.unwrap_or(0),
        Err(payload) => {
            std::mem::forget(payload);
            0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(not(target_family = "wasm"))]
    #[test]
    fn native_destination_is_bounded_and_borrowed() {
        let call = |op: &str, a: &[u8], b: &[u8], out: &mut [u8]| unsafe {
            shiki_bigint_binary(
                op.as_ptr(),
                op.len(),
                a.as_ptr(),
                a.len(),
                b.as_ptr(),
                b.len(),
                out.as_mut_ptr(),
                out.len(),
            )
        };
        let mut buf = [0xa5; 40];
        let x = pack((BigInt::one() << 128usize) - 1u8);
        assert_eq!(call("add", &x, &x, &mut buf[..1]), 0);
        assert_eq!(buf, [0xa5; 40]);
        let original = x.clone();
        let len = call("add", &x, &x, &mut buf[..25]);
        assert_eq!(&buf[..len], pack(unpack(&x).unwrap() * 2u8));
        assert_eq!(x, original);
        assert_eq!(buf[25..], [0xa5; 15]);
        for bad in [&b""[..], &[0; 9], &[1, 0], &[2, 3], b"9223372036854775808"] {
            assert_eq!(call("add", bad, &x, &mut buf), 0);
            assert_eq!(call("mul", &x, bad, &mut buf), 0);
        }
        for op in ["div", "rem"] {
            assert_eq!(call(op, &x, b"-0", &mut buf), 0);
            check("error", &[op, "bigint-le", "1", "-0"], ZERO_DIVISOR);
        }
        assert_eq!(call("pow", b"1", b"2", &mut buf), 0);
        assert_eq!(call("add", b"-0", b"0", &mut buf), 1);
        assert_eq!(buf[0], b'0');
    }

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
    fn packed_integers() {
        for n in [
            BigInt::from(i64::MIN) - 1,
            BigInt::from(i64::MIN),
            BigInt::zero(),
            BigInt::from(i64::MAX),
            BigInt::from(i64::MAX) + 1,
            -(BigInt::one() << 8192usize),
        ] {
            let decimal = n.to_string();
            let bytes = run("parse", &[b"bigint-le", decimal.as_bytes()]).unwrap();
            assert_eq!(bytes[0] > 1, n.to_i64().is_some());
            assert_eq!(unpack(&bytes), Some(n));
            assert_eq!(
                run("format", &[b"bigint-le", &bytes]).unwrap(),
                decimal.as_bytes()
            );
            assert_eq!(run("sub", &[b"bigint-le", &bytes, &bytes]).unwrap(), b"0");
        }
        assert!(run("parse", &[b"bigint-le", &[0; 9]]).is_none());
        assert!(run("format", &[b"bigint-le", &[1; 8]]).is_none());
        check("error", &["div", "bigint-le", "1", "0"], ZERO_DIVISOR);
        check("error", &["parse", "rational", "x/0"], "zero denominator");
        check("error", &["parse", "decimal", "1."], "invalid decimal");
    }

    #[test]
    fn short_quotients() {
        let divisor = (BigInt::one() << 4096usize) + 1u8;
        for q in [0, 1, 7, (1u64 << 59) - 1, 1u64 << 61] {
            for delta in [-1i64, 0, 1] {
                let n = &divisor * q + delta;
                for x in [&n, &-&n] {
                    for y in [&divisor, &-&divisor] {
                        let (a, b) = (pack(x.clone()), pack(y.clone()));
                        // The last quotient lies outside the short window.
                        assert_eq!(packed_binary("div", &a, &b).is_some(), q < 1 << 61);
                        let want = Some(pack(x / y));
                        assert_eq!(run("div", &[b"bigint-le", &a, &b]), want);
                    }
                }
            }
        }
    }

    #[test]
    fn packed_words_match_bigint() {
        // Boundaries of the text form, carries and borrows across words, and
        // mixed operand lengths. Every pair runs in both orders and signs.
        let mut values = vec![BigInt::zero(), BigInt::one(), BigInt::from(10)];
        for bits in [31usize, 32, 33, 63, 64, 65, 128, 129, 192, 4096, 4160] {
            let power = BigInt::one() << bits;
            values.extend([&power - 1, power.clone(), power + 1]);
        }
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        for len in [2, 3, 7, 40] {
            let words = (0..2 * len)
                .map(|_| {
                    seed ^= seed << 13;
                    seed ^= seed >> 7;
                    seed ^= seed << 17;
                    seed as u32
                })
                .collect();
            values.push(BigInt::new(Sign::Plus, words));
        }
        let signed: Vec<_> = values.iter().flat_map(|x| [x.clone(), -x]).collect();
        let mut direct = 0;
        for x in &signed {
            for y in &signed {
                let (a, b) = (pack(x.clone()), pack(y.clone()));
                for op in ["add", "sub", "mul", "div", "rem", "cmp"] {
                    let want = match op {
                        "add" => x + y,
                        "sub" => x - y,
                        "mul" => x * y,
                        "div" | "rem" if y.is_zero() => continue,
                        "rem" => x % y,
                        "div" => x / y,
                        _ => BigInt::from(x.cmp(y) as i8),
                    };
                    #[cfg(not(target_family = "wasm"))]
                    {
                        let mut out = vec![0; a.len() + b.len() + 20];
                        let name = if op == "cmp" { "compare" } else { op };
                        let n = binary(name, &a, &b, &mut out).unwrap();
                        assert_eq!(&out[..n], pack(want.clone()), "{op} {x} {y}");
                    }
                    direct += usize::from(packed_binary(op, &a, &b).is_some());
                    assert_eq!(
                        run(op, &[b"bigint-le", &a, &b]),
                        Some(pack(want)),
                        "{op} {x} {y}"
                    );
                }
            }
        }
        assert!(direct > 10_000, "{direct}");
        // Not canonical, so neither path may accept them as numbers.
        for bad in [
            vec![0; 25],
            [vec![1], vec![1; 16], vec![0; 8]].concat(),
            vec![0, 1, 2],
        ] {
            assert!(run("add", &[b"bigint-le", &bad, b"1"]).is_none());
        }
        // One bit below the limit still falls back for the exact decimal test.
        let edge = pack(BigInt::from(10).pow(LIMIT as u32) - 1);
        assert!(packed_binary("add", &edge, b"1").is_none());
        check("error", &["pow", "bigint-le", "10", "1048576"], OVER);
        assert!(run("add", &[b"bigint-le", &edge, b"1"]).is_none());
        assert_eq!(run("add", &[b"bigint-le", &edge, b"0"]), Some(edge));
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

    #[test]
    fn interval_bits() {
        let run_bits = |op: &str, values: &[f64]| {
            let words: Vec<_> = values
                .iter()
                .map(|x| (x.to_bits() as i64).to_string())
                .collect();
            let mut args = vec![op.as_bytes(), b"interval-bits".as_slice()];
            args.extend(words.iter().map(|s| s.as_bytes()));
            let reply = |bytes: Vec<u8>| String::from_utf8(bytes).unwrap();
            run(op, &args[1..])
                .map(|bytes| {
                    let text = reply(bytes);
                    let (lo, hi) = text.split_once(',').unwrap();
                    [lo, hi].map(|s| s.parse::<i64>().unwrap() as u64)
                })
                .ok_or_else(|| reply(run("error", &args).unwrap()))
        };
        let bits = |lo: f64, hi: f64| Ok([lo.to_bits(), hi.to_bits()]);
        let tiny = f64::from_bits(1);
        for (lo, hi) in [
            (-1e308, f64::MAX),
            (f64::MIN, f64::MAX),
            (tiny, 1e-310),
            (-tiny, tiny),
            (0.1, 0.3),
        ] {
            assert_eq!(run_bits("new", &[lo, hi]), bits(lo, hi));
        }
        // The exact zero has no sign, as in the interpreter.
        assert_eq!(run_bits("new", &[-0.0, -0.0]), bits(0.0, 0.0));
        // Results still round outward, down to the subnormal range.
        assert_eq!(
            run_bits("div", &[1.0, 1.0, 3.0, 3.0]),
            bits(1.0 / 3.0, (1.0f64 / 3.0).next_up())
        );
        assert_eq!(run_bits("mul", &[tiny, tiny, 0.1, 0.1]), bits(0.0, tiny));

        let error = |message: &str| Err(message.to_owned());
        for bad in [f64::NAN, -f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let want = error("non-finite interval endpoint");
            assert_eq!(run_bits("new", &[bad, 1.0]), want);
            assert_eq!(run_bits("new", &[1.0, bad]), want);
        }
        assert_eq!(run_bits("new", &[2.0, 1.0]), error("reversed interval"));
        assert_eq!(
            run_bits("add", &[f64::MAX, f64::MAX, f64::MAX, f64::MAX]),
            error("interval has no finite enclosure")
        );
        for bad in ["", "1.5", "0x1", "9223372036854775808"] {
            check(
                "error",
                &["new", "interval-bits", bad, "0"],
                "invalid integer",
            );
        }
        // The decimal ABI is unchanged.
        check("new", &["interval", "-0.5", "1e3"], "[-0.5,1000]");
        check(
            "error",
            &["new", "interval", "x", "1"],
            "non-finite interval endpoint",
        );

        // Elementary functions & powi via interval-bits and text interval ABI.
        assert_eq!(run_bits("sqr", &[-2.0, 3.0]), bits(0.0, 9.0));
        assert_eq!(run_bits("sqrt", &[4.0, 9.0]), bits(2.0, 3.0));
        assert_eq!(
            run_bits("sqrt", &[-1.0, 1.0]),
            error("sqrt of negative interval")
        );
        assert_eq!(run_bits("exp", &[0.0, 0.0]), bits(1.0, 1.0));
        assert_eq!(
            run_bits("exp", &[710.0, 710.0]),
            error("interval has no finite enclosure")
        );
        assert_eq!(run_bits("ln", &[1.0, 1.0]), bits(0.0, 0.0));
        assert_eq!(
            run_bits("ln", &[0.0, 1.0]),
            error("ln of non-positive interval")
        );
        assert_eq!(run_bits("sin", &[0.0, 2.0]), bits(0.0, 1.0));
        assert_eq!(
            run_bits("cos", &[3.0, 3.2]).unwrap()[0],
            (-1.0f64).to_bits()
        );
        assert_eq!(run_bits("atan", &[0.0, 0.0]), bits(0.0, 0.0));
        assert_eq!(run_bits("sinh", &[0.0, 0.0]), bits(0.0, 0.0));
        assert_eq!(run_bits("cosh", &[-2.0, 1.0]).unwrap()[0], 1.0f64.to_bits());
        let run_powi = |lo: f64, hi: f64, n: &str| {
            let a = (lo.to_bits() as i64).to_string();
            let b = (hi.to_bits() as i64).to_string();
            let args = [
                b"powi".as_slice(),
                b"interval-bits",
                a.as_bytes(),
                b.as_bytes(),
                n.as_bytes(),
            ];
            run("powi", &args[1..])
                .map(|bytes| {
                    let text = String::from_utf8(bytes).unwrap();
                    let (l, h) = text.split_once(',').unwrap();
                    [l, h].map(|s| s.parse::<i64>().unwrap() as u64)
                })
                .ok_or_else(|| String::from_utf8(run("error", &args).unwrap()).unwrap())
        };
        assert_eq!(run_powi(-2.0, 3.0, "0"), bits(1.0, 1.0));
        assert_eq!(run_powi(-2.0, 3.0, "2"), bits(0.0, 9.0));
        assert_eq!(run_powi(-2.0, 3.0, "3"), bits(-8.0, 27.0));
        assert_eq!(
            run_powi(-2.0, 3.0, "-1"),
            error("negative power of interval containing zero")
        );
        assert_eq!(run_powi(1.0, 2.0, "bad"), error("invalid integer"));
        check("sqr", &["interval", "-2", "3"], "[0,9]");
        check("powi", &["interval", "-2", "3", "3"], "[-8,27]");
    }
}
