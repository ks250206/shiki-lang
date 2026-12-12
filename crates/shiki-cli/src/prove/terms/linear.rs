//! The arithmetic kernel. Each row r represents r(x) <= 0 over mathematical
//! integers. A nonnegative combination of true rows cannot be a positive
//! constant. Neither elimination nor a solver response is part of this check.
use super::Result;

pub const VARIABLES: usize = 16;
pub const OVERFLOW: &str = "proof term arithmetic overflow";
pub type Branch = Vec<Row>;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub struct Row {
    pub coefficients: [i128; VARIABLES],
    pub constant: i128,
}

impl Row {
    pub fn number(constant: i128) -> Self {
        Self {
            constant,
            ..Self::default()
        }
    }

    pub fn scalar(&self) -> bool {
        self.coefficients == [0; VARIABLES]
    }

    // Return self + k * rhs. Overflow in any intermediate is a rejection.
    pub fn add(mut self, k: i128, rhs: &Self) -> Result<Self> {
        let add = |a: i128, b: i128| a.checked_add(k.checked_mul(b)?);
        self.constant = add(self.constant, rhs.constant).ok_or(OVERFLOW)?;
        for (a, b) in self.coefficients.iter_mut().zip(rhs.coefficients) {
            *a = add(*a, b).ok_or(OVERFLOW)?;
        }
        Ok(self)
    }

    pub fn at(&self, point: &[i64]) -> Result<i128> {
        self.coefficients
            .iter()
            .zip(point)
            .try_fold(self.constant, |s, (a, x)| {
                s.checked_add(a.checked_mul(i128::from(*x)).ok_or(OVERFLOW)?)
                    .ok_or(OVERFLOW)
            })
    }
}

pub fn refute(branches: &[Branch], proof: &[Vec<u64>]) -> Result<()> {
    if branches.is_empty() || branches.len() != proof.len() {
        return Err("expected one refutation per branch");
    }
    for (branch, weights) in branches.iter().zip(proof) {
        if branch.len() != weights.len() {
            return Err("expected one multiplier per inequality");
        }
        let mut sum = Row::default();
        for (r, &n) in branch.iter().zip(weights) {
            sum = sum.add(i128::from(n), r)?;
        }
        if !sum.scalar() || sum.constant <= 0 {
            return Err("invalid linear refutation");
        }
    }
    Ok(())
}

pub fn satisfies(branch: &Branch, point: &[i64]) -> Result<bool> {
    for r in branch {
        if r.at(point)? > 0 {
            return Ok(false);
        }
    }
    Ok(true)
}
