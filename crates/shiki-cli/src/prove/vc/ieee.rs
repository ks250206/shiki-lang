//! Binary64 operations whose machine semantics differ from real arithmetic.
use super::*;

impl Vc<'_> {
    // SMT fp.rem uses the nearest integer quotient. Shiki truncates it.
    // A nonzero remainder of opposite sign is off by exactly one divisor.
    pub(super) fn remainder(&mut self, a: &str, b: &str) -> String {
        let r = self.define(format!("(fp.rem {a} {b})"), Sort::F64);
        let adjust = format!(
            "(and (not (fp.isZero {r})) (distinct (fp.isNegative {a}) (fp.isNegative {r})))"
        );
        let step = format!("(ite (fp.isNegative {a}) (fp.neg (fp.abs {b})) (fp.abs {b}))");
        self.define(
            format!("(ite {adjust} (fp.add RNE {r} {step}) {r})"),
            Sort::F64,
        )
    }

    fn rounding(&mut self, arg: &Expr) -> Result<String> {
        let value = self.expr(arg)?;
        let mut choices = vec![];
        let mut mode = String::from("RNE");
        for (name, _) in Rounding::MODES {
            let test = format!("(= {value} {})", text::literal(name)?);
            mode = format!("(ite {test} {name} {mode})");
            choices.push(test);
        }
        self.require(
            format!("(or {})", choices.join(" ")),
            arg.span,
            "invalid rounding mode",
        );
        Ok(mode)
    }

    pub(super) fn numeric_method(
        &mut self,
        base: &Expr,
        op: &str,
        args: &[Expr],
        site: Span,
    ) -> Result<String> {
        let a = self.expr(base)?;
        if self.terms
            && let Some(value) = self.ground_unary(op, &a, args)
        {
            return Ok(value);
        }
        match (self.checked.type_at(base.span), op, args) {
            (Some(Ty::F64), "is_finite", []) => Ok(self.define(finite(&a), Sort::Bool)),
            (Some(Ty::F64), "abs" | "sqrt", []) => {
                let expr = if op == "sqrt" {
                    format!("(fp.sqrt RNE {a})")
                } else {
                    format!("(fp.abs {a})")
                };
                let result = self.define(expr, Sort::F64);
                if self.strict {
                    self.require(finite(&a), site, "non-finite floating value");
                    if op == "sqrt" {
                        self.require(
                            format!("(fp.geq {a} (_ +zero 11 53))"),
                            site,
                            "negative square root",
                        );
                    }
                    self.require(finite(&result), site, "non-finite floating value");
                }
                Ok(result)
            }
            (Some(Ty::Int), "to_f64", []) | (Some(Ty::Int), "to_f64_round", [_]) => {
                let mode = if args.is_empty() {
                    "RNE".into()
                } else {
                    self.rounding(&args[0])?
                };
                Ok(self.define(
                    format!("((_ to_fp 11 53) {mode} ((_ int2bv 64) {a}))"),
                    Sort::F64,
                ))
            }
            (Some(Ty::F64), "to_int_round", [arg]) => {
                let mode = self.rounding(arg)?;
                let rounded = self.define(format!("(fp.roundToIntegral {mode} {a})"), Sort::F64);
                // Guard the partial SMT conversion before exposing its value.
                // The bit patterns denote -2^63 (included) and +2^63 (excluded).
                self.require(format!("(and (fp.geq {rounded} ((_ to_fp 11 53) #xc3e0000000000000)) (fp.lt {rounded} ((_ to_fp 11 53) #x43e0000000000000)))"), site, "floating conversion out of range");
                let unsigned = self.define(
                    format!("(bv2int ((_ fp.to_sbv 64) RTZ {rounded}))"),
                    Sort::Int,
                );
                Ok(self.define(format!("(ite (>= {unsigned} 9223372036854775808) (- {unsigned} 18446744073709551616) {unsigned})"), Sort::Int))
            }
            _ => Err("unsupported numeric method"),
        }
    }
}
