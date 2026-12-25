//! Shiki's public wrappers keep their canonical encodings private. Validate
//! even direct primitive calls, and never use binary floats to parse decimals.
use super::{Data, int, string, text};
use crate::value::{Fields, Value as V, exact_kind};
use num_bigint::{BigInt, BigUint};
use num_rational::BigRational as Ratio;
use num_traits::{Euclid, One, Signed, ToPrimitive, Zero};
use shiki_syntax::{Diagnostic, Fallible, Literal, Span, TUPLE, Text, TextSource};
use std::{borrow::Cow, cmp::Ordering, collections::BTreeMap, sync::Arc, sync::OnceLock};

const LIMIT: usize = 1 << 20;
const OVER: &str = "exact number exceeds 1048576 bytes";
// Every canonical value has at most LIMIT bytes, so at most 1,048,576
// decimal digits, so it is below 2^3,483,295. A power whose lower bound exceeds
// this is rejected before any multiplication runs.
const LIMIT_BITS: u64 = 3_483_295;
const MAX_SCALE: i64 = 1024;

/// A `BigInt` result kept in binary (ADR 0245). Its canonical text is
/// written only when something reads it, and the next operation takes the
/// number from here instead of parsing the text.
struct Integer(BigInt);

impl TextSource for Integer {
    fn render(&self) -> String {
        self.0.to_string()
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
    // The canonical text of an integer is unique.
    fn same_text(&self, other: &dyn TextSource) -> Option<bool> {
        Some(self.0 == other.as_any().downcast_ref::<Integer>()?.0)
    }
    fn negate(&self) -> Option<Result<Text, &'static str>> {
        Some(integer_text(-&self.0))
    }
}

/// A `Rational` result that is not an integer, kept reduced with a
/// positive denominator, as its text `n/d` is.
struct Fraction(Ratio);

impl TextSource for Fraction {
    fn render(&self) -> String {
        self.0.to_string()
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
    fn same_text(&self, other: &dyn TextSource) -> Option<bool> {
        let other = &other.as_any().downcast_ref::<Fraction>()?.0;
        Some(self.0.numer() == other.numer() && self.0.denom() == other.denom())
    }
    fn negate(&self) -> Option<Result<Text, &'static str>> {
        Some(fraction_text(-&self.0))
    }
}

/// The text of `x`, rendered on first read, or `Err` when it would exceed
/// `LIMIT` bytes.
fn integer_text(x: BigInt) -> Result<Text, &'static str> {
    if fits(&x) {
        Ok(Text::lazy(Integer(x)))
    } else {
        Err(OVER)
    }
}

/// The text of the reduced fraction `x`, as `integer_text`.
fn fraction_text(x: Ratio) -> Result<Text, &'static str> {
    if x.is_integer() {
        return integer_text(x.to_integer());
    }
    let (n, d) = (digit_bounds(x.numer()), digit_bounds(x.denom()));
    let sign = u64::from(x.is_negative());
    // An undecided length, within two digits of the cap, is written out.
    let fits = if n.1 + d.1 + 1 + sign <= LIMIT as u64 {
        true
    } else if n.0 + d.0 + 1 + sign > LIMIT as u64 {
        false
    } else {
        x.to_string().len() <= LIMIT
    };
    if fits {
        Ok(Text::lazy(Fraction(x)))
    } else {
        Err(OVER)
    }
}

/// The least and greatest number of decimal digits of `|x|`, from its bit
/// length: 2^(bits-1) <= |x| < 2^bits, so the floor(log10 |x|) + 1 digits
/// lie in floor((bits-1) log10 2) + 1 ..= floor(bits log10 2) + 1, which
/// differ by at most one.
fn digit_bounds(x: &BigInt) -> (u64, u64) {
    // log10(2) rounded down and up in units of 10^-12.
    const LOW: u128 = 301_029_995_663;
    const HIGH: u128 = 301_029_995_664;
    const UNIT: u128 = 1_000_000_000_000;
    let bits = u128::from(x.bits());
    if bits == 0 {
        return (1, 1);
    }
    let low = (bits - 1) * LOW / UNIT + 1;
    let high = bits * HIGH / UNIT + 1;
    (low as u64, high as u64)
}

/// Whether the decimal text of `x`, sign included, has at most `LIMIT`
/// bytes, without writing it: only between the digit bounds is `x`
/// compared with a power of ten.
fn fits(x: &BigInt) -> bool {
    let room = LIMIT - usize::from(x.is_negative());
    let (low, high) = digit_bounds(x);
    if high <= room as u64 {
        return true;
    }
    if low > room as u64 {
        return false;
    }
    x.magnitude() < ten_power(room)
}

/// 10^n for n of `LIMIT - 1` and `LIMIT`, computed once.
fn ten_power(n: usize) -> &'static BigUint {
    static POWERS: [OnceLock<BigUint>; 2] = [OnceLock::new(), OnceLock::new()];
    POWERS[LIMIT - n].get_or_init(|| BigUint::from(10u8).pow(n as u32))
}

fn encode_integer(x: BigInt) -> Data<V> {
    Ok(V::Lit(Literal::String(integer_text(x)?)))
}

fn field(v: &V) -> &Text {
    let V::Lit(Literal::String(s)) = v else {
        unreachable!()
    };
    s
}

/// The canonical text of an exact record, or "" for a malformed one.
fn canonical(fields: &Fields) -> &Text {
    static EMPTY: Text = Text::new();
    match fields.get("canonical") {
        Some(V::Lit(Literal::String(s))) => s,
        _ => &EMPTY,
    }
}

pub fn call(name: &str, a: &[V], span: Span) -> Fallible<V> {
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
        Err(OVER.into())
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

/// The integer a text stands for: the kept binary value of an earlier
/// result, else the parsed text.
fn integer_of(t: &Text) -> Data<Cow<'_, BigInt>> {
    match t.source_as::<Integer>() {
        Some(Integer(x)) => Ok(Cow::Borrowed(x)),
        None => integer(t).map(Cow::Owned),
    }
}

fn integer_op(op: &str, a: &[V]) -> Data<V> {
    let x = integer_of(field(&a[0]))?;
    match op {
        "parse" => return encode_integer(x.into_owned()),
        "isqrt" if x.is_negative() => return Err("isqrt of a negative number".into()),
        "isqrt" => return encode_integer(x.sqrt()),
        "pow" => return encode_integer(power_bounded(&x, a[1].integer())?),
        _ => {}
    }
    let y = integer_of(field(&a[1]))?;
    if op == "gcd" {
        return encode_integer(gcd(&x, &y));
    }
    integer_binary(op, &x, &y)
}

// Reject an exponent from the bit length of the base before multiplying:
// `2.pow(100000000)` fails at once with no allocation (ADR 0086).
fn power_bounded(x: &BigInt, e: i64) -> Data<BigInt> {
    if e < 0 {
        return Err("negative exponent".into());
    }
    if x.bits() <= 1 {
        // 0, 1 and -1 have bounded powers for every exponent; 0^0 = 1.
        return Ok(if e == 0 || x.is_negative() && e % 2 == 0 {
            BigInt::one()
        } else {
            x.clone()
        });
    }
    // |x| >= 2, so |x|^e >= 2^((bits-1)*e).
    if (x.bits() - 1).saturating_mul(e as u64) > LIMIT_BITS {
        return Err(OVER.into());
    }
    Ok(x.pow(e as u32))
}

/// Threshold in bits above which [`gcd`] switches from Lehmer steps to
/// recursive half-GCD (ADR 0248).
const HGCD_THRESHOLD: u64 = 4096;

/// Unimodular 2×2 matrix of non-negative integers with determinant `+1`
/// (`even == true`) or `-1` (`even == false`), mapping `[a_out, b_out]^T` to
/// `[a, b]^T`.
struct GcdMatrix {
    u0: BigUint,
    u1: BigUint,
    v0: BigUint,
    v1: BigUint,
    even: bool,
}

impl GcdMatrix {
    fn identity() -> Self {
        Self {
            u0: BigUint::one(),
            u1: BigUint::zero(),
            v0: BigUint::zero(),
            v1: BigUint::one(),
            even: true,
        }
    }

    fn mul(&self, rhs: &Self) -> Self {
        Self {
            u0: &self.u0 * &rhs.u0 + &self.u1 * &rhs.v0,
            u1: &self.u0 * &rhs.u1 + &self.u1 * &rhs.v1,
            v0: &self.v0 * &rhs.u0 + &self.v1 * &rhs.v0,
            v1: &self.v0 * &rhs.u1 + &self.v1 * &rhs.v1,
            even: self.even == rhs.even,
        }
    }

    /// Right-multiply by `[[q, 1], [1, 0]]` (one Euclidean quotient step).
    fn mul_step(&mut self, q: &BigUint) {
        let next_u0 = &self.u0 * q + &self.u1;
        let next_v0 = &self.v0 * q + &self.v1;
        self.u1 = std::mem::replace(&mut self.u0, next_u0);
        self.v1 = std::mem::replace(&mut self.v0, next_v0);
        self.even = !self.even;
    }

    /// Right-multiply by a Lehmer forward matrix `[[l00, l01], [l10, l11]]`.
    fn mul_u64(&mut self, l00: u64, l01: u64, l10: u64, l11: u64, even: bool) {
        let nu0 = &self.u0 * l00 + &self.u1 * l10;
        let nu1 = &self.u0 * l01 + &self.u1 * l11;
        let nv0 = &self.v0 * l00 + &self.v1 * l10;
        let nv1 = &self.v0 * l01 + &self.v1 * l11;
        self.u0 = nu0;
        self.u1 = nu1;
        self.v0 = nv0;
        self.v1 = nv1;
        self.even = self.even == even;
    }

    /// Apply `M^-1` to `[a, b]^T`, returning `Some((c, d))` when both results
    /// are non-negative with `c >= d`.
    fn apply_inv_exact(&self, a: &BigUint, b: &BigUint) -> Option<(BigUint, BigUint)> {
        let (c, d) = if self.even {
            let p1 = &self.v1 * a;
            let p2 = &self.u1 * b;
            let q1 = &self.u0 * b;
            let q2 = &self.v0 * a;
            if p1 < p2 || q1 < q2 {
                return None;
            }
            (p1 - p2, q1 - q2)
        } else {
            let p1 = &self.u1 * b;
            let p2 = &self.v1 * a;
            let q1 = &self.v0 * a;
            let q2 = &self.u0 * b;
            if p1 < p2 || q1 < q2 {
                return None;
            }
            (p1 - p2, q1 - q2)
        };
        (c >= d).then_some((c, d))
    }
}

/// Return `(x >> shift) as u64` in O(1) without allocating, assuming
/// `x >> shift < 2^64`.
fn top_u64(x: &BigUint, shift: u64) -> u64 {
    let mut digits = x.iter_u64_digits();
    let word = (shift / 64) as usize;
    let rem = (shift % 64) as u32;
    let lo = digits.nth(word).unwrap_or(0);
    if rem == 0 {
        lo
    } else {
        let hi = digits.next().unwrap_or(0);
        (lo >> rem) | (hi << (64 - rem))
    }
}

fn to_u128(x: &BigUint) -> u128 {
    let mut digits = x.iter_u64_digits();
    let lo = u128::from(digits.next().unwrap_or(0));
    let hi = u128::from(digits.next().unwrap_or(0));
    lo | (hi << 64)
}

/// Compute a 64-bit Lehmer step matrix `L^-1 = [[a0, a1], [b0, b1]]` from the
/// top 64 bits of `a >= b > 0`, stopping before `b` can drop to or below
/// `2^limit_bits`. Every quotient taken is proven identical to the exact
/// full-precision quotient.
fn lehmer_step(a: &BigUint, b: &BigUint, limit_bits: u64) -> Option<(i128, i128, i128, i128)> {
    let bits = a.bits();
    if bits <= 64 || b.bits() <= limit_bits {
        return None;
    }
    let shift = bits - 64;
    let mut u = i128::from(top_u64(a, shift));
    let mut v = i128::from(top_u64(b, shift));
    let min_v = if limit_bits > shift {
        1i128 << (limit_bits - shift)
    } else {
        0
    };
    let (mut a0, mut a1, mut b0, mut b1) = (1i128, 0i128, 0i128, 1i128);
    const BOUND: i128 = 1i128 << 62;
    loop {
        let a_lo = u + a0.min(a1);
        let a_hi = u + a0.max(a1);
        let b_lo = v + b0.min(b1);
        let b_hi = v + b0.max(b1);
        if b_lo <= min_v || a_lo < 0 {
            break;
        }
        let q_lo = a_lo / b_hi;
        let q_hi = a_hi / b_lo;
        if q_lo != q_hi || q_lo <= 0 {
            break;
        }
        let q = q_lo;
        let next_u = u - q * v;
        let next_a0 = a0 - q * b0;
        let next_a1 = a1 - q * b1;
        if next_a0.abs() >= BOUND || next_a1.abs() >= BOUND {
            break;
        }
        u = v;
        v = next_u;
        a0 = b0;
        b0 = next_a0;
        a1 = b1;
        b1 = next_a1;
    }
    if a0 == 1 && a1 == 0 && b0 == 0 && b1 == 1 {
        None
    } else {
        Some((a0, a1, b0, b1))
    }
}

fn apply_lehmer(
    a: &BigUint,
    b: &BigUint,
    (a0, a1, b0, b1): (i128, i128, i128, i128),
) -> (BigUint, BigUint) {
    let combine = |c0: i128, c1: i128| -> BigUint {
        if c0 == 0 {
            b * (c1 as u64)
        } else if c1 == 0 {
            a * (c0 as u64)
        } else if c0 > 0 {
            a * (c0 as u64) - b * ((-c1) as u64)
        } else {
            b * (c1 as u64) - a * ((-c0) as u64)
        }
    };
    (combine(a0, a1), combine(b0, b1))
}

/// Base-case half-GCD using Lehmer steps until `b.bits() <= limit_bits`.
fn hgcd_base(mut a: BigUint, mut b: BigUint, limit_bits: u64) -> GcdMatrix {
    let mut m = GcdMatrix::identity();
    while b.bits() > limit_bits {
        if let Some(step @ (a0, a1, b0, b1)) = lehmer_step(&a, &b, limit_bits) {
            let (na, nb) = apply_lehmer(&a, &b, step);
            let even = a0 * b1 - a1 * b0 > 0;
            m.mul_u64(
                b1.unsigned_abs() as u64,
                a1.unsigned_abs() as u64,
                b0.unsigned_abs() as u64,
                a0.unsigned_abs() as u64,
                even,
            );
            a = na;
            b = nb;
        } else {
            let (q, rem) = a.div_rem_euclid(&b);
            m.mul_step(&q);
            a = b;
            b = rem;
        }
    }
    m
}

/// Recursive Schönhage/Möller half-GCD (ADR 0248): returns a unimodular matrix
/// `M` reducing `(a, b)` roughly halfway to `a.bits() / 2` in `O(M(n) log n)`.
fn hgcd(a: &BigUint, b: &BigUint) -> GcdMatrix {
    let n = a.bits();
    let m = n / 2;
    if b.bits() <= m {
        return GcdMatrix::identity();
    }
    if n <= HGCD_THRESHOLD {
        return hgcd_base(a.clone(), b.clone(), m);
    }
    let a1 = a >> m;
    let b1 = b >> m;
    let mut r = hgcd(&a1, &b1);
    let Some((mut c, mut d)) = r.apply_inv_exact(a, b) else {
        return GcdMatrix::identity();
    };
    if d.bits() <= m {
        return r;
    }
    let (q, rem) = c.div_rem_euclid(&d);
    r.mul_step(&q);
    c = d;
    d = rem;
    if d.bits() <= m {
        return r;
    }
    let l = c.bits();
    let k = (2 * m).saturating_sub(l);
    if k == 0 || l - k >= n || d.bits() <= k {
        return r;
    }
    let c2 = &c >> k;
    let d2 = &d >> k;
    let s = hgcd(&c2, &d2);
    r.mul(&s)
}

/// gcd(|x|, |y|) using subquadratic half-GCD for large operands, 64-bit Lehmer
/// steps for medium operands, and a direct `u128` loop for small operands
/// (ADR 0248).
fn gcd(x: &BigInt, y: &BigInt) -> BigInt {
    let (mut a, mut b) = (x.magnitude().clone(), y.magnitude().clone());
    if a.is_zero() || b.is_zero() {
        return BigInt::from(a + b);
    }
    if a < b {
        std::mem::swap(&mut a, &mut b);
    }
    while b.bits() > HGCD_THRESHOLD {
        if a.bits() > b.bits() + 64 {
            let rem = &a % &b;
            a = b;
            b = rem;
            continue;
        }
        let m = hgcd(&a, &b);
        if let Some((na, nb)) = m.apply_inv_exact(&a, &b)
            && na < a
        {
            a = na;
            b = nb;
        }
        if !b.is_zero() {
            let rem = &a % &b;
            a = b;
            b = rem;
        }
    }
    while b.bits() > 128 {
        if a.bits() > b.bits() + 64 {
            let rem = &a % &b;
            a = b;
            b = rem;
            continue;
        }
        if let Some(step) = lehmer_step(&a, &b, 0) {
            let (na, nb) = apply_lehmer(&a, &b, step);
            a = na;
            b = nb;
        } else {
            let rem = &a % &b;
            a = b;
            b = rem;
        }
    }
    if a.bits() <= 128 && b.bits() <= 128 {
        let mut u = to_u128(&a);
        let mut v = to_u128(&b);
        while v != 0 {
            let r = u % v;
            u = v;
            v = r;
        }
        return BigInt::from(u);
    }
    while !b.is_zero() {
        let rem = &a % &b;
        a = b;
        b = rem;
    }
    BigInt::from(a)
}

/// Evaluate a binary operator. `std.exact` records take exact arithmetic
/// and ordering here; every other operand keeps the scalar rules. Division
/// by zero traps with SHK-R002, a result over the size cap with SHK-R001.
pub fn binary(left: V, op: &str, right: V, span: Span) -> Fallible<V> {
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
        (V::Lit(Literal::Float(a)), V::Lit(Literal::Float(b))) => {
            let canon = |r: f64| {
                V::Lit(Literal::Float(if r.is_nan() {
                    f64::from_bits(0x7ff8_0000_0000_0000)
                } else {
                    r
                }))
            };
            match op.as_bytes() {
                b"+" => return Ok(canon(a + b)),
                b"-" => return Ok(canon(a - b)),
                b"*" => return Ok(canon(a * b)),
                b"/" => return Ok(canon(a / b)),
                b"%" => return Ok(canon(a % b)),
                b"<" => return Ok(V::Lit(Literal::Bool(a < b))),
                b"<=" => return Ok(V::Lit(Literal::Bool(a <= b))),
                b">" => return Ok(V::Lit(Literal::Bool(a > b))),
                b">=" => return Ok(V::Lit(Literal::Bool(a >= b))),
                b"==" => return Ok(V::Lit(Literal::Bool(a == b))),
                b"!=" => return Ok(V::Lit(Literal::Bool(a != b))),
                _ => return left.binary(op, right, span),
            }
        }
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
    let (left_t, right_t) = (canonical(a), canonical(b));
    let method = match op {
        "+" => "add",
        "-" => "sub",
        "*" => "mul",
        "/" => "div",
        "%" => "rem",
        _ => "compare",
    };
    let value = match kind {
        "BigInt" => integer_of(left_t)
            .and_then(|x| integer_of(right_t).and_then(|y| integer_binary(method, &x, &y))),
        "Decimal" => decimal_binary(method, left_t, right_t),
        _ => rational_binary(method, left_t, right_t),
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
pub fn compare(left: &V, op: &str, right: &V, span: Span) -> Fallible<bool> {
    if let (V::Record(name, a, _), V::Record(_, b, _)) = (left, right)
        && let Some(kind) = exact_kind(name).filter(|k| *k != "BigFloat")
        && !matches!(op, "==" | "!=")
    {
        let (left_t, right_t) = (canonical(a), canonical(b));
        let value = match kind {
            "BigInt" => integer_of(left_t)
                .and_then(|x| integer_of(right_t).and_then(|y| integer_binary("compare", &x, &y))),
            "Decimal" => decimal_binary("compare", left_t, right_t),
            _ => rational_binary("compare", left_t, right_t),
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

fn integer_binary(op: &str, x: &BigInt, y: &BigInt) -> Data<V> {
    match op {
        "compare" => Ok(int(x.cmp(y) as i64)),
        "add" => encode_integer(x + y),
        "sub" => encode_integer(x - y),
        "mul" => encode_integer(x * y),
        "div" | "rem" if y.is_zero() => Err("division by zero".into()),
        "div" | "rem" => encode_integer(divide(op == "div", x, y)),
        _ => unreachable!(),
    }
}

/// `x / y` (`quotient`) or `x % y`, truncated toward zero like `Int`. A
/// quotient below 2^61 is estimated from the leading 64 bits of `y` and
/// corrected, in linear time: num-bigint divides operands over 64 words
/// recursively even when the quotient is one word.
fn divide(quotient: bool, x: &BigInt, y: &BigInt) -> BigInt {
    let (a, b) = (x.magnitude(), y.magnitude());
    if b.bits() <= 128 || a.bits() > b.bits() + 60 {
        return if quotient { x / y } else { x % y };
    }
    // b = bt·2^s + (below 2^s) with 2^63 <= bt < 2^64 and at < 2^125, so
    // at / bt is at most one above floor(a / b).
    let s = b.bits() - 64;
    let (at, bt) = ((a >> s).to_u128().unwrap(), (b >> s).to_u128().unwrap());
    let mut q = at / bt;
    let mut p = b * q;
    while p > *a {
        p -= b;
        q -= 1;
    }
    let mut r = a - p;
    while r >= *b {
        r -= b;
        q += 1;
    }
    if quotient {
        BigInt::from_biguint(x.sign() * y.sign(), BigUint::from(q))
    } else {
        BigInt::from_biguint(x.sign(), r)
    }
}

fn rational_binary(op: &str, left: &Text, right: &Text) -> Data<V> {
    let x = rational_of(left)?;
    let y = rational_of(right)?;
    match op {
        "compare" => Ok(int(ratio_order(&x, &y) as i64)),
        "div" if y.is_zero() => Err("division by zero".into()),
        _ => encode_fraction(ratio_arith(op, &x, &y)),
    }
}

fn decimal_scaled(s: &Text) -> Data<(BigInt, u32)> {
    if let Some(Integer(x)) = s.source_as::<Integer>() {
        return Ok((x.clone(), 0));
    }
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

fn decimal_binary(op: &str, left: &Text, right: &Text) -> Data<V> {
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
    Ok(reduce(integer(numer)?, denominator))
}

/// `n / d` in lowest terms with a positive denominator, by our `gcd`:
/// `Ratio`'s own reduction takes one binary step per bit even when one
/// side is short, as in 1 / (10^1000000 - 1).
fn reduce(mut n: BigInt, mut d: BigInt) -> Ratio {
    let g = gcd(&n, &d);
    if !g.is_one() {
        n = divide(true, &n, &g);
        d = divide(true, &d, &g);
    }
    if d.is_negative() {
        n = -n;
        d = -d;
    }
    Ratio::new_raw(n, d)
}

/// An arithmetic operation on fractions, reduced once at the end.
fn ratio_arith(op: &str, x: &Ratio, y: &Ratio) -> Ratio {
    let (a, b, c, d) = (x.numer(), x.denom(), y.numer(), y.denom());
    match op {
        "add" => reduce(a * d + c * b, b * d),
        "sub" => reduce(a * d - c * b, b * d),
        "mul" => reduce(a * c, b * d),
        "div" => reduce(a * d, b * c),
        _ => unreachable!(),
    }
}

/// The fraction a text stands for: the kept value of an earlier result,
/// which is already reduced, else the parsed text.
fn rational_of(t: &Text) -> Data<Ratio> {
    if let Some(Fraction(x)) = t.source_as::<Fraction>() {
        return Ok(x.clone());
    }
    match t.source_as::<Integer>() {
        Some(Integer(x)) => Ok(Ratio::from_integer(x.clone())),
        None => rational(t),
    }
}

fn encode_fraction(x: Ratio) -> Data<V> {
    Ok(V::Lit(Literal::String(fraction_text(x)?)))
}

/// The order of two fractions by one cross multiplication. `Ratio`'s own
/// order expands both as continued fractions, a division per term.
fn ratio_order(x: &Ratio, y: &Ratio) -> Ordering {
    (x.numer() * y.denom()).cmp(&(y.numer() * x.denom()))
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

fn decimal(s: &Text) -> Data<(Ratio, u32)> {
    let (mantissa, n) = decimal_scaled(s)?;
    Ok((reduce(mantissa, power(n)), n))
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
        reduce(n, power(shift.unsigned_abs()))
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
            let (mx, sx) = decimal_scaled(field(&a[0]))?;
            encode(format_decimal(mx, sx))
        }
        "round" | "to_decimal" => {
            let (mx, sx) = decimal_scaled(field(&a[0]))?;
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
            let (x, _) = decimal(field(&a[0]))?;
            round_float(x, a[1].integer(), text(&a[2]))
        }
        "compare" | "add" | "sub" | "mul" => decimal_binary(op, field(&a[0]), field(&a[1])),
        "div" => {
            let (mut mx, sx) = decimal_scaled(field(&a[0]))?;
            let (mut my, sy) = decimal_scaled(field(&a[1]))?;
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
        "Rational" => rational_of(field(value)).map(|r| (r, 0)),
        "BigFloat" => float_input(text(value)).map(|r| (r, 0)),
        _ => decimal(field(value)),
    };
    let (x, sx) = parse(&a[0])?;
    let (value, n) = match op {
        "parse" if kind != "BigFloat" => (x, sx),
        "parse" | "to_bigfloat" => return round_float(x, a[1].integer(), text(&a[2])),
        "round" | "to_decimal" => return quantize(x, scale(a[1].integer())?, text(&a[2])),
        _ => {
            let (y, sy) = parse(&a[1])?;
            match op {
                "compare" => return Ok(int(ratio_order(&x, &y) as i64)),
                "add" | "sub" => (ratio_arith(op, &x, &y), sx.max(sy)),
                "mul" => (ratio_arith(op, &x, &y), scale(i64::from(sx + sy))?),
                "div" if y.is_zero() => return Err("division by zero".into()),
                "div" if kind == "Decimal" => {
                    let q = ratio_arith(op, &x, &y);
                    return quantize(q, scale(a[2].integer())?, text(&a[3]));
                }
                "div" => (ratio_arith(op, &x, &y), 0),
                _ => unreachable!(),
            }
        }
    };
    match kind {
        "Decimal" => quantize(value, n, "toward_zero"),
        "BigFloat" => round_float(value, a[2].integer(), text(&a[3])),
        _ => encode_fraction(value),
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
    let raw_float = |v: &V| -> f64 {
        if matches!(v, V::Tracked(..)) {
            crate::autodiff::unsupported();
        }
        v.float().unwrap()
    };
    let float = |x| V::Lit(Literal::Float(x));
    let pack = |(lo, hi): (f64, f64)| {
        V::variant(TUPLE, vec![float(lo), float(hi)], span).map_err(|d| d.message)
    };
    match op {
        "sqr" => {
            return pack(super::interval_math::interval_sqr(
                raw_float(&a[0]),
                raw_float(&a[1]),
            )?);
        }
        "sqrt" => {
            return pack(super::interval_math::interval_sqrt(
                raw_float(&a[0]),
                raw_float(&a[1]),
            )?);
        }
        "exp" => {
            return pack(super::interval_math::interval_exp(
                raw_float(&a[0]),
                raw_float(&a[1]),
            )?);
        }
        "ln" => {
            return pack(super::interval_math::interval_ln(
                raw_float(&a[0]),
                raw_float(&a[1]),
            )?);
        }
        "sin" => {
            return pack(super::interval_math::interval_sin(
                raw_float(&a[0]),
                raw_float(&a[1]),
            )?);
        }
        "cos" => {
            return pack(super::interval_math::interval_cos(
                raw_float(&a[0]),
                raw_float(&a[1]),
            )?);
        }
        "atan" => {
            return pack(super::interval_math::interval_atan(
                raw_float(&a[0]),
                raw_float(&a[1]),
            )?);
        }
        "sinh" => {
            return pack(super::interval_math::interval_sinh(
                raw_float(&a[0]),
                raw_float(&a[1]),
            )?);
        }
        "cosh" => {
            return pack(super::interval_math::interval_cosh(
                raw_float(&a[0]),
                raw_float(&a[1]),
            )?);
        }
        "powi" => {
            return pack(super::interval_math::interval_powi(
                raw_float(&a[0]),
                raw_float(&a[1]),
                a[2].integer(),
            )?);
        }
        _ => {}
    }
    let bounds = |pair: &[V]| -> Data<[Ratio; 2]> {
        let endpoint =
            |v: &V| Ratio::from_float(raw_float(v)).ok_or("non-finite interval endpoint");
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
    pack((outward(&lo, true)?, outward(&hi, false)?))
}
