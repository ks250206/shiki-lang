//! Emit closed Lean source for both arithmetic certificates and the original
//! query. Identifiers are generated numbers. No Shiki name or certificate
//! string is ever interpolated into executable Lean code.
use super::linear::{Branch, VARIABLES};
use std::fmt::Write;

pub const HEADER: &str = include_str!("../../../../../formal/Shiki/Linear.lean");

#[derive(Default)]
pub struct Goal {
    pub inputs: Vec<usize>,
    pub bindings: String,
    pub assertions: Vec<String>,
}

impl Goal {
    pub fn emit(&self, out: &mut String, index: usize, witness: Option<&[i64]>) {
        let name = if witness.is_some() {
            "admissible"
        } else {
            "noViolation"
        };
        write!(out, "\ntheorem {name}{index}").unwrap();
        if witness.is_some() {
            out.push_str(" :");
            if !self.inputs.is_empty() {
                out.push_str(" ∃");
            }
        }
        for i in &self.inputs {
            write!(out, " (u{i} : Int)").unwrap();
        }
        if witness.is_none() {
            out.push_str(" :");
        } else if !self.inputs.is_empty() {
            out.push(',');
        }
        out.push('\n');
        out.push_str(&self.bindings);
        let claim = self.assertions.join(" ∧ ");
        if let Some(point) = witness {
            writeln!(out, "    {claim} := by").unwrap();
            if !self.inputs.is_empty() {
                out.push_str("  refine ⟨");
                for &i in &self.inputs {
                    write!(out, "{}, ", point[i]).unwrap();
                }
                out.push_str("?_⟩\n");
            }
            out.push_str("  decide\n");
        } else {
            writeln!(out, "    ¬ ({claim}) := by").unwrap();
            out.push_str("  try simp\n  repeat' split\n  all_goals first | decide | omega | (simp_all <;> omega)\n");
        }
    }
}

pub fn branches(out: &mut String, index: usize, branches: &[Branch], proof: &[Vec<u64>]) {
    for (k, (branch, weights)) in branches.iter().zip(proof).enumerate() {
        let used = branch
            .iter()
            .zip(weights)
            .enumerate()
            .filter(|(_, (_, n))| **n != 0)
            .collect::<Vec<_>>();
        write!(out, "\ntheorem refute{index}_{k}").unwrap();
        for j in 0..VARIABLES {
            if used.iter().any(|(_, (r, _))| r.coefficients[j] != 0) {
                write!(out, " (x{j} : Int)").unwrap();
            }
        }
        for (i, (row, _)) in &used {
            write!(out, "\n    (h{i} : ({} : Int)", row.constant).unwrap();
            for (j, a) in row.coefficients.iter().enumerate() {
                if *a != 0 {
                    write!(out, " + ({a} : Int) * x{j}").unwrap();
                }
            }
            out.push_str(" ≤ 0)");
        }
        out.push_str(" : False := by\n  have total := ");
        for (i, (_, n)) in &used {
            write!(out, "(Shiki.Linear.combine {n} h{i} ").unwrap();
        }
        out.push_str("(Int.le_refl 0)");
        out.push_str(&")".repeat(used.len()));
        out.push_str("\n  clear");
        for (i, _) in &used {
            write!(out, " h{i}").unwrap();
        }
        out.push_str("\n  omega\n");
    }
}
