//! `@bitfield` records (ADR 0108). The parser generates their methods as
//! ordinary code; here they are translated directly from the layout into
//! bitvector extraction and packing, which is exact and needs no loops or
//! integer conversions:
//!
//! - `x.to_bits()` ORs every field, zero-extended (or, for a field type
//!   wider than the backing, truncated) to the backing width and shifted to
//!   its position. Every value satisfies its invariant (a field never
//!   exceeds its bits), so neither step loses a bit.
//! - `S.from_bits(b)` is `Err` when an unused bit is set, and otherwise
//!   `Ok` of the record whose fields are the extracted bits.
//! - `x.with_f(v)` is `Err` when `v` needs more than the field's bits, and
//!   otherwise `Ok` of the record with that field replaced.
//!
//! The field bounds (`0 <= f < 2^width`) are the record's invariant, which
//! inputs already satisfy (ADR 0092). The `Err` messages are the runtime's.
use super::*;

const PROOF_TERMS: &str = "bitfields are unsupported in proof terms";

/// The bitvector literal of `value` with `bits` bits.
fn literal(value: u128, bits: u32) -> String {
    format!("(_ bv{} {bits})", value & mask_bits(bits))
}

impl<'a> Vc<'a> {
    /// The record and layout of a bitfield type.
    fn bitfield(&self, name: &str) -> Option<(&'a Struct, &'a Bitfield)> {
        let record = self.program.structs.iter().find(|s| s.name.text == name)?;
        Some((record, record.bitfield.as_ref()?))
    }

    /// The bitfield of an expression's type.
    pub(super) fn bitfield_at(&self, span: Span) -> Option<(&'a Struct, &'a Bitfield)> {
        match self.checked.type_at(span) {
            Some(Ty::Named(name, args)) if args.is_empty() => self.bitfield(name),
            _ => None,
        }
    }

    /// `S.from_bits(b)`: the generated function `S@from_bits`.
    pub(super) fn bitfield_call(&self, name: &str) -> Option<(&'a Struct, &'a Bitfield)> {
        self.bitfield(name.strip_suffix("@from_bits")?)
    }

    /// Whether `x.name(args)` is a generated bitfield method.
    pub(super) fn bitfield_method(&self, base: &Expr, name: &str, args: &[Expr]) -> bool {
        let Some((_, layout)) = self.bitfield_at(base.span) else {
            return false;
        };
        match name.strip_prefix("with_") {
            Some(field) => args.len() == 1 && layout.fields.iter().any(|f| f.name == field),
            None => name == "to_bits" && args.is_empty(),
        }
    }

    /// The field order and selectors of the record sort `i`.
    fn record_fields(&self, i: usize) -> Result<Vec<String>> {
        self.data[i]
            .fields
            .clone()
            .ok_or("expected a bitfield record")
    }

    /// The `Ok` and `Err` constructors of a `Result[S, String]` at `site`
    /// and the sort of `S`.
    fn result_parts(&mut self, site: Span) -> Result<(usize, usize, usize, usize)> {
        let Sort::Data(r) = self.result_sort(site)? else {
            return Err("expected a Result");
        };
        let (ok, err) = (self.variant(r, "Ok")?, self.variant(r, "Err")?);
        let Sort::Data(a) = self.data[r].variants[ok].1[0] else {
            return Err("expected a bitfield record");
        };
        Ok((r, ok, err, a))
    }

    pub(super) fn bitfield_expr(
        &mut self,
        base: &Expr,
        name: &str,
        args: &[Expr],
        site: Span,
    ) -> Result<String> {
        if self.terms {
            return Err(PROOF_TERMS);
        }
        let (record, layout) = self.bitfield_at(base.span).ok_or("expected a bitfield")?;
        let Sort::Data(i) = self.sort(base.span)? else {
            return Err("expected a bitfield record");
        };
        let order = self.record_fields(i)?;
        let term = self.expr(base)?;
        let select = |field: &str| -> Result<String> {
            let j = order
                .iter()
                .position(|n| n == field)
                .ok_or("missing field")?;
            Ok(format!("(s{i}_0_{j} {term})"))
        };
        let n = layout.backing_bits();
        if name == "to_bits" {
            let mut packed: Option<String> = None;
            for f in &layout.fields {
                let value = select(&f.name)?;
                let part = match f.ty {
                    None => format!(
                        "(ite {value} {} {})",
                        literal(1 << f.shift, n),
                        literal(0, n)
                    ),
                    Some(w) => {
                        let (bits, _) = bits::layout(w);
                        let wide = match bits.cmp(&n) {
                            std::cmp::Ordering::Less => {
                                format!("((_ zero_extend {}) {value})", n - bits)
                            }
                            std::cmp::Ordering::Greater => {
                                format!("((_ extract {} 0) {value})", n - 1)
                            }
                            std::cmp::Ordering::Equal => value,
                        };
                        if f.shift == 0 {
                            wide
                        } else {
                            format!("(bvshl {wide} {})", literal(f.shift.into(), n))
                        }
                    }
                };
                packed = Some(match packed {
                    Some(p) => format!("(bvor {p} {part})"),
                    None => part,
                });
            }
            let packed = packed.ok_or("a bitfield has fields")?;
            return Ok(self.define(packed, Sort::Bits(layout.backing)));
        }
        let field = name.strip_prefix("with_").ok_or("unsupported method")?;
        let slot = layout
            .fields
            .iter()
            .find(|f| f.name == field)
            .ok_or("unsupported method")?;
        let [value] = args else {
            return Err("unsupported method");
        };
        let value = self.expr(value)?;
        let (r, ok, err, a) = self.result_parts(site)?;
        let parts = order
            .iter()
            .map(|n| {
                if n == field {
                    Ok(value.clone())
                } else {
                    select(n)
                }
            })
            .collect::<Result<Vec<_>>>()?;
        let built = format!("(c{r}_{ok} {})", self.rebuild(a, parts));
        let result = match slot.ty {
            Some(w) if slot.width < bits::layout(w).0 => {
                let (bits, _) = bits::layout(w);
                let message =
                    text::literal(&Bitfield::range_message(spelled(&record.name.text), slot))?;
                format!(
                    "(ite (bvule {value} {}) {built} (c{r}_{err} {message}))",
                    literal(mask_bits(slot.width), bits)
                )
            }
            _ => built,
        };
        Ok(self.define(result, Sort::Data(r)))
    }

    /// `S.from_bits(b)`.
    pub(super) fn bitfield_from_bits(
        &mut self,
        name: &str,
        args: &[Expr],
        site: Span,
    ) -> Result<String> {
        if self.terms {
            return Err(PROOF_TERMS);
        }
        let (record, layout) = self.bitfield_call(name).ok_or("expected a bitfield")?;
        let [bits_arg] = args else {
            return Err("wrong number of arguments");
        };
        let b = self.expr(bits_arg)?;
        let (r, ok, err, a) = self.result_parts(site)?;
        let order = self.record_fields(a)?;
        let parts = order
            .iter()
            .map(|n| {
                let f = layout
                    .fields
                    .iter()
                    .find(|f| &f.name == n)
                    .ok_or("missing field")?;
                let top = f.shift + f.width - 1;
                let bits = format!("((_ extract {top} {}) {b})", f.shift);
                Ok(match f.ty {
                    None => format!("(= {bits} #b1)"),
                    Some(w) => {
                        let (size, _) = bits::layout(w);
                        if size == f.width {
                            bits
                        } else {
                            format!("((_ zero_extend {}) {bits})", size - f.width)
                        }
                    }
                })
            })
            .collect::<Result<Vec<_>>>()?;
        let built = format!("(c{r}_{ok} {})", self.rebuild(a, parts));
        let unused = layout.unused_mask();
        let result = if unused == 0 {
            built
        } else {
            let n = layout.backing_bits();
            let message = text::literal(&layout.unused_message(spelled(&record.name.text)))?;
            format!(
                "(ite (= (bvand {b} {}) {}) {built} (c{r}_{err} {message}))",
                literal(unused, n),
                literal(0, n)
            )
        };
        Ok(self.define(result, Sort::Data(r)))
    }
}

/// The record name as the generated code spells it in its messages: the
/// parser writes them before linking qualifies the name (`@::Flags`,
/// `net::Flags`).
fn spelled(name: &str) -> &str {
    name.rsplit("::").next().unwrap_or(name)
}

#[cfg(test)]
mod tests {
    use super::super::text::tests::query;

    const CONTROL: &str = "@bitfield(U16Be, msb0)\nstruct Ctl {\n  @bits(4) offset: U8,\n  @bits(3) reserved: U8,\n  ns: Bool,\n  syn: Bool,\n  fin: Bool,\n}\n";

    fn bitfield(body: &str) -> super::super::Query {
        query(&format!("{CONTROL}{body}"))
    }

    #[test]
    fn to_bits_packs_fields_at_their_msb0_positions() {
        let q = bitfield("fn f(c: Ctl) -> U16\nensures true\n{ c.to_bits() }");
        // offset occupies bits 15..12 (msb0 0..3); fin is bit 6.
        assert!(q.smt.contains("(bvshl ((_ zero_extend 8)"), "{}", q.smt);
        assert!(q.smt.contains("(_ bv12 16)"), "{}", q.smt);
        assert!(q.smt.contains("(_ bv64 16)"), "{}", q.smt);
    }

    #[test]
    fn from_bits_extracts_fields_and_rejects_unused_bits() {
        let q = bitfield("fn f(b: U16) -> Bool\nensures true\n{ Ctl.from_bits(b).is_ok() }");
        assert!(q.smt.contains("((_ extract 15 12)"), "{}", q.smt);
        assert!(q.smt.contains("((_ extract 6 6)"), "{}", q.smt);
        // Bits 5..0 are unused.
        assert!(q.smt.contains("(bvand v0 (_ bv63 16))"), "{}", q.smt);
        assert!(q.smt.contains("unused bits must be zero"), "{}", q.smt);
    }

    #[test]
    fn with_checks_the_field_width() {
        let q = bitfield("fn f(c: Ctl, v: U8) -> Bool\nensures true\n{ c.with_offset(v).is_ok() }");
        assert!(q.smt.contains("(bvule "), "{}", q.smt);
        assert!(q.smt.contains("(_ bv15 8)"), "{}", q.smt);
        assert!(q.smt.contains("value does not fit in 4 bits"), "{}", q.smt);
        let q = bitfield("fn f(c: Ctl, v: Bool) -> Bool\nensures true\n{ c.with_syn(v).is_ok() }");
        assert!(!q.smt.contains("value does not fit"), "{}", q.smt);
    }
}
