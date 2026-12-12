//! Untrusted proof producer. Bounded Fourier–Motzkin elimination is incomplete
//! for integer arithmetic. Its output always goes through the kernel.
use super::{
    Result,
    linear::{Branch, OVERFLOW, Row, satisfies},
};
use std::collections::HashSet;

struct Derived {
    row: Row,
    weights: Vec<u64>,
}

impl Derived {
    fn combine(&self, a: i128, other: &Self, b: i128) -> Result<Self> {
        let row = Row::default().add(a, &self.row)?.add(b, &other.row)?;
        let a = u64::try_from(a).map_err(|_| OVERFLOW)?;
        let b = u64::try_from(b).map_err(|_| OVERFLOW)?;
        let weights = self
            .weights
            .iter()
            .zip(&other.weights)
            .map(|(x, y)| x.checked_mul(a)?.checked_add(y.checked_mul(b)?))
            .collect::<Option<Vec<_>>>()
            .ok_or(OVERFLOW)?;
        Ok(Self { row, weights })
    }
}

enum Outcome {
    Contradiction(Vec<u64>),
    Point(Vec<i64>),
}

fn eliminate(branch: &Branch, vars: usize, budget: &mut usize) -> Result<Outcome> {
    let mut rows = branch
        .iter()
        .enumerate()
        .map(|(i, &row)| {
            let mut weights = vec![0; branch.len()];
            weights[i] = 1;
            Derived { row, weights }
        })
        .collect::<Vec<_>>();
    let mut stages = vec![];
    for i in 0..=vars {
        if let Some(r) = rows.iter().find(|r| r.row.scalar() && r.row.constant > 0) {
            return Ok(Outcome::Contradiction(r.weights.clone()));
        }
        if i == vars {
            break;
        }
        rows.retain(|d| !d.row.scalar());
        let (bounds, mut rest): (Vec<_>, Vec<_>) =
            rows.into_iter().partition(|d| d.row.coefficients[i] != 0);
        let mut seen = HashSet::new();
        for lo in bounds.iter().filter(|d| d.row.coefficients[i] < 0) {
            for hi in bounds.iter().filter(|d| d.row.coefficients[i] > 0) {
                *budget = budget.checked_sub(1).ok_or("linear elimination limit")?;
                let step = lo.combine(
                    hi.row.coefficients[i],
                    hi,
                    lo.row.coefficients[i].checked_neg().ok_or(OVERFLOW)?,
                )?;
                if step.row.scalar() && step.row.constant > 0 {
                    return Ok(Outcome::Contradiction(step.weights));
                }
                if seen.insert(step.row) {
                    rest.push(step);
                }
            }
        }
        stages.push(bounds.into_iter().map(|d| d.row).collect::<Vec<_>>());
        rows = rest;
    }
    // Reconstruct an integer point, if possible, by back-substitution.
    let mut point = vec![0; vars];
    for (i, bounds) in stages.iter().enumerate().rev() {
        let (mut lo, mut hi) = (i128::from(i64::MIN), i128::from(i64::MAX));
        for row in bounds {
            let a = row.coefficients[i];
            let b = row.at(&point)?.checked_neg().ok_or(OVERFLOW)?;
            // a*x <= b. Euclidean quotient rounds up for negative a.
            let q = b.checked_div_euclid(a).ok_or(OVERFLOW)?;
            if a < 0 {
                lo = lo.max(q);
            } else {
                hi = hi.min(q);
            }
        }
        if lo > hi {
            return Err("no integral witness found");
        }
        point[i] = 0_i128.clamp(lo, hi) as i64;
    }
    Ok(Outcome::Point(point))
}

pub fn prove(branches: &[Branch], vars: usize) -> Result<Vec<Vec<u64>>> {
    let mut budget = 8192;
    branches
        .iter()
        .map(|b| match eliminate(b, vars, &mut budget)? {
            Outcome::Contradiction(weights) => Ok(weights),
            Outcome::Point(_) => Err("could not refute a violation branch"),
        })
        .collect()
}

pub fn witness(branches: &[Branch], vars: usize) -> Result<Vec<i64>> {
    let mut budget = 8192;
    for b in branches {
        if let Ok(Outcome::Point(p)) = eliminate(b, vars, &mut budget)
            && satisfies(b, &p)?
        {
            return Ok(p);
        }
    }
    Err("could not establish a legal input")
}
