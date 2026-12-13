//! Strings (ADR 0092) in the SMT-LIB theory of Unicode strings. A Shiki
//! `String` is a sequence of Unicode scalar values and `s.len()` counts
//! them (not UTF-8 bytes), exactly like `str.len`, whose characters are code
//! points. Z3 (and SMT-LIB 2.6) characters stop at U+2FFFF, but every
//! operation in the subset (`==`, `+`, `len`, `is_empty`, `substring`,
//! `starts_with`, `ends_with`, `contains`) commutes with any injective
//! renaming of characters. A counterexample over any characters therefore
//! maps to one over solver characters that keeps the characters of the
//! literals, and back, so the restriction loses no counterexample and adds
//! none. Operations that observe the character codes or the encoding
//! (`byte_len`, `<`, `to_upper`, ...) are outside the subset, and so is a
//! literal with a character above U+2FFFF.
use super::*;

/// An SMT-LIB string literal with exactly the characters of `value`. Only
/// printable ASCII other than `"` and `\` is written as is; everything else
/// is a `\u{...}` escape, so no character ever forms an escape by accident.
pub(super) fn literal(value: &str) -> Result<String> {
    let mut term = String::from("\"");
    for c in value.chars() {
        match c {
            ' '..='~' if c != '"' && c != '\\' => term.push(c),
            _ if u32::from(c) <= 0x2FFFF => write!(term, "\\u{{{:x}}}", u32::from(c)).unwrap(),
            _ => return Err("string literal with a character above U+2FFFF"),
        }
    }
    term.push('"');
    Ok(term)
}

impl Vc<'_> {
    /// A method of a `String` receiver.
    pub(super) fn text_method(
        &mut self,
        base: &Expr,
        name: &str,
        args: &[Expr],
        span: Span,
    ) -> Result<String> {
        if self.terms {
            return Err("string operations are unsupported in proof terms");
        }
        let s = self.expr(base)?;
        match (name, args) {
            // Real strings carry their length bound from where they come
            // from (inputs, stored values, executed concatenations); a
            // ghost or unexecuted string is mathematical (ADR 0092).
            ("len", []) => Ok(self.define(format!("(str.len {s})"), Sort::Int)),
            ("is_empty", []) => Ok(self.define(format!("(= {s} \"\")"), Sort::Bool)),
            ("starts_with" | "ends_with" | "contains", [arg]) => {
                let t = self.expr(arg)?;
                Ok(self.define(
                    match name {
                        "starts_with" => format!("(str.prefixof {t} {s})"),
                        "ends_with" => format!("(str.suffixof {t} {s})"),
                        _ => format!("(str.contains {s} {t})"),
                    },
                    Sort::Bool,
                ))
            }
            ("substring", [lo, hi]) => {
                // Character positions: Some exactly when 0 <= lo <= hi <= len.
                let lo = self.expr(lo)?;
                let hi = self.expr(hi)?;
                let sort = self.sort(span)?;
                let Sort::Data(i) = sort else {
                    return Err("expected an Option");
                };
                let none = self.variant(i, "None")?;
                let some = self.variant(i, "Some")?;
                Ok(self.define(
                    format!(
                        "(ite (and (<= 0 {lo}) (<= {lo} {hi}) (<= {hi} (str.len {s}))) (c{i}_{some} (str.substr {s} {lo} (- {hi} {lo}))) c{i}_{none})"
                    ),
                    sort,
                ))
            }
            ("byte_len", []) => Err(
                "String.byte_len is outside the verification subset; len() counts Unicode scalar values",
            ),
            _ => Err("unsupported String method"),
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::super::{Query, generate};
    use super::literal;

    pub(in super::super) fn generated(source: &str, name: &str) -> Result<Query, &'static str> {
        let program = shiki_syntax::parse(source).unwrap();
        let checked = shiki_interpreter::check(&program).unwrap();
        let f = program
            .functions
            .iter()
            .find(|f| f.name.text == name)
            .unwrap();
        generate(f, &program, &checked, false, false).map_err(|e| e.reason)
    }

    /// The query of `name` under `--strict`.
    pub(in super::super) fn strict(source: &str, name: &str) -> Query {
        let program = shiki_syntax::parse(source).unwrap();
        let checked = shiki_interpreter::check(&program).unwrap();
        let f = program
            .functions
            .iter()
            .find(|f| f.name.text == name)
            .unwrap();
        generate(f, &program, &checked, true, false)
            .unwrap_or_else(|e| panic!("{source}: {}", e.reason))
    }

    pub(in super::super) fn query(source: &str) -> Query {
        generated(source, "f").unwrap_or_else(|e| panic!("{source}: {e}"))
    }

    pub(in super::super) fn count(q: &Query, kind: &str) -> usize {
        q.obligations.iter().filter(|(k, _)| *k == kind).count()
    }

    #[test]
    fn literals_keep_every_character_and_never_form_an_accidental_escape() {
        assert_eq!(literal("ab c~").unwrap(), "\"ab c~\"");
        // A quote, a backslash and an escape-like sequence stay characters.
        assert_eq!(literal("\"\\u{41}").unwrap(), "\"\\u{22}\\u{5c}u{41}\"");
        // Multi-byte UTF-8 is one character per scalar value.
        assert_eq!(literal("é💡").unwrap(), "\"\\u{e9}\\u{1f4a1}\"");
        assert_eq!(literal("\n\u{7f}").unwrap(), "\"\\u{a}\\u{7f}\"");
        assert_eq!(literal("\u{2ffff}").unwrap(), "\"\\u{2ffff}\"");
        assert!(literal("\u{30000}").is_err());
    }

    #[test]
    fn only_real_strings_have_at_most_int_max_characters() {
        const BOUND: &str = "(<= (str.len ";
        let bounds = |q: &Query| q.smt.matches(BOUND).count();
        // An input string exists: its length is bounded.
        let q = query("fn f(s:String)->Int\nensures result >= 0\n{s.len()}");
        assert_eq!(bounds(&q), 1, "{}", q.smt);
        // A ghost fn's string is mathematical.
        let q = generated(
            "ghost fn f(s:String)->Int\nensures result <= Int.MAX\n{s.len()}",
            "f",
        )
        .unwrap();
        assert!(!q.smt.contains(BOUND), "{}", q.smt);
        // A concatenation in a contract is never executed; one in the body
        // built a string that exists.
        let q = query(
            "fn f(s:String)->Int\nrequires s.len() > 5000000000000000000\nensures (s + s).len() < 0 || result == 999\n{0}",
        );
        assert_eq!(bounds(&q), 1, "{}", q.smt);
        let q = query("fn f(s:String)->Int\nensures result >= 0\n{(s + s).len()}");
        assert_eq!(bounds(&q), 2, "{}", q.smt);
    }

    #[test]
    fn string_operations_use_the_unicode_string_theory() {
        let q = query(
            "fn f(s:String,t:String)->Bool\nensures result\n{(s+t).starts_with(s) && (s+t).ends_with(t) && (s+t).contains(t) && (s+t).len()>=s.len() && !\"x\".is_empty()}",
        );
        for op in [
            "str.++",
            "str.prefixof",
            "str.suffixof",
            "str.contains",
            "str.len",
        ] {
            assert!(q.smt.contains(op), "{op}: {}", q.smt);
        }
        // len() is bounded by Int.MAX characters: no allocation is larger.
        assert!(q.smt.contains("9223372036854775807)"), "{}", q.smt);
        let q = query("fn f(s:String)->String\nensures true\n{s.substring(1, 3).unwrap()}");
        assert!(q.smt.contains("(str.substr "), "{}", q.smt);
        assert_eq!(count(&q, "unwrap"), 1);
        let q = query("fn f()->Bool\nensures result\n{\"あいう\" == \"\\u{3042}いう\"}");
        assert!(
            q.smt.contains("\"\\u{3042}\\u{3044}\\u{3046}\""),
            "{}",
            q.smt
        );
    }

    #[test]
    fn encoding_and_ordering_dependent_string_operations_are_unknown() {
        for (source, reason) in [
            (
                "fn f(s:String)->Int\nensures true\n{s.byte_len()}",
                "byte_len",
            ),
            (
                "fn f(s:String)->Bool\nensures true\n{s < \"b\"}",
                "ordering",
            ),
            (
                "fn f(s:String)->String\nensures true\n{s.to_upper()}",
                "String method",
            ),
            (
                "fn f()->Bool\nensures result\n{\"\u{30000}\" != \"\"}",
                "U+2FFFF",
            ),
        ] {
            let reason_found = generated(source, "f").err().unwrap_or("proved?");
            assert!(reason_found.contains(reason), "{source}: {reason_found}");
        }
    }
}
