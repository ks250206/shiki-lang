//! For proof terms, fold *closed* finite binary64 operations. Each step
//! records a claim about exact integer units for independent Lean checking.
//! The solver path always receives the original floating-point operations.
use super::*;

pub(super) fn literal(x: f64) -> String {
    format!("((_ to_fp 11 53) #x{:016x})", x.to_bits())
}

// Only the exact literal forms produced by this translator can be folded.
// A symbolic SSA variable falls through to normal SMT generation.
fn number(term: &str) -> Option<f64> {
    let raw = term
        .strip_prefix("((_ to_fp 11 53) #x")?
        .strip_suffix(')')?;
    let x = f64::from_bits(u64::from_str_radix(raw, 16).ok()?);
    x.is_finite().then_some(x)
}

pub(super) fn signed(term: &str) -> Option<i64> {
    if let Some(n) = term.strip_prefix("(- ").and_then(|t| t.strip_suffix(')')) {
        return format!("-{n}").parse().ok();
    }
    term.parse().ok()
}

impl Vc<'_> {
    fn fact(&mut self, claim: String) {
        self.query.ground.push(claim);
    }

    pub(super) fn ground_unary(&mut self, op: &str, a: &str, args: &[Expr]) -> Option<String> {
        let (index, mode) = match args {
            [] => (0, Rounding::Rne),
            [
                Expr {
                    kind: ExprKind::Lit(Literal::String(value)),
                    ..
                },
            ] => {
                let (i, (_, mode)) = Rounding::MODES
                    .into_iter()
                    .enumerate()
                    .find(|(_, (name, _))| *name == value)?;
                (i, mode)
            }
            _ => return None,
        };
        if matches!(op, "to_f64" | "to_f64_round") {
            let n = signed(a)?;
            let y = mode.to_f64(n);
            self.fact(format!("toFloat ({n}) {index} {} = true", y.to_bits()));
            return Some(literal(y));
        }
        let x = number(a)?;
        let bits = x.to_bits();
        Some(match op {
            "to_int_round" => {
                let n = mode.to_int(x, Span::default()).ok()?;
                self.fact(format!("toInt {bits} {index} ({n}) = true"));
                integer(n)
            }
            "abs" => {
                self.fact(format!("{bits} % (2 ^ 63) = ({} : Nat)", x.abs().to_bits()));
                literal(x.abs())
            }
            "-" => {
                self.fact(format!(
                    "({bits} + 2 ^ 63) % (2 ^ 64) = ({} : Nat)",
                    (-x).to_bits()
                ));
                literal(-x)
            }
            "sqrt" if x >= 0.0 => {
                let root = x.sqrt();
                self.fact(format!("root {bits} {} = true", root.to_bits()));
                literal(root)
            }
            "is_finite" => {
                self.fact(format!("finite {bits} = true"));
                "true".into()
            }
            _ => return None,
        })
    }

    pub(super) fn ground_binary(&mut self, op: &str, a: &str, b: &str) -> Option<String> {
        let (x, y) = (number(a)?, number(b)?);
        let (i, j) = (x.to_bits(), y.to_bits());
        if op == "%" && y != 0.0 {
            let r = x % y;
            if self.strict && r.is_subnormal() {
                return None;
            }
            self.fact(format!("remainder {i} {j} {} = true", r.to_bits()));
            return Some(literal(r));
        }
        let (value, relation) = match op {
            "==" => (x == y, "="),
            "!=" => (x != y, "≠"),
            "<" => (x < y, "<"),
            "<=" => (x <= y, "≤"),
            ">" => (x > y, ">"),
            ">=" => (x >= y, "≥"),
            _ => return None,
        };
        let test = format!("(units {i} {relation} units {j})");
        self.fact(if value { test } else { format!("¬ {test}") });
        Some(value.to_string())
    }
}
