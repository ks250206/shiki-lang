//! Deterministic simulation only. OS entropy goes through the host policy.
use super::{Data, int, result};
use crate::value::Value as V;
use shiki_syntax::{Fallible, Literal as L, Span};

// Vigna's SplitMix64 reference stream. Specify each operation explicitly so
// reproducing a run does not depend on the version of a platform RNG.
struct SplitMix64(u64);

impl SplitMix64 {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e3779b97f4a7c15);
        let mut x = self.0;
        x = (x ^ (x >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        x = (x ^ (x >> 27)).wrapping_mul(0x94d049bb133111eb);
        x ^ (x >> 31)
    }

    fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / 9007199254740992.0
    }

    // Discard the incomplete block before taking the remainder to avoid bias.
    fn below(&mut self, bound: u64) -> Data<u64> {
        let threshold = bound.wrapping_neg() % bound;
        for _ in 0..128 {
            let x = self.next();
            if x >= threshold {
                return Ok(x % bound);
            }
        }
        Err("random rejection limit exceeded".into())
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
            (0..n)
                .map(|_| Ok(int((low as u64).wrapping_add(rng.below(width)?) as i64)))
                .collect::<Data<_>>()?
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
            (0..n)
                .map(|_| {
                    // Box–Muller with a strictly positive argument to log.
                    let radius = (-2.0 * (1.0 - rng.unit()).ln()).sqrt();
                    let x = mean + deviation * radius * (std::f64::consts::TAU * rng.unit()).cos();
                    if x.is_finite() {
                        Ok(V::Lit(L::Float(x)))
                    } else {
                        Err("non-finite normal sample".into())
                    }
                })
                .collect::<Data<_>>()?
        }
        "Random.sample_indices" => {
            let take = count(&args[2])?;
            if take > n {
                return Err("sample exceeds population".into());
            }
            let mut pool: Vec<_> = (0..n).collect();
            // Partial Fisher–Yates, drawing positions without replacement.
            for i in 0..take {
                let j = i + rng.below((n - i) as u64)? as usize;
                pool.swap(i, j);
            }
            pool[..take].iter().map(|&i| int(i as i64)).collect()
        }
        _ => unreachable!(),
    };
    V::array(values, Span::default()).map_err(|d| d.message)
}

pub(crate) fn call(name: &str, args: &[V], span: Span) -> Fallible<V> {
    result(draw(name, args), span)
}
