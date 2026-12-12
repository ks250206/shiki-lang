//! Deterministic simulation only. OS entropy goes through the host policy.
use super::{Data, int, result};
use crate::value::Value as V;
use shiki_syntax::{Fallible, Literal as L, Span};
use std::collections::HashMap;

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
        for _ in 0..128 {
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
}

fn count(v: &V) -> Data<usize> {
    match v.integer() {
        n @ 0..=65_536 => Ok(n as usize),
        _ => Err("expected a count in 0..65536".into()),
    }
}

fn finite(v: &V) -> Data<f64> {
    match v {
        V::Lit(L::Float(x)) if x.is_finite() => Ok(*x),
        _ => Err("expected a finite F64".into()),
    }
}

fn draw(name: &str, args: &[V]) -> Data<V> {
    let mut rng = SplitMix64(args[0].integer() as u64);
    let n = count(&args[1])?;
    let values = match name {
        "Random.uniform" => (0..n).map(|_| V::Lit(L::Float(rng.unit()))).collect(),
        "Random.integers" => {
            let (low, high) = (args[2].integer(), args[3].integer());
            if high <= low {
                return Err("expected low < high".into());
            }
            let width = high.abs_diff(low);
            let mut out = Vec::with_capacity(n);
            if width.is_power_of_two() {
                let mask = width - 1;
                for _ in 0..n {
                    out.push(int((low as u64).wrapping_add(rng.next() & mask) as i64));
                }
            } else {
                let threshold = width.wrapping_neg() % width;
                for _ in 0..n {
                    let step = rng.below_with_threshold(width, threshold)?;
                    out.push(int((low as u64).wrapping_add(step) as i64));
                }
            }
            out
        }
        "Random.bernoulli" => {
            let p = finite(&args[2])?;
            if !(0.0..=1.0).contains(&p) {
                return Err("expected a probability in [0, 1]".into());
            }
            (0..n).map(|_| V::Lit(L::Bool(rng.unit() < p))).collect()
        }
        "Random.normal" => {
            let (mean, deviation) = (finite(&args[2])?, finite(&args[3])?);
            if deviation <= 0.0 {
                return Err("expected positive standard deviation".into());
            }
            let mut out = Vec::with_capacity(n);
            for _ in 0..n {
                // Box–Muller with a strictly positive argument to log.
                let radius = (-2.0 * (1.0 - rng.unit()).ln()).sqrt();
                let x = mean + deviation * radius * (std::f64::consts::TAU * rng.unit()).cos();
                if x.is_finite() {
                    out.push(V::Lit(L::Float(x)));
                } else {
                    return Err("non-finite normal sample".into());
                }
            }
            out
        }
        "Random.sample_indices" => {
            let take = count(&args[2])?;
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
                    out.push(int(picked as i64));
                }
                out
            } else {
                let mut pool: Vec<_> = (0..n).collect();
                for i in 0..take {
                    let j = i + rng.below((n - i) as u64)? as usize;
                    pool.swap(i, j);
                }
                pool[..take].iter().map(|&i| int(i as i64)).collect()
            }
        }
        _ => unreachable!(),
    };
    V::array(values, Span::default()).map_err(|d| d.message)
}

pub(crate) fn call(name: &str, args: &[V], span: Span) -> Fallible<V> {
    result(draw(name, args), span)
}
