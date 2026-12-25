//! Deterministic, OS-libm-independent certified interval arithmetic on finite
//! IEEE 754 `f64` endpoints (Issue #760, ADR 0389).
//!
//! Every elementary function computes a mathematically proven enclosure
//! `[lo, hi]` using arbitrary-precision integer (`BigInt` / `BigUint`) dyadic
//! arithmetic with explicit error bounds, followed by exact outward rounding
//! to finite `f64`. Because both Rust and `exact.mjs` run the identical integer
//! algorithm, all five targets (Interpreter, Native, WASI, WasmGC, JS) produce
//! bit-identical IEEE 754 endpoints.

use num_bigint::{BigInt, BigUint, Sign};
use num_traits::{Num, One, Signed, ToPrimitive, Zero};
use std::sync::OnceLock;

const NON_FINITE: &str = "non-finite interval endpoint";
const REVERSED: &str = "reversed interval";
const OVERFLOW: &str = "interval has no finite enclosure";
const SQRT_NEG: &str = "sqrt of negative interval";
const LN_NONPOS: &str = "ln of non-positive interval";
const NEG_POW_ZERO: &str = "negative power of interval containing zero";

const EXP_SCALE: u32 = 160;
const TRIG_SCALE: u32 = 200;
const POW_BITS: u64 = 192;

// floor(ln(2) * 2^160)
const LN2_160_HEX: &str = "b17217f7d1cf79abc9e3b39803f2f6af40f34326";
// floor((pi / 2) * 2^200)
const PI_HALF_200_HEX: &str = "1921fb54442d18469898cc51701b839a252049c1114cf98e804";
// floor((2 / pi) * 2^1280) — 1280 fractional bits cover every finite f64
// (exponent <= 971) with > 256 guard bits for Payne-Hanek reduction.
const TWO_OVER_PI_1280_HEX: &str = concat!(
    "a2f9836e4e441529fc2757d1f534ddc0db6295993c439041fe5163abdebbc561",
    "b7246e3a424dd2e006492eea09d1921cfe1deb1cb129a73ee88235f52ebb4484",
    "e99c7026b45f7e413991d639835339f49c845f8bbdf9283b1ff897ffde05980f",
    "ef2f118b5a0a6d1f6d367ecf27cb09b74f463f669e5fea2d7527bac7ebe5f17b",
    "3d0739f78a5292ea6bfb5fb11f8d5d0856033046fc7b6babf0cfbc209af4361d",
);

fn ln2_160() -> &'static BigInt {
    static V: OnceLock<BigInt> = OnceLock::new();
    V.get_or_init(|| BigInt::from_str_radix(LN2_160_HEX, 16).unwrap())
}

fn pi_half_200() -> &'static BigInt {
    static V: OnceLock<BigInt> = OnceLock::new();
    V.get_or_init(|| BigInt::from_str_radix(PI_HALF_200_HEX, 16).unwrap())
}

fn pi_half_160() -> &'static BigInt {
    static V: OnceLock<BigInt> = OnceLock::new();
    V.get_or_init(|| pi_half_200() >> 40u32)
}

fn two_over_pi_1280() -> &'static BigUint {
    static V: OnceLock<BigUint> = OnceLock::new();
    V.get_or_init(|| BigUint::from_str_radix(TWO_OVER_PI_1280_HEX, 16).unwrap())
}

#[inline]
fn canon_zero(x: f64) -> f64 {
    if x == 0.0 { 0.0 } else { x }
}

/// Decompose a finite nonzero `f64` into `(negative, m, e)` where
/// `|x| = m * 2^e` and `2^52 <= m < 2^53` (normalizing subnormals).
fn decompose(x: f64) -> (bool, u64, i64) {
    let bits = x.to_bits();
    let neg = (bits >> 63) != 0;
    let raw_exp = ((bits >> 52) & 0x7ff) as i64;
    let frac = bits & ((1u64 << 52) - 1);
    if raw_exp == 0 {
        // Subnormal: value = frac * 2^-1074
        let shift = 53 - (64 - frac.leading_zeros()) as i64;
        (neg, frac << shift, -1074 - shift)
    } else {
        (neg, (1u64 << 52) | frac, raw_exp - 1075)
    }
}

/// Exact integer `x * 2^scale` when `x` is representable as an integer at
/// `2^-scale` (i.e. `e + scale >= 0`).
fn exact_fixed(x: f64, scale: u32) -> BigInt {
    if x == 0.0 {
        return BigInt::zero();
    }
    let (neg, m, e) = decompose(x);
    let shift = e + i64::from(scale);
    debug_assert!(shift >= 0);
    let mag = BigUint::from(m) << (shift as u32);
    BigInt::from_biguint(if neg { Sign::Minus } else { Sign::Plus }, mag)
}

#[inline]
fn shr_floor(x: &BigInt, shift: u32) -> BigInt {
    x >> shift
}

#[inline]
fn shr_ceil(x: &BigInt, shift: u32) -> BigInt {
    -((-x) >> shift)
}

#[inline]
fn shr_ceil_u(x: &BigUint, shift: u32) -> BigUint {
    if shift == 0 {
        return x.clone();
    }
    let q = x >> shift;
    let has_rem = x.trailing_zeros().is_some_and(|tz| tz < u64::from(shift));
    if has_rem { q + 1u8 } else { q }
}

fn div_ceil_u(a: &BigUint, d: &BigUint) -> BigUint {
    let q = a / d;
    if &q * d < *a { q + 1u8 } else { q }
}

/// Round positive dyadic `m * 2^e` (`m > 0`) outward (`up = true` -> toward
/// `+inf`, `up = false` -> toward `0`) to a finite `f64`.
fn round_pos_i128(m: &BigUint, e: i128, up: bool) -> Result<f64, &'static str> {
    if m.is_zero() {
        return Ok(0.0);
    }
    let b = i128::from(m.bits());
    let p = e + b - 1;
    if p > 1023 {
        return Err(OVERFLOW);
    }
    if p < -1074 {
        return Ok(if up { f64::from_bits(1) } else { 0.0 });
    }
    let mut e_target = (p - 52).max(-1074) as i64;
    let shift = i128::from(e_target) - e;
    let mut s: u64 = if shift <= 0 {
        (m << ((-shift) as u32)).to_u64().unwrap()
    } else {
        let sh = shift as u64;
        let q = (m >> sh).to_u64().unwrap();
        let has_rem = m.trailing_zeros().is_some_and(|tz| tz < sh);
        if up && has_rem { q + 1 } else { q }
    };
    if s == (1u64 << 53) {
        s = 1u64 << 52;
        e_target += 1;
    }
    if e_target > 971 {
        return Err(OVERFLOW);
    }
    let bits = if e_target == -1074 && s < (1u64 << 52) {
        s
    } else {
        let biased = (e_target + 1075) as u64;
        (biased << 52) | (s & ((1u64 << 52) - 1))
    };
    Ok(f64::from_bits(bits))
}

fn dyadic_to_f64(q: &BigInt, e: i64, up: bool) -> Result<f64, &'static str> {
    if q.is_zero() {
        return Ok(0.0);
    }
    if q.is_positive() {
        round_pos_i128(q.magnitude(), i128::from(e), up)
    } else {
        let mag = round_pos_i128(q.magnitude(), i128::from(e), !up)?;
        Ok(if mag == 0.0 { 0.0 } else { -mag })
    }
}

fn validate_pair(lo: f64, hi: f64) -> Result<(f64, f64), &'static str> {
    if !lo.is_finite() || !hi.is_finite() {
        return Err(NON_FINITE);
    }
    if lo > hi {
        return Err(REVERSED);
    }
    Ok((canon_zero(lo), canon_zero(hi)))
}

// ---------- sqr ----------

fn sqr_point(x: f64, up: bool) -> Result<f64, &'static str> {
    if x == 0.0 {
        return Ok(0.0);
    }
    let (_, m, e) = decompose(x);
    let prod = u128::from(m) * u128::from(m);
    round_pos_i128(&BigUint::from(prod), 2 * i128::from(e), up)
}

pub fn interval_sqr(lo: f64, hi: f64) -> Result<(f64, f64), &'static str> {
    let (a, b) = validate_pair(lo, hi)?;
    if a <= 0.0 && b >= 0.0 {
        let max_abs = (-a).max(b);
        Ok((0.0, sqr_point(max_abs, true)?))
    } else if a > 0.0 {
        Ok((sqr_point(a, false)?, sqr_point(b, true)?))
    } else {
        Ok((sqr_point(b, false)?, sqr_point(a, true)?))
    }
}

// ---------- sqrt ----------

fn sqrt_point(x: f64, up: bool) -> Result<f64, &'static str> {
    if x == 0.0 {
        return Ok(0.0);
    }
    let (_, m, e) = decompose(x);
    let p = e + 52;
    let q = p.div_euclid(2);
    let r = (p - 2 * q) as u32; // 0 or 1
    // x = (m * 2^(52 + r)) * 2^(2 * (q - 52)), with 2^104 <= M < 2^106.
    let big_m = u128::from(m) << (52 + r);
    let t = isqrt_u128(big_m);
    let exact = t * t == big_m;
    let s = if up && !exact { t + 1 } else { t };
    round_pos_i128(&BigUint::from(s), i128::from(q - 52), up)
}

fn isqrt_u128(n: u128) -> u128 {
    if n < 2 {
        return n;
    }
    let shift = (128 - n.leading_zeros()).div_ceil(2);
    let mut x = 1u128 << shift;
    loop {
        let y = (x + n / x) >> 1;
        if y >= x {
            return x;
        }
        x = y;
    }
}

pub fn interval_sqrt(lo: f64, hi: f64) -> Result<(f64, f64), &'static str> {
    let (a, b) = validate_pair(lo, hi)?;
    if a < 0.0 {
        return Err(SQRT_NEG);
    }
    Ok((sqrt_point(a, false)?, sqrt_point(b, true)?))
}

// ---------- powi ----------

struct PosBall {
    lo_m: BigUint,
    lo_e: i128,
    hi_m: BigUint,
    hi_e: i128,
}

fn norm_down(m: BigUint, e: i128) -> (BigUint, i128) {
    let b = m.bits();
    if b > POW_BITS {
        let s = b - POW_BITS;
        (m >> s, e + i128::from(s))
    } else if b < POW_BITS {
        let s = POW_BITS - b;
        (m << s, e - i128::from(s))
    } else {
        (m, e)
    }
}

fn norm_up(m: BigUint, e: i128) -> (BigUint, i128) {
    let b = m.bits();
    if b > POW_BITS {
        let s = b - POW_BITS;
        let has_rem = m.trailing_zeros().is_some_and(|tz| tz < s);
        let mut q = m >> s;
        let mut ne = e + i128::from(s);
        if has_rem {
            q += 1u8;
            if q.bits() > POW_BITS {
                q >>= 1u32;
                ne += 1;
            }
        }
        (q, ne)
    } else if b < POW_BITS {
        let s = POW_BITS - b;
        (m << s, e - i128::from(s))
    } else {
        (m, e)
    }
}

fn ball_mul(a: &PosBall, b: &PosBall) -> PosBall {
    let (lo_m, lo_e) = norm_down(&a.lo_m * &b.lo_m, a.lo_e + b.lo_e);
    let (hi_m, hi_e) = norm_up(&a.hi_m * &b.hi_m, a.hi_e + b.hi_e);
    PosBall {
        lo_m,
        lo_e,
        hi_m,
        hi_e,
    }
}

fn pow_pos_ball(x: f64, k: u64) -> PosBall {
    let (_, m, e) = decompose(x);
    let bm = BigUint::from(m);
    let (lo_m, lo_e) = norm_down(bm.clone(), i128::from(e));
    let (hi_m, hi_e) = norm_up(bm, i128::from(e));
    let mut base = PosBall {
        lo_m,
        lo_e,
        hi_m,
        hi_e,
    };
    let one_m = BigUint::one() << (POW_BITS - 1);
    let one_e = -i128::from(POW_BITS - 1);
    let mut acc = PosBall {
        lo_m: one_m.clone(),
        lo_e: one_e,
        hi_m: one_m,
        hi_e: one_e,
    };
    let mut rem = k;
    while rem > 0 {
        if (rem & 1) == 1 {
            acc = ball_mul(&acc, &base);
        }
        rem >>= 1;
        if rem > 0 {
            base = ball_mul(&base, &base);
        }
    }
    acc
}

fn pow_pos(x: f64, k: u64, up: bool) -> Result<f64, &'static str> {
    if x == 0.0 {
        return Ok(0.0);
    }
    if x == 1.0 {
        return Ok(1.0);
    }
    let (_, m, e) = decompose(x);
    if m == (1u64 << 52) {
        // Exact power of two: x = 2^(e + 52)
        let exp = i128::from(e + 52) * i128::from(k);
        return round_pos_i128(&BigUint::one(), exp, up);
    }
    let ball = pow_pos_ball(x, k);
    if up {
        round_pos_i128(&ball.hi_m, ball.hi_e, true)
    } else {
        round_pos_i128(&ball.lo_m, ball.lo_e, false)
    }
}

fn inv_pow_pos(x: f64, k: u64, up: bool) -> Result<f64, &'static str> {
    if x == 1.0 {
        return Ok(1.0);
    }
    let (_, m, e) = decompose(x);
    if m == (1u64 << 52) {
        let exp = -i128::from(e + 52) * i128::from(k);
        return round_pos_i128(&BigUint::one(), exp, up);
    }
    let ball = pow_pos_ball(x, k);
    let num = BigUint::one() << (2 * POW_BITS);
    if up {
        // Upper bound of 1 / x^k <= 1 / (lo_m * 2^lo_e)
        let q = div_ceil_u(&num, &ball.lo_m);
        round_pos_i128(&q, -2 * i128::from(POW_BITS) - ball.lo_e, true)
    } else {
        // Lower bound of 1 / x^k >= 1 / (hi_m * 2^hi_e)
        let q = &num / &ball.hi_m;
        round_pos_i128(&q, -2 * i128::from(POW_BITS) - ball.hi_e, false)
    }
}

fn pow_signed_pos_exp(x: f64, k: u64, up: bool) -> Result<f64, &'static str> {
    if x == 0.0 {
        return Ok(0.0);
    }
    if x > 0.0 {
        pow_pos(x, k, up)
    } else {
        // Odd k: (-|x|)^k = -(|x|^k)
        let mag = pow_pos(-x, k, !up)?;
        Ok(canon_zero(-mag))
    }
}

pub fn interval_powi(lo: f64, hi: f64, n: i64) -> Result<(f64, f64), &'static str> {
    let (a, b) = validate_pair(lo, hi)?;
    if n == 0 {
        return Ok((1.0, 1.0));
    }
    if n == 1 {
        return Ok((a, b));
    }
    if n == 2 {
        return interval_sqr(a, b);
    }
    let even = (n & 1) == 0;
    if n > 0 {
        let k = n as u64;
        if even {
            if a <= 0.0 && b >= 0.0 {
                let max_abs = (-a).max(b);
                Ok((0.0, pow_pos(max_abs, k, true)?))
            } else if a > 0.0 {
                Ok((pow_pos(a, k, false)?, pow_pos(b, k, true)?))
            } else {
                Ok((pow_pos(-b, k, false)?, pow_pos(-a, k, true)?))
            }
        } else {
            Ok((
                pow_signed_pos_exp(a, k, false)?,
                pow_signed_pos_exp(b, k, true)?,
            ))
        }
    } else {
        if a <= 0.0 && b >= 0.0 {
            return Err(NEG_POW_ZERO);
        }
        let k = n.unsigned_abs();
        if a > 0.0 {
            Ok((inv_pow_pos(b, k, false)?, inv_pow_pos(a, k, true)?))
        } else if even {
            // b < 0, even negative power: x^-k = |x|^-k is increasing on (-inf, 0)
            Ok((inv_pow_pos(-a, k, false)?, inv_pow_pos(-b, k, true)?))
        } else {
            // b < 0, odd negative power: x^-k = -|x|^-k is decreasing on (-inf, 0)
            let lo_mag = inv_pow_pos(-b, k, true)?;
            let hi_mag = inv_pow_pos(-a, k, false)?;
            Ok((canon_zero(-lo_mag), canon_zero(-hi_mag)))
        }
    }
}

// ---------- exp ----------

/// Evaluate `exp(T * 2^-160)` for `|T * 2^-160| < 2^-9`, returning
/// `(lo, hi)` at scale `2^160` with `lo <= exp(t) * 2^160 <= hi`.
fn exp_small_point(t: &BigInt) -> (BigInt, BigInt) {
    let one = BigInt::one() << EXP_SCALE;
    if t.is_zero() {
        return (one.clone(), one);
    }
    let neg = t.is_negative();
    let a = t.magnitude();
    let mut term_lo = BigUint::one() << EXP_SCALE;
    let mut term_hi = term_lo.clone();
    let mut sum_lo = one.clone();
    let mut sum_hi = one;
    for j in 1u64..=18 {
        let denom = BigUint::from(j) << EXP_SCALE;
        let next_lo = (&term_lo * a) / &denom;
        let next_hi = div_ceil_u(&(&term_hi * a), &denom);
        term_lo = next_lo;
        term_hi = next_hi;
        let t_lo_i = BigInt::from(term_lo.clone());
        let t_hi_i = BigInt::from(term_hi.clone());
        if neg && (j & 1) == 1 {
            sum_lo -= &t_hi_i;
            sum_hi -= &t_lo_i;
        } else {
            sum_lo += &t_lo_i;
            sum_hi += &t_hi_i;
        }
    }
    // Tail magnitude < 2^-227 < 1 * 2^-160.
    // For t > 0, tail is positive; for t < 0, last term j=18 is positive so
    // alternating tail is negative.
    if neg {
        sum_lo -= 1u8;
    } else {
        sum_hi += 1u8;
    }
    (sum_lo, sum_hi)
}

/// Certified dyadic enclosure `(s_lo, s_hi, k)` for `exp(x)` when
/// `2^-60 < |x| < 746.0`, meaning `s_lo * 2^(k - 160) <= exp(x) <= s_hi * 2^(k - 160)`
/// with `s_lo > 0`.
fn exp_dyadic(x: f64) -> (BigUint, BigUint, i64) {
    let big_x = exact_fixed(x, EXP_SCALE);
    let ln2 = ln2_160();
    let two_ln2 = ln2 << 1u32;
    let num = if big_x.is_negative() {
        (&big_x << 1u32) - ln2
    } else {
        (&big_x << 1u32) + ln2
    };
    let k = (num / two_ln2).to_i64().unwrap();
    let ln2_hi = ln2 + 1u8;
    let (r_lo, r_hi) = if k >= 0 {
        (&big_x - &ln2_hi * k, &big_x - ln2 * k)
    } else {
        (&big_x - ln2 * k, &big_x - &ln2_hi * k)
    };
    let t_lo = shr_floor(&r_lo, 8);
    let t_hi = shr_ceil(&r_hi, 8);
    let (e_lo_i, _) = exp_small_point(&t_lo);
    let (_, e_hi_i) = exp_small_point(&t_hi);
    let mut s_lo = e_lo_i.into_parts().1;
    let mut s_hi = e_hi_i.into_parts().1;
    for _ in 0..8 {
        s_lo = (&s_lo * &s_lo) >> EXP_SCALE;
        s_hi = shr_ceil_u(&(&s_hi * &s_hi), EXP_SCALE);
    }
    (s_lo, s_hi, k)
}

fn exp_point(x: f64, up: bool) -> Result<f64, &'static str> {
    if x == 0.0 {
        return Ok(1.0);
    }
    if x >= 710.0 {
        return Err(OVERFLOW);
    }
    if x <= -746.0 {
        return Ok(if up { f64::from_bits(1) } else { 0.0 });
    }
    let tiny = f64::from_bits((1023 - 60) << 52); // 2^-60
    if x.abs() <= tiny {
        return Ok(if x > 0.0 {
            if up { 1.0f64.next_up() } else { 1.0 }
        } else if up {
            1.0
        } else {
            1.0f64.next_down()
        });
    }
    let (s_lo, s_hi, k) = exp_dyadic(x);
    let exp = i128::from(k) - i128::from(EXP_SCALE);
    if up {
        round_pos_i128(&s_hi, exp, true)
    } else {
        round_pos_i128(&s_lo, exp, false)
    }
}

pub fn interval_exp(lo: f64, hi: f64) -> Result<(f64, f64), &'static str> {
    let (a, b) = validate_pair(lo, hi)?;
    Ok((exp_point(a, false)?, exp_point(b, true)?))
}

// ---------- ln ----------

fn atanh_nonneg(a_lo: &BigUint, a_hi: &BigUint) -> (BigUint, BigUint) {
    let a2_lo = (a_lo * a_lo) >> EXP_SCALE;
    let a2_hi = shr_ceil_u(&(a_hi * a_hi), EXP_SCALE);
    let mut p_lo = a_lo.clone();
    let mut p_hi = a_hi.clone();
    let mut s_lo = a_lo.clone();
    let mut s_hi = a_hi.clone();
    for j in 1u64..=35 {
        p_lo = (&p_lo * &a2_lo) >> EXP_SCALE;
        p_hi = shr_ceil_u(&(&p_hi * &a2_hi), EXP_SCALE);
        let d = BigUint::from(2 * j + 1);
        s_lo += &p_lo / &d;
        s_hi += div_ceil_u(&p_hi, &d);
    }
    // Tail < 0.172^73 / (73 * 0.97) < 2^-189 < 1 * 2^-160.
    s_hi += 1u8;
    (s_lo, s_hi)
}

fn ln_point(x: f64, up: bool) -> Result<f64, &'static str> {
    if x == 1.0 {
        return Ok(0.0);
    }
    let (_, m, e) = decompose(x);
    let p = e + 52;
    // Choose k so u = x / 2^k lies in [sqrt(2)/2, sqrt(2)].
    // sqrt(2) * 2^52 = 6369051672525772.8...
    const SQRT2_52: u64 = 6_369_051_672_525_773;
    let (k, u_num, u_den) = if m >= SQRT2_52 {
        (p + 1, m, 1u64 << 53)
    } else {
        (p, m, 1u64 << 52)
    };
    // y = (u - 1) / (u + 1) = (u_num - u_den) / (u_num + u_den)
    let neg_y = u_num < u_den;
    let num_abs = u_num.abs_diff(u_den);
    let den = BigUint::from(u_num + u_den);
    let (ln_u_lo, ln_u_hi) = if num_abs == 0 {
        (BigInt::zero(), BigInt::zero())
    } else {
        let scaled = BigUint::from(num_abs) << EXP_SCALE;
        let y_lo = &scaled / &den;
        let y_hi = div_ceil_u(&scaled, &den);
        let (a_lo, a_hi) = atanh_nonneg(&y_lo, &y_hi);
        let two_lo = BigInt::from(a_lo << 1u32);
        let two_hi = BigInt::from(a_hi << 1u32);
        if neg_y {
            (-two_hi, -two_lo)
        } else {
            (two_lo, two_hi)
        }
    };
    let ln2 = ln2_160();
    let ln2_hi = ln2 + 1u8;
    let (res_lo, res_hi) = if k >= 0 {
        (ln2 * k + &ln_u_lo, &ln2_hi * k + &ln_u_hi)
    } else {
        (&ln2_hi * k + &ln_u_lo, ln2 * k + &ln_u_hi)
    };
    if up {
        dyadic_to_f64(&res_hi, -i64::from(EXP_SCALE), true)
    } else {
        dyadic_to_f64(&res_lo, -i64::from(EXP_SCALE), false)
    }
}

pub fn interval_ln(lo: f64, hi: f64) -> Result<(f64, f64), &'static str> {
    let (a, b) = validate_pair(lo, hi)?;
    if a <= 0.0 {
        return Err(LN_NONPOS);
    }
    Ok((ln_point(a, false)?, ln_point(b, true)?))
}

// ---------- sinh / cosh ----------

fn sinh_pos(x: f64, up: bool) -> Result<f64, &'static str> {
    if x == 0.0 {
        return Ok(0.0);
    }
    let tiny = f64::from_bits((1023 - 30) << 52); // 2^-30
    if x <= tiny {
        return Ok(if up { x.next_up() } else { x });
    }
    if x >= 712.0 {
        return Err(OVERFLOW);
    }
    let (e_lo, e_hi, k) = exp_dyadic(x);
    if k > 100 {
        // 0 < exp(-x) < 2^(1 - k) < 1 * 2^(k - 160) since 2k > 200 > 161.
        let exp = i128::from(k) - i128::from(EXP_SCALE) - 1;
        if up {
            round_pos_i128(&e_hi, exp, true)
        } else {
            round_pos_i128(&(&e_lo - 1u8), exp, false)
        }
    } else {
        let (m_lo, m_hi, mk) = exp_dyadic(-x);
        // Align both to exponent min(k, mk) - 160 = mk - 160 (since k >= 0 >= mk).
        let diff = (k - mk) as u32;
        let num_lo = (&e_lo << diff) - &m_hi;
        let num_hi = (&e_hi << diff) - &m_lo;
        let exp = i128::from(mk) - i128::from(EXP_SCALE) - 1;
        if up {
            round_pos_i128(&num_hi, exp, true)
        } else {
            round_pos_i128(&num_lo, exp, false)
        }
    }
}

fn sinh_point(x: f64, up: bool) -> Result<f64, &'static str> {
    if x == 0.0 {
        Ok(0.0)
    } else if x > 0.0 {
        sinh_pos(x, up)
    } else {
        let mag = sinh_pos(-x, !up)?;
        Ok(canon_zero(-mag))
    }
}

pub fn interval_sinh(lo: f64, hi: f64) -> Result<(f64, f64), &'static str> {
    let (a, b) = validate_pair(lo, hi)?;
    Ok((sinh_point(a, false)?, sinh_point(b, true)?))
}

fn cosh_pos(x: f64, up: bool) -> Result<f64, &'static str> {
    if x == 0.0 {
        return Ok(1.0);
    }
    let tiny = f64::from_bits((1023 - 30) << 52); // 2^-30
    if x <= tiny {
        return Ok(if up { 1.0f64.next_up() } else { 1.0 });
    }
    if x >= 712.0 {
        return Err(OVERFLOW);
    }
    let (e_lo, e_hi, k) = exp_dyadic(x);
    let val = if k > 100 {
        let exp = i128::from(k) - i128::from(EXP_SCALE) - 1;
        if up {
            round_pos_i128(&(&e_hi + 1u8), exp, true)?
        } else {
            round_pos_i128(&e_lo, exp, false)?
        }
    } else {
        let (m_lo, m_hi, mk) = exp_dyadic(-x);
        let diff = (k - mk) as u32;
        let num_lo = (&e_lo << diff) + &m_lo;
        let num_hi = (&e_hi << diff) + &m_hi;
        let exp = i128::from(mk) - i128::from(EXP_SCALE) - 1;
        if up {
            round_pos_i128(&num_hi, exp, true)?
        } else {
            round_pos_i128(&num_lo, exp, false)?
        }
    };
    Ok(if up { val } else { val.max(1.0) })
}

pub fn interval_cosh(lo: f64, hi: f64) -> Result<(f64, f64), &'static str> {
    let (a, b) = validate_pair(lo, hi)?;
    if a <= 0.0 && b >= 0.0 {
        let max_abs = (-a).max(b);
        Ok((1.0, cosh_pos(max_abs, true)?))
    } else if a > 0.0 {
        Ok((cosh_pos(a, false)?, cosh_pos(b, true)?))
    } else {
        Ok((cosh_pos(-b, false)?, cosh_pos(-a, true)?))
    }
}

// ---------- atan ----------

fn atan_small_nonneg(v: &BigUint) -> (BigInt, BigInt) {
    let v2_lo = (v * v) >> EXP_SCALE;
    let v2_hi = shr_ceil_u(&(v * v), EXP_SCALE);
    let mut p_lo = v.clone();
    let mut p_hi = v.clone();
    let mut s_lo = BigInt::from(v.clone());
    let mut s_hi = s_lo.clone();
    for j in 1u64..=25 {
        p_lo = (&p_lo * &v2_lo) >> EXP_SCALE;
        p_hi = shr_ceil_u(&(&p_hi * &v2_hi), EXP_SCALE);
        let d = BigUint::from(2 * j + 1);
        let q_lo = BigInt::from(&p_lo / &d);
        let q_hi = BigInt::from(div_ceil_u(&p_hi, &d));
        if (j & 1) == 1 {
            s_lo -= &q_hi;
            s_hi -= &q_lo;
        } else {
            s_lo += &q_lo;
            s_hi += &q_hi;
        }
    }
    // Last term j=25 is negative; alternating remainder in [0, 0.1^53 / 53] < 2^-160.
    s_hi += 1u8;
    (s_lo, s_hi)
}

fn atan_pos(x: f64, up: bool) -> Result<f64, &'static str> {
    if x == 0.0 {
        return Ok(0.0);
    }
    let tiny = f64::from_bits((1023 - 30) << 52); // 2^-30
    if x <= tiny {
        return Ok(if up { x } else { x.next_down() });
    }
    let huge = f64::from_bits((1023 + 60) << 52); // 2^60
    if x >= huge {
        // pi/2 lies strictly between 0x3ff921fb54442d18 and 0x3ff921fb54442d19,
        // and pi/2 - 0x3ff921fb54442d18 > 2^-54 > 1/x.
        return Ok(if up {
            f64::from_bits(0x3ff9_21fb_5444_2d19)
        } else {
            f64::from_bits(0x3ff9_21fb_5444_2d18)
        });
    }
    let one = BigUint::one() << EXP_SCALE;
    let one_sq = BigUint::one() << (2 * EXP_SCALE);
    let big_x = exact_fixed(x, EXP_SCALE).into_parts().1;
    let invert = big_x > one;
    let (mut u_lo, mut u_hi) = if invert {
        (&one_sq / &big_x, div_ceil_u(&one_sq, &big_x))
    } else {
        (big_x.clone(), big_x)
    };
    // Three halvings: u -> u / (1 + sqrt(1 + u^2)), reducing [0, 1] into [0, 0.0985).
    for _ in 0..3 {
        let s_hi = (&one_sq + &u_lo * &u_lo).sqrt() + 1u8;
        let denom_hi = &one + &s_hi;
        let next_lo = (&u_lo << EXP_SCALE) / &denom_hi;

        let s_lo = (&one_sq + &u_hi * &u_hi).sqrt();
        let denom_lo = &one + &s_lo;
        let next_hi = div_ceil_u(&(&u_hi << EXP_SCALE), &denom_lo);

        u_lo = next_lo;
        u_hi = next_hi;
    }
    let (a_lo_raw, _) = atan_small_nonneg(&u_lo);
    let (_, a_hi_raw) = atan_small_nonneg(&u_hi);
    let a_lo = a_lo_raw << 3u32;
    let a_hi = a_hi_raw << 3u32;
    let (res_lo, res_hi) = if invert {
        let pi_h = pi_half_160();
        (pi_h - &a_hi, (pi_h + 1u8) - &a_lo)
    } else {
        (a_lo, a_hi)
    };
    if up {
        dyadic_to_f64(&res_hi, -i64::from(EXP_SCALE), true)
    } else {
        dyadic_to_f64(&res_lo, -i64::from(EXP_SCALE), false)
    }
}

fn atan_point(x: f64, up: bool) -> Result<f64, &'static str> {
    if x == 0.0 {
        Ok(0.0)
    } else if x > 0.0 {
        atan_pos(x, up)
    } else {
        let mag = atan_pos(-x, !up)?;
        Ok(canon_zero(-mag))
    }
}

pub fn interval_atan(lo: f64, hi: f64) -> Result<(f64, f64), &'static str> {
    let (a, b) = validate_pair(lo, hi)?;
    Ok((atan_point(a, false)?, atan_point(b, true)?))
}

// ---------- sin / cos (Payne-Hanek full-precision reduction) ----------

/// Certified enclosure `[u_lo, u_hi] * 2^-200` of `u(x) = x * (2 / pi)` for
/// every finite `f64` `x`. For `0 < |x| <= 2^-30`, `|u(x)| < 2^-30`, so
/// `[0, 2^170]` (or `[-2^170, 0]`) is a sound enclosure at scale `2^200` and
/// preserves all extremum checks (tiny endpoints are evaluated directly in
/// `trig_point`).
fn two_over_pi_scaled(x: f64) -> (BigInt, BigInt) {
    if x == 0.0 {
        return (BigInt::zero(), BigInt::zero());
    }
    let tiny = f64::from_bits((1023 - 30) << 52); // 2^-30
    if x.abs() <= tiny {
        // Sound enclosure: 0 < x * (2/pi) < 2^-30 for 0 < x <= 2^-30.
        let bound = BigInt::one() << (TRIG_SCALE - 30);
        return if x > 0.0 {
            (BigInt::zero(), bound)
        } else {
            (-bound, BigInt::zero())
        };
    }
    let (neg, m, e) = decompose(x);
    let k = two_over_pi_1280();
    let k1 = k + 1u8;
    let bm = BigUint::from(m);
    let prod_lo = &bm * k;
    let prod_hi = &bm * &k1;
    // Value is [prod_lo, prod_hi] * 2^(e - 1280); convert to * 2^-200.
    // Since |x| > 2^-30, e >= -82 and e <= 971, so shift = 1080 - e in [109, 1162].
    let shift = (1280 - i64::from(TRIG_SCALE) - e) as u32;
    let u_abs_lo = BigInt::from(prod_lo >> shift);
    let u_abs_hi = BigInt::from(shr_ceil_u(&prod_hi, shift));
    if neg {
        (-u_abs_hi, -u_abs_lo)
    } else {
        (u_abs_lo, u_abs_hi)
    }
}

fn mul_interval_scaled(
    a_lo: &BigInt,
    a_hi: &BigInt,
    b_lo: &BigInt,
    b_hi: &BigInt,
    scale: u32,
) -> (BigInt, BigInt) {
    let p1 = a_lo * b_lo;
    let p2 = a_lo * b_hi;
    let p3 = a_hi * b_lo;
    let p4 = a_hi * b_hi;
    let min_p = p1.clone().min(p2.clone()).min(p3.clone()).min(p4.clone());
    let max_p = p1.max(p2).max(p3).max(p4);
    (shr_floor(&min_p, scale), shr_ceil(&max_p, scale))
}

/// Evaluate `sin(v)` for `v = V * 2^-200` with `0 <= v < 0.786`.
fn sin_small_nonneg(v: &BigUint) -> (BigInt, BigInt) {
    if v.is_zero() {
        return (BigInt::zero(), BigInt::zero());
    }
    let v2_lo = (v * v) >> TRIG_SCALE;
    let v2_hi = shr_ceil_u(&(v * v), TRIG_SCALE);
    let mut term_lo = v.clone();
    let mut term_hi = v.clone();
    let mut s_lo = BigInt::from(v.clone());
    let mut s_hi = s_lo.clone();
    // Terms k = 3, 5, ..., 51 (j = 1..=25). j=25 is subtracted, so remainder > 0.
    for j in 1u64..=25 {
        let fact = BigUint::from((2 * j) * (2 * j + 1)) << TRIG_SCALE;
        term_lo = (&term_lo * &v2_lo) / &fact;
        term_hi = div_ceil_u(&(&term_hi * &v2_hi), &fact);
        let t_lo = BigInt::from(term_lo.clone());
        let t_hi = BigInt::from(term_hi.clone());
        if (j & 1) == 1 {
            s_lo -= &t_hi;
            s_hi -= &t_lo;
        } else {
            s_lo += &t_lo;
            s_hi += &t_hi;
        }
    }
    // Remainder in [0, 0.786^53 / 53!] < 2^-240 < 1 * 2^-200.
    s_hi += 1u8;
    (s_lo, s_hi)
}

fn sin_small_signed(v: &BigInt) -> (BigInt, BigInt) {
    if v.is_negative() {
        let (lo, hi) = sin_small_nonneg(v.magnitude());
        (-hi, -lo)
    } else {
        sin_small_nonneg(v.magnitude())
    }
}

/// Evaluate `cos(v)` for `v = V * 2^-200` with `0 <= v < 0.786`.
fn cos_small_nonneg(v: &BigUint) -> (BigInt, BigInt) {
    let one = BigInt::one() << TRIG_SCALE;
    if v.is_zero() {
        return (one.clone(), one);
    }
    let v2_lo = (v * v) >> TRIG_SCALE;
    let v2_hi = shr_ceil_u(&(v * v), TRIG_SCALE);
    let mut term_lo = BigUint::one() << TRIG_SCALE;
    let mut term_hi = term_lo.clone();
    let mut s_lo = one.clone();
    let mut s_hi = one;
    // Terms k = 2, 4, ..., 50 (j = 1..=25). j=25 is subtracted, so remainder > 0.
    for j in 1u64..=25 {
        let fact = BigUint::from((2 * j - 1) * (2 * j)) << TRIG_SCALE;
        term_lo = (&term_lo * &v2_lo) / &fact;
        term_hi = div_ceil_u(&(&term_hi * &v2_hi), &fact);
        let t_lo = BigInt::from(term_lo.clone());
        let t_hi = BigInt::from(term_hi.clone());
        if (j & 1) == 1 {
            s_lo -= &t_hi;
            s_hi -= &t_lo;
        } else {
            s_lo += &t_lo;
            s_hi += &t_hi;
        }
    }
    // Remainder in [0, 0.786^52 / 52!] < 2^-234 < 1 * 2^-200.
    s_hi += 1u8;
    (s_lo, s_hi)
}

fn trig_point(x: f64, is_cos: bool, u_lo: &BigInt, u_hi: &BigInt) -> (f64, f64) {
    if x == 0.0 {
        return if is_cos { (1.0, 1.0) } else { (0.0, 0.0) };
    }
    let tiny = f64::from_bits((1023 - 30) << 52); // 2^-30
    if x.abs() <= tiny {
        return if is_cos {
            (1.0f64.next_down(), 1.0)
        } else if x > 0.0 {
            (x.next_down(), x)
        } else {
            (x, x.next_up())
        };
    }
    // Nearest integer q to u_lo / 2^200.
    let half = BigInt::one() << (TRIG_SCALE - 1);
    let q = shr_floor(&(u_lo + &half), TRIG_SCALE);
    let q_scaled = &q << TRIG_SCALE;
    let f_lo = u_lo - &q_scaled;
    let f_hi = u_hi - &q_scaled;
    let pi_h = pi_half_200();
    let pi_h_hi = pi_h + 1u8;
    let (r_lo, r_hi) = mul_interval_scaled(&f_lo, &f_hi, pi_h, &pi_h_hi, TRIG_SCALE);
    let q_mod = (&q & BigInt::from(3u8)).to_u8().unwrap();
    // sin(q*pi/2 + r): 0:+sin, 1:+cos, 2:-sin, 3:-cos
    // cos(q*pi/2 + r): 0:+cos, 1:-sin, 2:-cos, 3:+sin
    let phase = if is_cos { (q_mod + 1) & 3 } else { q_mod };
    let (val_lo, val_hi) = match phase {
        0 => (sin_small_signed(&r_lo).0, sin_small_signed(&r_hi).1),
        2 => {
            let lo = sin_small_signed(&r_lo).0;
            let hi = sin_small_signed(&r_hi).1;
            (-hi, -lo)
        }
        1 | 3 => {
            let abs_lo = r_lo.magnitude().clone();
            let abs_hi = r_hi.magnitude().clone();
            let abs_max = abs_lo.clone().max(abs_hi.clone());
            let abs_min = if !r_lo.is_positive() && !r_hi.is_negative() {
                BigUint::zero()
            } else {
                abs_lo.min(abs_hi)
            };
            let c_lo = cos_small_nonneg(&abs_max).0;
            let c_hi = cos_small_nonneg(&abs_min).1;
            if phase == 1 {
                (c_lo, c_hi)
            } else {
                (-c_hi, -c_lo)
            }
        }
        _ => unreachable!(),
    };
    let lo = dyadic_to_f64(&val_lo, -i64::from(TRIG_SCALE), false)
        .unwrap()
        .clamp(-1.0, 1.0);
    let hi = dyadic_to_f64(&val_hi, -i64::from(TRIG_SCALE), true)
        .unwrap()
        .clamp(-1.0, 1.0);
    (canon_zero(lo), canon_zero(hi))
}

fn interval_trig(lo: f64, hi: f64, is_cos: bool) -> Result<(f64, f64), &'static str> {
    let (a, b) = validate_pair(lo, hi)?;
    let width = b - a;
    if !width.is_finite() || width >= 6.29 {
        return Ok((-1.0, 1.0));
    }
    let (ua_lo, ua_hi) = two_over_pi_scaled(a);
    let (ub_lo, ub_hi) = two_over_pi_scaled(b);
    let (a_lo, a_hi) = trig_point(a, is_cos, &ua_lo, &ua_hi);
    let (b_lo, b_hi) = if a == b {
        (a_lo, a_hi)
    } else {
        trig_point(b, is_cos, &ub_lo, &ub_hi)
    };
    let mut out_lo = a_lo.min(b_lo);
    let mut out_hi = a_hi.max(b_hi);
    // Check every integer n in [ceil(u_lo(a)), floor(u_hi(b))] for extrema.
    let n_start = shr_ceil(&ua_lo, TRIG_SCALE);
    let n_end = shr_floor(&ub_hi, TRIG_SCALE);
    let max_res = if is_cos { 0u8 } else { 1u8 };
    let min_res = if is_cos { 2u8 } else { 3u8 };
    if n_start <= n_end {
        let mut n = n_start;
        while n <= n_end {
            let rem = (&n & BigInt::from(3u8)).to_u8().unwrap();
            if rem == max_res {
                out_hi = 1.0;
            }
            if rem == min_res {
                out_lo = -1.0;
            }
            if out_lo == -1.0 && out_hi == 1.0 {
                break;
            }
            n += 1u8;
        }
    }
    Ok((
        canon_zero(out_lo.clamp(-1.0, 1.0)),
        canon_zero(out_hi.clamp(-1.0, 1.0)),
    ))
}

pub fn interval_sin(lo: f64, hi: f64) -> Result<(f64, f64), &'static str> {
    interval_trig(lo, hi, false)
}

pub fn interval_cos(lo: f64, hi: f64) -> Result<(f64, f64), &'static str> {
    interval_trig(lo, hi, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sqrt_exact_and_sound() {
        assert_eq!(interval_sqrt(0.0, 0.0), Ok((0.0, 0.0)));
        assert_eq!(interval_sqrt(-0.0, -0.0), Ok((0.0, 0.0)));
        assert_eq!(interval_sqrt(4.0, 9.0), Ok((2.0, 3.0)));
        let (lo, hi) = interval_sqrt(2.0, 2.0).unwrap();
        assert_eq!(lo.next_up(), hi);
        assert!(lo * lo < 2.0 && hi * hi > 2.0);
        // Subnormal exact square root: sqrt(2^-1074) = 2^-537
        let tiny = f64::from_bits(1);
        let (tlo, thi) = interval_sqrt(tiny, tiny).unwrap();
        assert_eq!(tlo, thi);
        assert_eq!(tlo, f64::from_bits((1023 - 537) << 52));
        // Domain error (smallest negative subnormal -5e-324 and -1.0)
        assert_eq!(interval_sqrt(-tiny, 1.0), Err(SQRT_NEG));
        assert_eq!(interval_sqrt(-1.0, -0.5), Err(SQRT_NEG));
    }

    #[test]
    fn sqr_straddling_and_edges() {
        assert_eq!(interval_sqr(-2.0, 3.0), Ok((0.0, 9.0)));
        assert_eq!(interval_sqr(-3.0, -2.0), Ok((4.0, 9.0)));
        assert_eq!(interval_sqr(0.0, 0.0), Ok((0.0, 0.0)));
        assert_eq!(interval_sqr(-1e-200, 1e-200), Ok((0.0, f64::from_bits(1))));
        assert_eq!(interval_sqr(1e200, 1e200), Err(OVERFLOW));
    }

    #[test]
    fn powi_all_cases() {
        assert_eq!(interval_powi(-2.0, 3.0, 0), Ok((1.0, 1.0)));
        assert_eq!(interval_powi(0.0, 0.0, 0), Ok((1.0, 1.0)));
        assert_eq!(interval_powi(-2.0, 3.0, 1), Ok((-2.0, 3.0)));
        assert_eq!(interval_powi(-2.0, 3.0, 2), Ok((0.0, 9.0)));
        assert_eq!(interval_powi(-2.0, 3.0, 3), Ok((-8.0, 27.0)));
        assert_eq!(interval_powi(-2.0, 3.0, 4), Ok((0.0, 81.0)));
        assert_eq!(interval_powi(-2.0, 3.0, -1), Err(NEG_POW_ZERO));
        assert_eq!(interval_powi(0.0, 1.0, -2), Err(NEG_POW_ZERO));
        assert_eq!(interval_powi(-1.0, 0.0, -3), Err(NEG_POW_ZERO));
        assert_eq!(interval_powi(2.0, 4.0, -2), Ok((0.0625, 0.25)));
        assert_eq!(interval_powi(-4.0, -2.0, -2), Ok((0.0625, 0.25)));
        assert_eq!(interval_powi(-4.0, -2.0, -3), Ok((-0.125, -0.015625)));
        // Extreme i64::MIN / i64::MAX
        assert_eq!(interval_powi(1.0, 1.0, i64::MIN), Ok((1.0, 1.0)));
        assert_eq!(interval_powi(-1.0, -1.0, i64::MIN), Ok((1.0, 1.0)));
        assert_eq!(interval_powi(-1.0, -1.0, i64::MIN + 1), Ok((-1.0, -1.0)));
        assert_eq!(
            interval_powi(f64::MAX, f64::MAX, i64::MIN),
            Ok((0.0, f64::from_bits(1)))
        );
        assert_eq!(
            interval_powi(f64::from_bits(1), f64::from_bits(1), i64::MIN),
            Err(OVERFLOW)
        );
        // (1 + 2^-52)^(2^60) ~ e^256 ~ 1.511e111 (finite!)
        let near_one = 1.0f64.next_up();
        let (lo, hi) = interval_powi(near_one, near_one, 1i64 << 60).unwrap();
        assert!(lo.is_finite() && hi.is_finite() && lo <= hi);
        assert!(lo > 1.5e111 && hi < 1.6e111);
        assert!(lo.next_up() == hi || lo == hi);
    }

    #[test]
    fn exp_and_ln_soundness() {
        assert_eq!(interval_exp(0.0, 0.0), Ok((1.0, 1.0)));
        let (elo, ehi) = interval_exp(1.0, 1.0).unwrap();
        assert_eq!(elo.next_up(), ehi);
        assert!(elo <= std::f64::consts::E && std::f64::consts::E <= ehi);
        assert_eq!(interval_exp(710.0, 710.0), Err(OVERFLOW));
        assert_eq!(interval_exp(-1000.0, -1000.0), Ok((0.0, f64::from_bits(1))));
        let tiny = f64::from_bits(1);
        assert_eq!(interval_exp(tiny, tiny), Ok((1.0, 1.0f64.next_up())));
        assert_eq!(interval_exp(-tiny, -tiny), Ok((1.0f64.next_down(), 1.0)));

        assert_eq!(interval_ln(1.0, 1.0), Ok((0.0, 0.0)));
        assert_eq!(interval_ln(0.0, 1.0), Err(LN_NONPOS));
        assert_eq!(interval_ln(-1.0, 2.0), Err(LN_NONPOS));
        let (llo, lhi) = interval_ln(2.0, 2.0).unwrap();
        assert_eq!(llo.next_up(), lhi);
        assert!(llo <= std::f64::consts::LN_2 && std::f64::consts::LN_2 <= lhi);
        // Round-trip: ln(exp(x)) contains x
        for x in [-700.0, -10.5, -1.0, -1e-10, 0.0, 1e-10, 1.0, 10.5, 700.0] {
            let (a, b) = interval_exp(x, x).unwrap();
            let (ra, rb) = interval_ln(a, b).unwrap();
            assert!(ra <= x && x <= rb, "roundtrip failed at {x}: [{ra}, {rb}]");
        }
    }

    #[test]
    fn sinh_cosh_soundness() {
        assert_eq!(interval_sinh(0.0, 0.0), Ok((0.0, 0.0)));
        assert_eq!(interval_cosh(0.0, 0.0), Ok((1.0, 1.0)));
        // cosh straddling 0 guarantees lower = 1.0
        let (clo, chi) = interval_cosh(-2.0, 1.0).unwrap();
        assert_eq!(clo, 1.0);
        assert!(chi >= 2.0f64.cosh());
        // sinh(710.0) and cosh(710.0) are finite (~1.117e308 < f64::MAX) even though exp(710) overflows!
        let (slo, shi) = interval_sinh(710.0, 710.0).unwrap();
        assert!(slo.is_finite() && shi.is_finite() && slo <= shi && slo > 1e308);
        let (clo, chi) = interval_cosh(710.0, 710.0).unwrap();
        assert!(clo.is_finite() && chi.is_finite() && clo <= chi && clo > 1e308);
        assert_eq!(interval_sinh(711.0, 711.0), Err(OVERFLOW));
        assert_eq!(interval_cosh(-711.0, 0.0), Err(OVERFLOW));
        // Identity: cosh(x)^2 - sinh(x)^2 contains 1
        for x in [-10.0, -1.5, -1e-12, 0.0, 1e-12, 1.5, 10.0] {
            let (sl, sh) = interval_sinh(x, x).unwrap();
            let (cl, ch) = interval_cosh(x, x).unwrap();
            let (s2l, s2h) = interval_sqr(sl, sh).unwrap();
            let (c2l, c2h) = interval_sqr(cl, ch).unwrap();
            assert!(c2l - s2h <= 1.0 && 1.0 <= c2h - s2l, "at {x}");
        }
    }

    #[test]
    fn atan_soundness() {
        assert_eq!(interval_atan(0.0, 0.0), Ok((0.0, 0.0)));
        let (lo, hi) = interval_atan(1.0, 1.0).unwrap();
        assert_eq!(lo.next_up(), hi);
        assert!(lo <= std::f64::consts::FRAC_PI_4 && std::f64::consts::FRAC_PI_4 <= hi);
        let (lo, hi) = interval_atan(1e300, 1e300).unwrap();
        assert_eq!(lo.to_bits(), 0x3ff9_21fb_5444_2d18);
        assert_eq!(hi.to_bits(), 0x3ff9_21fb_5444_2d19);
        let (lo, hi) = interval_atan(-1e300, -1e300).unwrap();
        assert_eq!(lo, -f64::from_bits(0x3ff9_21fb_5444_2d19));
        assert_eq!(hi, -f64::from_bits(0x3ff9_21fb_5444_2d18));
    }

    #[test]
    fn sin_cos_extrema_saturation_and_huge_args() {
        assert_eq!(interval_sin(0.0, 0.0), Ok((0.0, 0.0)));
        assert_eq!(interval_cos(0.0, 0.0), Ok((1.0, 1.0)));
        // Crossing pi/2
        let (lo, hi) = interval_sin(0.0, 2.0).unwrap();
        assert_eq!(lo, 0.0);
        assert_eq!(hi, 1.0);
        // Crossing pi for cos
        let (lo, hi) = interval_cos(3.0, 3.2).unwrap();
        assert_eq!(lo, -1.0);
        assert!(hi >= 3.0f64.cos());
        // Negative extrema: sin([-2, 0]) hits -pi/2 (-1), cos([-4, -2]) hits -pi (-1),
        // sin([-5, -4]) hits -3pi/2 (+1), cos([-1e-100, 1e-100]) hits 0 (+1)
        let (lo, hi) = interval_sin(-2.0, 0.0).unwrap();
        assert_eq!(lo, -1.0);
        assert_eq!(hi, 0.0);
        let (lo, hi) = interval_cos(-4.0, -2.0).unwrap();
        assert_eq!(lo, -1.0);
        assert!(hi >= (-2.0f64).cos());
        let (lo, hi) = interval_sin(-5.0, -4.0).unwrap();
        assert_eq!(hi, 1.0);
        assert!(lo <= (-4.0f64).sin());
        let (lo, hi) = interval_cos(-1e-100, 1e-100).unwrap();
        assert_eq!(lo, 1.0f64.next_down());
        assert_eq!(hi, 1.0);
        let (lo, hi) = interval_sin(-1e-100, 1e-100).unwrap();
        assert_eq!(lo, -1e-100);
        assert_eq!(hi, 1e-100);
        // Verify two_over_pi_scaled returns a true mathematical enclosure for subnormals & tiny x
        let tiny = f64::from_bits(1);
        let (ulo, uhi) = two_over_pi_scaled(tiny);
        assert!(ulo.is_zero() && uhi.is_positive());
        let (ulo, uhi) = two_over_pi_scaled(-tiny);
        assert!(ulo.is_negative() && uhi.is_zero());
        // Saturation >= 2*pi
        assert_eq!(interval_sin(0.0, 6.29), Ok((-1.0, 1.0)));
        assert_eq!(interval_cos(-10.0, 10.0), Ok((-1.0, 1.0)));
        // Exact saturation right at 2*pi
        let two_pi_up = (2.0 * std::f64::consts::PI).next_up();
        assert_eq!(interval_sin(0.0, two_pi_up), Ok((-1.0, 1.0)));
        assert_eq!(interval_cos(0.0, two_pi_up), Ok((-1.0, 1.0)));
        // Huge arguments (Payne-Hanek): sin(1e100) and cos(1e100) must satisfy sin^2 + cos^2 contains 1
        // and be tightly 1-ULP wide!
        for x in [
            1e20,
            1e100,
            -1e100,
            f64::MAX,
            -f64::MAX,
            // Kahan/Ng worst-case f64 near a multiple of pi/2: 6381956970095103 * 2^797
            f64::from_bits(((797 + 1075) << 52) | (6_381_956_970_095_103u64 & ((1 << 52) - 1))),
        ] {
            let (sl, sh) = interval_sin(x, x).unwrap();
            let (cl, ch) = interval_cos(x, x).unwrap();
            assert!(-1.0 <= sl && sl <= sh && sh <= 1.0, "sin bounds at {x}");
            assert!(-1.0 <= cl && cl <= ch && ch <= 1.0, "cos bounds at {x}");
            assert!(
                sl == sh || sl.next_up() == sh,
                "sin not tight at {x}: [{sl}, {sh}]"
            );
            assert!(
                cl == ch || cl.next_up() == ch,
                "cos not tight at {x}: [{cl}, {ch}]"
            );
            let (s2l, s2h) = interval_sqr(sl, sh).unwrap();
            let (c2l, c2h) = interval_sqr(cl, ch).unwrap();
            assert!(
                s2l + c2l <= 1.0 && 1.0 <= s2h + c2h,
                "pythagorean identity failed at {x}"
            );
        }
    }

    #[test]
    fn high_precision_reference_containment_and_isotony() {
        use num_rational::BigRational as Ratio;
        // Check high-precision 35-digit reference values lie strictly inside [lo, hi]
        // and that [lo, hi] is at most 1 ULP wide.
        let check_ref = |name: &str, (lo, hi): (f64, f64), decimal_ref: &str| {
            let neg = decimal_ref.starts_with('-');
            let s = decimal_ref.strip_prefix('-').unwrap_or(decimal_ref);
            let (whole, frac) = s.split_once('.').unwrap();
            let numer = BigInt::parse_bytes(format!("{whole}{frac}").as_bytes(), 10).unwrap();
            let numer = if neg { -numer } else { numer };
            let denom = BigInt::from(10u8).pow(frac.len() as u32);
            let exact = Ratio::new(numer, denom);
            let r_lo = Ratio::from_float(lo).unwrap();
            let r_hi = Ratio::from_float(hi).unwrap();
            assert!(
                r_lo <= exact && exact <= r_hi,
                "{name}: exact {decimal_ref} not in [{lo}, {hi}]"
            );
            assert!(
                lo == hi || lo.next_up() == hi,
                "{name}: [{lo}, {hi}] wider than 1 ULP"
            );
        };
        check_ref(
            "sqrt(2)",
            interval_sqrt(2.0, 2.0).unwrap(),
            "1.41421356237309504880168872420969808",
        );
        check_ref(
            "exp(1)",
            interval_exp(1.0, 1.0).unwrap(),
            "2.71828182845904523536028747135266250",
        );
        check_ref(
            "exp(-1)",
            interval_exp(-1.0, -1.0).unwrap(),
            "0.36787944117144232159552377016146087",
        );
        check_ref(
            "ln(2)",
            interval_ln(2.0, 2.0).unwrap(),
            "0.69314718055994530941723212145817657",
        );
        check_ref(
            "ln(10)",
            interval_ln(10.0, 10.0).unwrap(),
            "2.30258509299404568401799145468436421",
        );
        check_ref(
            "sin(1)",
            interval_sin(1.0, 1.0).unwrap(),
            "0.84147098480789650665250232163029899",
        );
        check_ref(
            "cos(1)",
            interval_cos(1.0, 1.0).unwrap(),
            "0.54030230586813971740093660744297660",
        );
        // sin/cos(f64(1e100)), f64::MAX, and Kahan/Ng worst case from 500-digit reference:
        check_ref(
            "sin(1e100)",
            interval_sin(1e100, 1e100).unwrap(),
            "-0.38063773100502866607187092333210730",
        );
        check_ref(
            "cos(1e100)",
            interval_cos(1e100, 1e100).unwrap(),
            "0.92472423875193378587934397357424838",
        );
        check_ref(
            "sin(f64::MAX)",
            interval_sin(f64::MAX, f64::MAX).unwrap(),
            "0.00496195478918406179050267119707471",
        );
        check_ref(
            "cos(f64::MAX)",
            interval_cos(f64::MAX, f64::MAX).unwrap(),
            "-0.99998768942655993746487006630693440",
        );
        let kahan =
            f64::from_bits(((797 + 1075) << 52) | (6_381_956_970_095_103u64 & ((1 << 52) - 1)));
        check_ref(
            "sin(kahan)",
            interval_sin(kahan, kahan).unwrap(),
            "0.99999999999999999999999999999999999989",
        );
        check_ref(
            "cos(kahan)",
            interval_cos(kahan, kahan).unwrap(),
            "-0.00000000000000000046871659242546276111225828",
        );
        check_ref(
            "atan(1)",
            interval_atan(1.0, 1.0).unwrap(),
            "0.78539816339744830961566084581987572",
        );
        check_ref(
            "atan(2)",
            interval_atan(2.0, 2.0).unwrap(),
            "1.10714871779409050301706546017853704",
        );
        check_ref(
            "sinh(1)",
            interval_sinh(1.0, 1.0).unwrap(),
            "1.17520119364380145688238185059560082",
        );
        check_ref(
            "cosh(1)",
            interval_cosh(1.0, 1.0).unwrap(),
            "1.54308063481524377847790562075706168",
        );

        // Inclusion isotony: inner subset outer => f(inner) subset f(outer)
        let inner = (0.5, 1.5);
        let outer = (0.25, 2.0);
        for f in [
            interval_sqr,
            interval_sqrt,
            interval_exp,
            interval_ln,
            interval_sin,
            interval_cos,
            interval_atan,
            interval_sinh,
            interval_cosh,
        ] {
            let (il, ih) = f(inner.0, inner.1).unwrap();
            let (ol, oh) = f(outer.0, outer.1).unwrap();
            assert!(ol <= il && ih <= oh, "[{il},{ih}] not subset [{ol},{oh}]");
        }
    }
}
