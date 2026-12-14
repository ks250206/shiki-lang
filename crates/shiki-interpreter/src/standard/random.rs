//! Deterministic simulation only. OS entropy goes through the host policy.
//!
//! Every operation is a pure function of an explicit SplitMix64 state. The
//! seed+count functions start from `state = seed`; the `next_*` and `fill_*`
//! functions additionally return the advanced state so `std.random.Rng` can
//! thread it through a computation. `uniform(s, n)` therefore equals
//! `rng(s).fill_uniform(n).0` and the first `n` results of `next_f64`.
//! The JavaScript backend mirrors this file operation for operation.
use super::{Data, int, result};
use crate::array::{Buffer, Kind};
use crate::value::Value as V;
use shiki_syntax::{Fallible, Literal as L, Span, TUPLE};
use std::collections::HashMap;

/// Largest `count` (and population `size`) of one batch: 2^24 elements,
/// 128 MiB as packed 64-bit words.
const COUNT_LIMIT: usize = 1 << 24;
/// Attempts per sample before a rejection sampler reports an error.
const REJECTIONS: usize = 128;
/// Largest Poisson mean; every integer up to 2^53 stays exact in F64.
const POISSON_LIMIT: f64 = 4_503_599_627_370_496.0;

// Vigna's SplitMix64 reference stream. Specify each operation explicitly so
// reproducing a run does not depend on the version of a platform RNG.
struct SplitMix64(u64);

impl SplitMix64 {
    #[inline]
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e3779b97f4a7c15);
        let mut x = self.0;
        x = (x ^ (x >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        x = (x ^ (x >> 27)).wrapping_mul(0x94d049bb133111eb);
        x ^ (x >> 31)
    }

    #[inline]
    fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / 9007199254740992.0
    }

    // Discard the incomplete block before taking the remainder to avoid bias.
    #[inline]
    fn below_with_threshold(&mut self, bound: u64, threshold: u64) -> Data<u64> {
        for _ in 0..REJECTIONS {
            let x = self.next();
            if x >= threshold {
                return Ok(x % bound);
            }
        }
        Err("random rejection limit exceeded".into())
    }

    #[inline]
    fn below(&mut self, bound: u64) -> Data<u64> {
        if bound.is_power_of_two() {
            return Ok(self.next() & (bound - 1));
        }
        self.below_with_threshold(bound, bound.wrapping_neg() % bound)
    }

    // Box–Muller with a strictly positive argument to log; two draws per sample.
    // Transcendentals use the shared fdlibm port, so targets agree bit for bit.
    #[inline]
    fn normal(&mut self, mean: f64, deviation: f64) -> Data<f64> {
        let radius = (-2.0 * fdlibm::ln(1.0 - self.unit())).sqrt();
        let x = mean + deviation * radius * fdlibm::cos(std::f64::consts::TAU * self.unit());
        if x.is_finite() {
            Ok(x)
        } else {
            Err("non-finite normal sample".into())
        }
    }

    // Inversion: -ln(1 - u) / rate with 1 - u in (0, 1]; one draw per sample.
    #[inline]
    fn exponential(&mut self, rate: f64) -> Data<f64> {
        let x = -fdlibm::ln(1.0 - self.unit()) / rate;
        if x.is_finite() {
            Ok(x)
        } else {
            Err("non-finite exponential sample".into())
        }
    }

    fn poisson(&mut self, lambda: f64) -> Data<i64> {
        let params = PoissonParams::new(lambda);
        self.poisson_with(&params)
    }

    fn poisson_with(&mut self, params: &PoissonParams) -> Data<i64> {
        match *params {
            PoissonParams::Small { lambda, exp_neg } => {
                // Sequential inversion of the CDF with one uniform draw.
                let u = self.unit();
                let mut p = exp_neg;
                let mut s = p;
                let mut k = 0i64;
                while u > s {
                    k += 1;
                    p *= lambda / k as f64;
                    s += p;
                    if p == 0.0 {
                        break;
                    }
                }
                Ok(k)
            }
            PoissonParams::Large {
                lambda,
                loglam,
                b,
                a,
                log_invalpha,
                vr,
            } => {
                // Hörmann's PTRS transformed rejection (1993), two draws per attempt.
                for _ in 0..REJECTIONS {
                    let u = self.unit() - 0.5;
                    let v = self.unit();
                    let us = 0.5 - u.abs();
                    let k = ((2.0 * a / us + b) * u + lambda + 0.43).floor();
                    if !(0.0..=2.0 * POISSON_LIMIT).contains(&k) {
                        continue;
                    }
                    if us >= 0.07 && v <= vr {
                        return Ok(k as i64);
                    }
                    if us < 0.013 && v > us {
                        continue;
                    }
                    if fdlibm::ln(v) + log_invalpha - fdlibm::ln(a / (us * us) + b)
                        <= poisson_log_pmf(k, lambda, loglam)
                    {
                        return Ok(k as i64);
                    }
                }
                Err("random rejection limit exceeded".into())
            }
        }
    }
}

enum PoissonParams {
    Small {
        lambda: f64,
        exp_neg: f64,
    },
    Large {
        lambda: f64,
        loglam: f64,
        b: f64,
        a: f64,
        log_invalpha: f64,
        vr: f64,
    },
}

impl PoissonParams {
    fn new(lambda: f64) -> Self {
        if lambda < 10.0 {
            Self::Small {
                lambda,
                exp_neg: fdlibm::exp(-lambda),
            }
        } else {
            let slam = lambda.sqrt();
            let loglam = fdlibm::ln(lambda);
            let b = 0.931 + 2.53 * slam;
            let a = -0.059 + 0.02483 * b;
            let invalpha = 1.1239 + 1.1328 / (b - 3.4);
            let vr = 0.9277 - 3.6224 / (b - 2.0);
            Self::Large {
                lambda,
                loglam,
                b,
                a,
                log_invalpha: fdlibm::ln(invalpha),
                vr,
            }
        }
    }
}

// Stirling remainder R(x) = ln Γ(x) - ((x - 1/2) ln x - x + (1/2) ln(2π))
// for x ≥ 7, using only arithmetic so every backend matches bit-for-bit.
#[allow(clippy::excessive_precision)]
fn stirling_remainder(x: f64) -> f64 {
    const A: [f64; 10] = [
        8.333333333333333e-02,
        -2.777777777777778e-03,
        7.936507936507937e-04,
        -5.952380952380952e-04,
        8.417508417508418e-04,
        -1.917526917526918e-03,
        6.410256410256410e-03,
        -2.955065359477124e-02,
        1.796443723688307e-01,
        -1.39243221690590e+00,
    ];
    let x2 = (1.0 / x) * (1.0 / x);
    let mut gl0 = A[9];
    for k in (0..9).rev() {
        gl0 *= x2;
        gl0 += A[k];
    }
    gl0 / x
}

// ln Γ(x) for x ≥ 1 from a Stirling series shifted to x ≥ 7, using only
// arithmetic and ln so every backend evaluates the same expression.
fn log_gamma(x: f64) -> f64 {
    if x == 1.0 || x == 2.0 {
        return 0.0;
    }
    let n = if x < 7.0 { (7.0 - x).floor() } else { 0.0 };
    let mut x0 = x + n;
    let mut gl =
        stirling_remainder(x0) + 0.5 * 1.8378770664093453 + (x0 - 0.5) * fdlibm::ln(x0) - x0;
    let mut i = 0.0;
    while i < n {
        gl -= fdlibm::ln(x0 - 1.0);
        x0 -= 1.0;
        i += 1.0;
    }
    gl
}

// Numerically stable log PMF: -lambda + k ln(lambda) - ln(k!).
// For k >= 10, express via Loader's deviance so large lambda up to 2^52 does
// not suffer catastrophic cancellation between lambda, k ln(lambda) and ln(k!).
fn poisson_log_pmf(k: f64, lambda: f64, loglam: f64) -> f64 {
    if k < 10.0 {
        return -lambda + k * loglam - log_gamma(k + 1.0);
    }
    let d = k - lambda;
    let sum = k + lambda;
    let deviance = if d.abs() < 0.1 * sum {
        let v = d / sum;
        let v2 = v * v;
        let mut ej = 2.0 * k * v;
        let mut s = d * v;
        for j in 1..20 {
            ej *= v2;
            let next = s + ej / (2 * j + 1) as f64;
            if next == s {
                break;
            }
            s = next;
        }
        s
    } else {
        k * fdlibm::ln(k / lambda) - d
    };
    -deviance - 0.5 * (1.8378770664093453 + fdlibm::ln(k)) - stirling_remainder(k)
}

fn count(v: &V) -> Data<usize> {
    match v.integer() {
        n @ 0..=0x100_0000 => Ok(n as usize),
        _ => Err("expected a count in 0..=16777216".into()),
    }
}

fn finite(v: &V) -> Data<f64> {
    match v {
        V::Lit(L::Float(x)) if x.is_finite() => Ok(*x),
        _ => Err("expected a finite F64".into()),
    }
}

fn probability(v: &V) -> Data<f64> {
    let p = finite(v)?;
    if !(0.0..=1.0).contains(&p) {
        return Err("expected a probability in [0, 1]".into());
    }
    Ok(p)
}

fn deviation(v: &V) -> Data<f64> {
    let d = finite(v)?;
    if d <= 0.0 {
        return Err("expected positive standard deviation".into());
    }
    Ok(d)
}

fn rate(v: &V) -> Data<f64> {
    let r = finite(v)?;
    if r <= 0.0 {
        return Err("expected a positive rate".into());
    }
    Ok(r)
}

fn lambda(v: &V) -> Data<f64> {
    match v {
        // λ = 0 is the point mass at 0: every sample is 0.
        V::Lit(L::Float(x)) if *x >= 0.0 && *x <= POISSON_LIMIT => Ok(*x),
        _ => Err("expected a lambda in [0, 2^52]".into()),
    }
}

/// Half-open integer range as `(low, width)`.
fn span(low: &V, high: &V) -> Data<(i64, u64)> {
    let (low, high) = (low.integer(), high.integer());
    if high <= low {
        return Err("expected low < high".into());
    }
    Ok((low, high.abs_diff(low)))
}

/// Half-open F64 range as `(low, high, width)`.
fn real_span(low: &V, high: &V) -> Data<(f64, f64, f64)> {
    let (low, high) = (finite(low)?, finite(high)?);
    if high <= low {
        return Err("expected low < high".into());
    }
    let width = high - low;
    if !width.is_finite() {
        return Err("expected a finite range width".into());
    }
    Ok((low, high, width))
}

/// Cumulative sums of validated weights.
fn cumulative(v: &V) -> Data<Vec<f64>> {
    let V::Array(xs, _) = v else {
        unreachable!("checked array")
    };
    if xs.is_empty() {
        return Err("expected at least one weight".into());
    }
    if xs.len() > COUNT_LIMIT {
        return Err("expected at most 16777216 weights".into());
    }
    let mut total = 0.0;
    let mut out = Vec::with_capacity(xs.len());
    for i in 0..xs.len() {
        let w = match xs.item(i) {
            V::Lit(L::Float(w)) if w.is_finite() && w >= 0.0 => w,
            _ => return Err("expected finite non-negative weights".into()),
        };
        total += w;
        out.push(total);
    }
    if !(total.is_finite() && total > 0.0) {
        return Err("expected a finite positive weight sum".into());
    }
    Ok(out)
}

impl SplitMix64 {
    #[inline]
    fn integer(&mut self, (low, width): (i64, u64)) -> Data<i64> {
        Ok((low as u64).wrapping_add(self.below(width)?) as i64)
    }

    fn real(&mut self, (low, high, width): (f64, f64, f64)) -> Data<f64> {
        for _ in 0..REJECTIONS {
            let x = low + width * self.unit();
            if x < high {
                return Ok(x);
            }
        }
        Err("random rejection limit exceeded".into())
    }

    // First index whose cumulative weight exceeds u · total.
    #[inline]
    fn weighted(&mut self, cumulative: &[f64]) -> usize {
        let total = cumulative[cumulative.len() - 1];
        let x = self.unit() * total;
        let i = cumulative.partition_point(|&c| c <= x);
        if i < cumulative.len() {
            return i;
        }
        // Rounding put x on the total: take the last positive weight.
        let last = cumulative.partition_point(|&c| c < total);
        last.min(cumulative.len() - 1)
    }
}

fn packed(kind: Kind, words: Vec<u64>) -> V {
    V::Array(Buffer::packed(kind, words), 1)
}

fn floats(n: usize, mut f: impl FnMut() -> Data<f64>) -> Data<V> {
    let mut out = Vec::with_capacity(n);
    for _ in 0..n {
        out.push(f()?.to_bits());
    }
    Ok(packed(Kind::Float, out))
}

fn ints(n: usize, mut f: impl FnMut() -> Data<i64>) -> Data<V> {
    let mut out = Vec::with_capacity(n);
    for _ in 0..n {
        out.push(f()? as u64);
    }
    Ok(packed(Kind::Int, out))
}

fn sample_indices(rng: &mut SplitMix64, n: usize, take: usize) -> Data<V> {
    if take > n {
        return Err("sample exceeds population".into());
    }
    // Partial Fisher–Yates, drawing positions without replacement.
    if n > 256 && take.saturating_mul(16) < n {
        let mut swapped = HashMap::with_capacity(take.saturating_mul(2));
        let mut out = Vec::with_capacity(take);
        for i in 0..take {
            let j = i + rng.below((n - i) as u64)? as usize;
            let vi = swapped.get(&i).copied().unwrap_or(i);
            let picked = if j == i {
                vi
            } else {
                let vj = swapped.get(&j).copied().unwrap_or(j);
                swapped.insert(j, vi);
                vj
            };
            out.push(picked as u64);
        }
        Ok(packed(Kind::Int, out))
    } else {
        let mut pool: Vec<_> = (0..n as u64).collect();
        for i in 0..take {
            let j = i + rng.below((n - i) as u64)? as usize;
            pool.swap(i, j);
        }
        pool.truncate(take);
        Ok(packed(Kind::Int, pool))
    }
}

/// Batch of `count` samples from `rng`; `args` follow the count.
fn fill(rng: &mut SplitMix64, kind: &str, n: usize, args: &[V]) -> Data<V> {
    match kind {
        "uniform" => floats(n, || Ok(rng.unit())),
        "integers" => {
            let (low, width) = span(&args[0], &args[1])?;
            let mut out = Vec::with_capacity(n);
            if width.is_power_of_two() {
                let mask = width - 1;
                for _ in 0..n {
                    out.push((low as u64).wrapping_add(rng.next() & mask));
                }
            } else {
                let threshold = width.wrapping_neg() % width;
                for _ in 0..n {
                    let step = rng.below_with_threshold(width, threshold)?;
                    out.push((low as u64).wrapping_add(step));
                }
            }
            Ok(packed(Kind::Int, out))
        }
        "bernoulli" => {
            let p = probability(&args[0])?;
            let words = (0..n).map(|_| u64::from(rng.unit() < p)).collect();
            Ok(packed(Kind::Bool, words))
        }
        "normal" => {
            let (mean, deviation) = (finite(&args[0])?, deviation(&args[1])?);
            floats(n, || rng.normal(mean, deviation))
        }
        "exponential" => {
            let rate = rate(&args[0])?;
            floats(n, || rng.exponential(rate))
        }
        "poisson" => {
            let lambda = lambda(&args[0])?;
            let params = PoissonParams::new(lambda);
            ints(n, || rng.poisson_with(&params))
        }
        "weighted" => {
            let cumulative = cumulative(&args[0])?;
            ints(n, || Ok(rng.weighted(&cumulative) as i64))
        }
        "sample_indices" => sample_indices(rng, n, count(&args[0])?),
        _ => unreachable!(),
    }
}

/// One sample from `rng`.
fn next(rng: &mut SplitMix64, kind: &str, args: &[V]) -> Data<V> {
    Ok(match kind {
        "u64" => int(rng.next() as i64),
        "f64" => V::Lit(L::Float(rng.unit())),
        "int" => int(rng.integer(span(&args[0], &args[1])?)?),
        "range" => V::Lit(L::Float(rng.real(real_span(&args[0], &args[1])?)?)),
        "bernoulli" => V::Lit(L::Bool(rng.unit() < probability(&args[0])?)),
        "normal" => {
            let (mean, deviation) = (finite(&args[0])?, deviation(&args[1])?);
            V::Lit(L::Float(rng.normal(mean, deviation)?))
        }
        "exponential" => V::Lit(L::Float(rng.exponential(rate(&args[0])?)?)),
        "poisson" => int(rng.poisson(lambda(&args[0])?)?),
        "weighted" => int(rng.weighted(&cumulative(&args[0])?) as i64),
        _ => unreachable!(),
    })
}

fn draw(name: &str, args: &[V]) -> Data<V> {
    let member = name.strip_prefix("Random.").unwrap();
    let mut rng = SplitMix64(args[0].integer() as u64);
    let (value, stateful) = if let Some(kind) = member.strip_prefix("next_") {
        (next(&mut rng, kind, &args[1..])?, true)
    } else if let Some(kind) = member.strip_prefix("fill_") {
        (fill(&mut rng, kind, count(&args[1])?, &args[2..])?, true)
    } else {
        (fill(&mut rng, member, count(&args[1])?, &args[2..])?, false)
    };
    if !stateful {
        return Ok(value);
    }
    V::variant(TUPLE, vec![value, int(rng.0 as i64)], Span::default()).map_err(|d| d.message)
}

pub(crate) fn call(name: &str, args: &[V], span: Span) -> Fallible<V> {
    result(draw(name, args), span)
}

/// fdlibm's `log`, `exp` and `cos` (musl kernels), written with IEEE
/// arithmetic only so every target, including JavaScript, rounds alike.
/// Platform libm implementations may differ in the last bit. Constants keep
/// fdlibm's published digits.
#[allow(clippy::excessive_precision)]
mod fdlibm {
    #[inline]
    fn hi(x: f64) -> u32 {
        (x.to_bits() >> 32) as u32
    }
    #[inline]
    fn with_hi(x: f64, hi: u32) -> f64 {
        f64::from_bits((u64::from(hi) << 32) | (x.to_bits() & 0xffff_ffff))
    }

    const LN2_HI: f64 = 6.93147180369123816490e-01;
    const LN2_LO: f64 = 1.90821492927058770002e-10;

    pub(super) fn ln(mut x: f64) -> f64 {
        const LG: [f64; 7] = [
            6.666666666666735130e-01,
            3.999999999940941908e-01,
            2.857142874366239149e-01,
            2.222219843214978396e-01,
            1.818357216161805012e-01,
            1.531383769920937332e-01,
            1.479819860511658591e-01,
        ];
        let mut hx = hi(x) as i32;
        let mut k: i32 = 0;
        if hx < 0x0010_0000 {
            if x == 0.0 {
                return f64::NEG_INFINITY;
            }
            if hx < 0 {
                return f64::NAN;
            }
            k -= 54;
            x *= 1.80143985094819840000e+16;
            hx = hi(x) as i32;
        }
        if hx >= 0x7ff0_0000 {
            return x + x;
        }
        k += (hx >> 20) - 1023;
        hx &= 0x000f_ffff;
        let i = (hx + 0x95f64) & 0x10_0000;
        x = with_hi(x, (hx | (i ^ 0x3ff0_0000)) as u32);
        k += i >> 20;
        let f = x - 1.0;
        let dk = f64::from(k);
        if (0x000f_ffff & (2 + hx)) < 3 {
            if f == 0.0 {
                return if k == 0 {
                    0.0
                } else {
                    dk * LN2_HI + dk * LN2_LO
                };
            }
            let r = f * f * (0.5 - 0.33333333333333333 * f);
            return if k == 0 {
                f - r
            } else {
                dk * LN2_HI - ((r - dk * LN2_LO) - f)
            };
        }
        let s = f / (2.0 + f);
        let z = s * s;
        let w = z * z;
        let t1 = w * (LG[1] + w * (LG[3] + w * LG[5]));
        let t2 = z * (LG[0] + w * (LG[2] + w * (LG[4] + w * LG[6])));
        let r = t2 + t1;
        if ((hx - 0x6147a) | (0x6b851 - hx)) > 0 {
            let hfsq = 0.5 * f * f;
            if k == 0 {
                f - (hfsq - s * (hfsq + r))
            } else {
                dk * LN2_HI - ((hfsq - (s * (hfsq + r) + dk * LN2_LO)) - f)
            }
        } else if k == 0 {
            f - s * (f - r)
        } else {
            dk * LN2_HI - ((s * (f - r) - dk * LN2_LO) - f)
        }
    }

    pub(super) fn exp(mut x: f64) -> f64 {
        const P: [f64; 5] = [
            1.66666666666666019037e-01,
            -2.77777777770155933842e-03,
            6.61375632143793436117e-05,
            -1.65339022054652515390e-06,
            4.13813679705723846039e-08,
        ];
        const TWOM1000: f64 = 9.33263618503218878990e-302;
        let full = hi(x);
        let negative = full >> 31 != 0;
        let hx = full & 0x7fff_ffff;
        if hx >= 0x4086_2e42 {
            if x.is_nan() {
                return x + x;
            }
            if x == f64::INFINITY {
                return x;
            }
            if x == f64::NEG_INFINITY {
                return 0.0;
            }
            if x > 7.09782712893383973096e+02 {
                return f64::INFINITY;
            }
            if x < -7.45133219101941108420e+02 {
                return 0.0;
            }
        }
        let (mut hi_part, mut lo_part, mut k) = (0.0, 0.0, 0i32);
        if hx > 0x3fd6_2e42 {
            if hx < 0x3ff0_a2b2 {
                (hi_part, lo_part, k) = if negative {
                    (x + LN2_HI, -LN2_LO, -1)
                } else {
                    (x - LN2_HI, LN2_LO, 1)
                };
            } else {
                let half = if negative { -0.5 } else { 0.5 };
                k = (std::f64::consts::LOG2_E * x + half) as i32;
                let t = f64::from(k);
                hi_part = x - t * LN2_HI;
                lo_part = t * LN2_LO;
            }
            x = hi_part - lo_part;
        } else if hx < 0x3e30_0000 {
            return 1.0 + x;
        }
        let t = x * x;
        let c = x - t * (P[0] + t * (P[1] + t * (P[2] + t * (P[3] + t * P[4]))));
        if k == 0 {
            return 1.0 - ((x * c) / (c - 2.0) - x);
        }
        let y = 1.0 - ((lo_part - (x * c) / (2.0 - c)) - hi_part);
        if k >= -1021 {
            with_hi(y, hi(y).wrapping_add((k << 20) as u32))
        } else {
            with_hi(y, hi(y).wrapping_add(((k + 1000) << 20) as u32)) * TWOM1000
        }
    }

    fn kernel_cos(x: f64, y: f64) -> f64 {
        const C: [f64; 6] = [
            4.16666666666666019037e-02,
            -1.38888888888741095749e-03,
            2.48015872894767294178e-05,
            -2.75573143513906633035e-07,
            2.08757232129817482790e-09,
            -1.13596475577881948265e-11,
        ];
        let z = x * x;
        let w = z * z;
        let r = z * (C[0] + z * (C[1] + z * C[2])) + w * w * (C[3] + z * (C[4] + z * C[5]));
        let hz = 0.5 * z;
        let w = 1.0 - hz;
        w + (((1.0 - w) - hz) + (z * r - x * y))
    }

    fn kernel_sin(x: f64, y: f64) -> f64 {
        const S: [f64; 6] = [
            -1.66666666666666324348e-01,
            8.33333333332248946124e-03,
            -1.98412698298579493134e-04,
            2.75573137070700676789e-06,
            -2.50507602534068634195e-08,
            1.58969099521155010221e-10,
        ];
        let z = x * x;
        let w = z * z;
        let r = S[1] + z * (S[2] + z * S[3]) + z * w * (S[4] + z * S[5]);
        let v = z * x;
        x - ((z * (0.5 * y - v * r) - y) - v * S[0])
    }

    /// Cosine for finite |x| < 2^20·π/2 (Cody–Waite reduction by π/2).
    pub(super) fn cos(x: f64) -> f64 {
        let ix = hi(x) & 0x7fff_ffff;
        if ix <= 0x3fe9_21fb {
            return kernel_cos(x, 0.0);
        }
        const TOINT: f64 = 6755399441055744.0;
        let fnum = x * std::f64::consts::FRAC_2_PI + TOINT - TOINT;
        let n = fnum as i32;
        let mut r = x - fnum * 1.57079632673412561417e+00;
        let mut w = fnum * 6.07710050650619224932e-11;
        let mut y0 = r - w;
        let ex = (ix >> 20) as i32;
        if ex - ((y0.to_bits() >> 52) & 0x7ff) as i32 > 16 {
            let t = r;
            w = fnum * 6.07710050630396597660e-11;
            r = t - w;
            w = fnum * 2.02226624879595063154e-21 - ((t - r) - w);
            y0 = r - w;
            if ex - ((y0.to_bits() >> 52) & 0x7ff) as i32 > 49 {
                let t = r;
                w = fnum * 2.02226624871116645580e-21;
                r = t - w;
                w = fnum * 8.47842766036889956997e-32 - ((t - r) - w);
                y0 = r - w;
            }
        }
        let y1 = (r - y0) - w;
        match n & 3 {
            0 => kernel_cos(y0, y1),
            1 => -kernel_sin(y0, y1),
            2 => -kernel_cos(y0, y1),
            _ => kernel_sin(y0, y1),
        }
    }

    #[cfg(test)]
    mod tests {
        fn close(a: f64, b: f64) -> bool {
            a == b || (a.to_bits() as i64 - b.to_bits() as i64).abs() <= 1
        }
        #[test]
        fn within_one_ulp_of_the_platform() {
            let mut rng = super::super::SplitMix64(7);
            for _ in 0..200_000 {
                let u = rng.unit();
                for x in [u, 1.0 - u, u * 1e-300, u * 1e300, u * 30.0 + 1.0] {
                    assert!(close(super::ln(x), x.ln()), "ln({x})");
                }
                for x in [-u * 30.0, u * 700.0 - 350.0, u * 1e-9, -u] {
                    assert!(close(super::exp(x), x.exp()), "exp({x})");
                }
                let x = std::f64::consts::TAU * u;
                assert!((super::cos(x) - x.cos()).abs() <= 2.3e-16, "cos({x})");
            }
            assert_eq!(super::ln(1.0), 0.0);
            assert_eq!(super::exp(0.0), 1.0);
            assert_eq!(super::cos(0.0), 1.0);
        }
    }
}
