//! Fixed-width integers and bitwise operators (ADR 0092). `U8 .. U128`,
//! `I8 .. I128` are SMT bitvectors of their width: every bit pattern is a
//! value, and `+ - * / %` and unary `-` must not leave the range (SHK-R001)
//! or divide by zero (SHK-R002), exactly like the checked operations of the
//! runtime. `Int` stays a mathematical integer with 64-bit bounds; its
//! bitwise operators go through a 64-bit two's-complement bitvector that is
//! tied to the integer on the current path. Shifts trap unless the count is
//! in `0 .. width`; the bits shifted out are discarded, and `>>` is
//! arithmetic for signed types and logical for unsigned ones.
use super::*;

/// The number of bits and the signedness of a fixed width.
pub(super) fn layout(w: Width) -> (u32, bool) {
    match w {
        Width::I8 => (8, true),
        Width::I16 => (16, true),
        Width::I32 => (32, true),
        Width::I128 => (128, true),
        Width::U8 => (8, false),
        Width::U16 => (16, false),
        Width::U32 => (32, false),
        Width::U64 => (64, false),
        Width::U128 => (128, false),
    }
}

/// The bitvector of `n` bits whose two's-complement value is `value`.
fn literal(value: i128, bits: u32) -> String {
    let pattern = if bits == 128 {
        value as u128
    } else {
        (value as u128) & ((1u128 << bits) - 1)
    };
    format!("(_ bv{pattern} {bits})")
}

/// The bitvector literal of a fixed-width constant.
pub(super) fn fixed_literal(value: &Fixed) -> Result<String> {
    let (bits, _) = layout(value.width());
    let text = value.to_string();
    let value = match text.parse::<i128>() {
        Ok(v) => v,
        // Only U128 values above i128::MAX: the same bits.
        Err(_) => text
            .parse::<u128>()
            .map_err(|_| "invalid fixed-width literal")? as i128,
    };
    Ok(literal(value, bits))
}

/// The integer of a 64-bit two's-complement bitvector.
fn signed_value(bv: &str) -> String {
    format!(
        "(let ((bv.u (bv2int {bv}))) (ite (>= bv.u 9223372036854775808) (- bv.u 18446744073709551616) bv.u))"
    )
}

const INT_BITWISE_IN_SPECS: &str =
    "bitwise operations on Int inside quantifiers and ghost functions are unsupported";
const FIXED_ARITHMETIC_IN_SPECS: &str =
    "fixed-width arithmetic inside quantifiers and ghost functions is unsupported";

impl Vc<'_> {
    /// The width of a fixed-width expression, if it has one.
    pub(super) fn fixed(&self, span: Span) -> Option<Width> {
        match self.checked.type_at(span) {
            Some(Ty::Fixed(w)) => Some(*w),
            _ => None,
        }
    }

    /// `U8.MAX`, `I32.MIN` and the other fixed-width limits.
    pub(super) fn fixed_limit(&self, name: &str) -> Option<String> {
        let (ty, limit) = name.split_once('.')?;
        let value = Width::named(ty)?.limit(limit)?;
        fixed_literal(&value).ok()
    }

    /// An integer literal checked as a fixed-width value.
    pub(super) fn fixed_int(&self, value: i64, w: Width) -> Result<String> {
        if self.terms {
            return Err("fixed-width integers are unsupported in proof terms");
        }
        let value = w
            .from_int(value)
            .ok_or("fixed-width literal out of range")?;
        fixed_literal(&value)
    }

    /// A binary operator on two values of one fixed width.
    pub(super) fn fixed_binary(
        &mut self,
        op: &str,
        a: &str,
        b: &str,
        w: Width,
        span: Span,
    ) -> Result<String> {
        if self.terms {
            return Err("fixed-width integers are unsupported in proof terms");
        }
        let (bits, signed) = layout(w);
        let sort = Sort::Bits(w);
        let s = |signed_op: &'static str, unsigned_op: &'static str| {
            if signed { signed_op } else { unsigned_op }
        };
        let compare = |op: &str| -> Option<&'static str> {
            Some(match op {
                "<" => s("bvslt", "bvult"),
                "<=" => s("bvsle", "bvule"),
                ">" => s("bvsgt", "bvugt"),
                ">=" => s("bvsge", "bvuge"),
                _ => return None,
            })
        };
        if let Some(f) = compare(op) {
            return Ok(self.define(format!("({f} {a} {b})"), Sort::Bool));
        }
        let value = match op {
            "==" => return Ok(self.define(format!("(= {a} {b})"), Sort::Bool)),
            "!=" => return Ok(self.define(format!("(distinct {a} {b})"), Sort::Bool)),
            "&" => format!("(bvand {a} {b})"),
            "|" => format!("(bvor {a} {b})"),
            "^" => format!("(bvxor {a} {b})"),
            "<<" | ">>" => {
                // checked_shl / checked_shr: the count is a value of the same
                // type and must lie in 0 .. bits.
                let width = literal(bits.into(), bits);
                let range = if signed {
                    format!("(and (bvsge {b} {}) (bvslt {b} {width}))", literal(0, bits))
                } else {
                    format!("(bvult {b} {width})")
                };
                self.require(range, span, "shift amount");
                let f = match op {
                    "<<" => "bvshl",
                    _ => s("bvashr", "bvlshr"),
                };
                format!("({f} {a} {b})")
            }
            "+" | "-" | "*" | "/" | "%" => {
                if self.mathematical() {
                    return Err(FIXED_ARITHMETIC_IN_SPECS);
                }
                if matches!(op, "/" | "%") {
                    self.require(
                        format!("(distinct {b} {})", literal(0, bits)),
                        span,
                        "zero divisor",
                    );
                }
                // The exact result in a wider vector must survive truncation
                // to the width: then the checked operation returns it. For
                // `%` the quotient decides (Rust: MIN % -1 overflows).
                let extra = if op == "*" { bits } else { 1 };
                let ext =
                    |x: &str| format!("((_ {} {extra}) {x})", s("sign_extend", "zero_extend"));
                let wide_op = match op {
                    "+" => "bvadd",
                    "-" => "bvsub",
                    "*" => "bvmul",
                    _ => s("bvsdiv", "bvudiv"),
                };
                let wide = self.define_raw(
                    format!("({wide_op} {} {})", ext(a), ext(b)),
                    &format!("(_ BitVec {})", bits + extra),
                );
                let fits = format!(
                    "(= {wide} {})",
                    ext(&format!("((_ extract {} 0) {wide})", bits - 1))
                );
                self.require(fits, span, "overflow");
                match op {
                    "+" => format!("(bvadd {a} {b})"),
                    "-" => format!("(bvsub {a} {b})"),
                    "*" => format!("(bvmul {a} {b})"),
                    "/" => format!("({} {a} {b})", s("bvsdiv", "bvudiv")),
                    _ => format!("({} {a} {b})", s("bvsrem", "bvurem")),
                }
            }
            _ => return Err("unsupported fixed-width operation"),
        };
        Ok(self.define(value, sort))
    }

    /// Unary `-` (checked_neg) and `~` on a fixed-width value.
    pub(super) fn fixed_unary(
        &mut self,
        op: &str,
        a: &str,
        w: Width,
        span: Span,
    ) -> Result<String> {
        if self.terms {
            return Err("fixed-width integers are unsupported in proof terms");
        }
        let (bits, signed) = layout(w);
        match op {
            "~" => Ok(self.define(format!("(bvnot {a})"), Sort::Bits(w))),
            "-" => {
                if self.mathematical() {
                    return Err(FIXED_ARITHMETIC_IN_SPECS);
                }
                // Only 0 negates in an unsigned type; only MIN overflows in a
                // signed one.
                let fits = if signed {
                    format!(
                        "(distinct {a} {})",
                        literal(i128::MIN >> (128 - bits), bits)
                    )
                } else {
                    format!("(= {a} {})", literal(0, bits))
                };
                self.require(fits, span, "overflow");
                Ok(self.define(format!("(bvneg {a})"), Sort::Bits(w)))
            }
            _ => Err("unsupported fixed-width operation"),
        }
    }

    // A term of an arbitrary SMT sort: inline where definitions are not
    // allowed, otherwise a named definition.
    fn define_raw(&mut self, expr: String, sort: &str) -> String {
        if self.inline() {
            return expr;
        }
        let term = format!("v{}", self.id);
        self.id += 1;
        writeln!(self.query.smt, "(define-fun {term} () {sort} {expr})").unwrap();
        term
    }

    /// The 64-bit pattern of an Int term. A literal becomes a constant;
    /// another term is tied to a fresh bitvector whose signed value it
    /// equals *whenever the term is a machine integer*. Every term reaching
    /// a runtime operator is one, so the tie is exact there, and the
    /// implication never excludes a value of the term (the vector is fresh).
    fn int_bits(&mut self, x: &str) -> String {
        if let Some(n) = ground::signed(x) {
            return literal(n.into(), 64);
        }
        if let Some(bv) = self.int_vectors.get(x) {
            return bv.clone();
        }
        let bv = format!("b{}", self.id);
        self.id += 1;
        writeln!(
            self.query.smt,
            "(declare-const {bv} (_ BitVec 64))\n(assert (=> {} (= {x} {})))",
            bounded(x),
            signed_value(&bv)
        )
        .unwrap();
        // A term of a contract may be the result of a ghost fn, a
        // mathematical integer outside 64 bits: the vector is then
        // unconstrained, which keeps proofs sound, but a model of it is no
        // execution. Read counterexamples only where it is a machine value.
        if !self.executed() {
            self.query
                .witnesses
                .push(format!("(assert {})\n", bounded(x)));
        }
        self.int_vectors.insert(x.to_owned(), bv.clone());
        bv
    }

    /// `&`, `|`, `^`, `<<` and `>>` on Int (64-bit two's complement).
    pub(super) fn int_bitwise(&mut self, op: &str, a: &str, b: &str, span: Span) -> Result<String> {
        if self.terms {
            return Err("bitwise operations are unsupported in proof terms");
        }
        if self.mathematical() {
            return Err(INT_BITWISE_IN_SPECS);
        }
        if matches!(op, "<<" | ">>") {
            // checked_shl / checked_shr through u32: 0 <= count < 64.
            self.require(format!("(and (<= 0 {b}) (< {b} 64))"), span, "shift amount");
        }
        let x = self.int_bits(a);
        let y = self.int_bits(b);
        let f = match op {
            "&" => "bvand",
            "|" => "bvor",
            "^" => "bvxor",
            "<<" => "bvshl",
            ">>" => "bvashr",
            _ => return Err("unsupported arithmetic"),
        };
        let bv = self.define_raw(format!("({f} {x} {y})"), "(_ BitVec 64)");
        let value = self.define(signed_value(&bv), Sort::Int);
        self.int_vectors.insert(value.clone(), bv);
        Ok(value)
    }
}

#[cfg(test)]
mod tests {
    use super::super::text::tests::{count, generated, query};
    use super::literal;

    #[test]
    fn contract_bitwise_operands_are_machine_values_in_counterexamples() {
        // A ghost result may exceed 64 bits: read a model only where every
        // operand in a contract fits.
        let source = "ghost fn huge(x: Int) -> Int { x * 4 }\nfn f(x: Int) -> Int\nensures (huge(x) | 0) == huge(x)\n{ 0 }";
        let q = query(source);
        let concrete = q.concrete(&q.smt).expect("bounded operands");
        assert!(
            concrete.contains("(assert (and (<= (- 9223372036854775808) "),
            "{concrete}"
        );
        // In the body every operand is a machine value already.
        let q = query("fn f(x: Int) -> Int\nensures true\n{ x | 1 }");
        assert!(q.concrete(&q.smt).is_none());
    }

    #[test]
    fn literals_are_two_complement_patterns_of_their_width() {
        assert_eq!(literal(240, 8), "(_ bv240 8)");
        assert_eq!(literal(-1, 8), "(_ bv255 8)");
        assert_eq!(literal(-128, 8), "(_ bv128 8)");
        assert_eq!(literal(-1, 128), format!("(_ bv{} 128)", u128::MAX));
        let q = query("fn f(x:U8)->U8\nensures result <= 255u8\n{x & 0xF0u8 | U8.MAX}");
        assert!(
            q.smt.contains("(bvand ") && q.smt.contains("(_ bv255 8)"),
            "{}",
            q.smt
        );
        assert!(q.smt.contains("(bvule "), "{}", q.smt);
    }

    #[test]
    fn checked_fixed_width_operations_have_obligations() {
        let q = query("fn f(x:U8,y:U8)->U8\nensures true\n{x + y}");
        assert_eq!(count(&q, "overflow"), 1);
        assert!(q.smt.contains("((_ zero_extend 1) "), "{}", q.smt);
        let q = query("fn f(x:I32,y:I32)->I32\nensures true\n{x * y}");
        assert!(q.smt.contains("((_ sign_extend 32) "), "{}", q.smt);
        // Signed division and remainder: zero divisor and MIN / -1.
        for op in ["/", "%"] {
            let q = query(&format!(
                "fn f(x:I16,y:I16)->I16\nensures true\n{{x {op} y}}"
            ));
            assert_eq!(count(&q, "zero divisor"), 1);
            assert_eq!(count(&q, "overflow"), 1);
        }
        let q = query("fn f(x:I8)->I8\nensures true\n{-x}");
        assert!(q.smt.contains("(distinct v0 (_ bv128 8))"), "{}", q.smt);
        // Shift counts are checked against the width, also for Int.
        let q = query("fn f(x:U16,n:U16)->U16\nensures true\n{(x << n) >> n}");
        assert_eq!(count(&q, "shift amount"), 2);
        assert!(q.smt.contains("(bvult v1 (_ bv16 16))") && q.smt.contains("bvlshr"));
        let q = query("fn f(x:I8,n:I8)->I8\nensures true\n{x >> n}");
        assert!(q.smt.contains("bvashr") && q.smt.contains("(bvsge v1 (_ bv0 8))"));
        let q = query("fn f(x:Int,n:Int)->Int\nensures true\n{x << n}");
        assert_eq!(count(&q, "shift amount"), 1);
        assert!(q.smt.contains("(and (<= 0 v1) (< v1 64))"), "{}", q.smt);
    }

    #[test]
    fn int_bitwise_operators_tie_a_fresh_vector_only_for_machine_values() {
        let q = query("fn f(x:Int)->Int\nensures result >= 0\n{(x & 255) | 1}");
        // No int2bv: a fresh vector whose signed value is x when x is a
        // machine integer; the result of & is reused as a vector.
        assert!(!q.smt.contains("int2bv"), "{}", q.smt);
        assert_eq!(q.smt.matches("(declare-const b").count(), 1, "{}", q.smt);
        assert!(
            q.smt
                .contains("(assert (=> (and (<= (- 9223372036854775808) v0)")
        );
        assert!(q.smt.contains("(_ bv255 64)") && q.smt.contains("(bvor "));
        // Not in quantifiers and ghost fns, whose integers are unbounded.
        for (source, name) in [
            (
                "fn f(x:Int)->Bool\nensures forall k: Int :: (k & 1) >= 0\n{true}",
                "f",
            ),
            (
                "ghost fn g(x:Int)->Int\n{x & 1}\nfn f(x:Int)->Bool\nensures g(x) >= 0\n{true}",
                "g",
            ),
        ] {
            let found = generated(source, name).err().unwrap_or("");
            assert!(found.contains("bitwise"), "{source}: {found}");
        }
    }
}
