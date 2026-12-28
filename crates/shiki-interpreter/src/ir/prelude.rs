//! The Core prelude (ADR 0288). The hidden module supplies collections,
//! iterators and builtin methods. ADR 0327 also links its small array
//! kernel subset independently for the Stage 0 Core backends.

use shiki_syntax::Kind;
use std::{borrow::Cow, collections::BTreeMap};

/// The module path the CLI links the prelude as.
pub const MODULE: &str = "std.wasmgc_prelude";

/// The prefix of the prelude's linked declaration names.
pub const PATH: &str = "std::wasmgc_prelude";

/// The prelude source.
pub const SOURCE: &str = concat!(
    include_str!("prelude.shiki"),
    "\n",
    include_str!("parallel.shiki")
);

/// The prelude as the frozen seed lowers it. The seed has no effect rows, and
/// it runs programs with effectful callbacks in the evaluator. Blanks keep the
/// byte offsets of trap sites equal to those of `SOURCE`.
pub fn stage0() -> &'static str {
    const ROW: &str = "effects { | e }";
    static TEXT: std::sync::LazyLock<String> =
        std::sync::LazyLock::new(|| SOURCE.replace(ROW, &" ".repeat(ROW.len())));
    &TEXT
}

/// The prelude for Wasm, where one replacement makes at most 1 MiB. The two
/// spellings have the same length, so positions do not move. The compiler
/// does the same in `wasmgc.limited`.
pub fn wasm_source() -> String {
    SOURCE.replacen(
        "fn text_limit() -> Int { 16777216 }",
        "fn text_limit() -> Int { 1048576  }",
        1,
    )
}

/// `stage0()` with the Wasm text limit for Stage 0 Wasm builds.
pub fn stage0_wasm() -> String {
    stage0().replacen(
        "fn text_limit() -> Int { 16777216 }",
        "fn text_limit() -> Int { 1048576  }",
        1,
    )
}

/// `text`, a prelude linked beside `entry`, with fresh names for the type
/// parameters that `entry` declares as types. The entry module has no prefix,
/// so the frozen checker reads `enum K` as shadowing the `K` of `WgMap[K, V]`.
/// One letter replaces another, so no trap site moves.
pub fn beside<'a>(text: &'a str, entry: &str) -> Cow<'a, str> {
    let names = |source: &str| {
        let tokens = shiki_syntax::lex_recovering(source).0;
        let mut out = vec![];
        let mut declares = false;
        for t in tokens.iter().filter(|t| t.kind != Kind::Trivia) {
            let word = t.text(source);
            if t.kind == Kind::Ident && word.len() == 1 {
                out.push((t.span.start, word.as_bytes()[0], declares));
            }
            declares = matches!(word, "struct" | "enum" | "newtype" | "type");
        }
        out
    };
    let user = names(entry);
    if !user.iter().any(|&(_, _, declares)| declares) {
        return text.into();
    }
    let own = names(text);
    let mut bytes = text.as_bytes().to_vec();
    let mut free = (b'A'..=b'Z').filter(|c| !user.iter().chain(&own).any(|(_, n, _)| n == c));
    let mut renamed = BTreeMap::new();
    for &(at, name, _) in &own {
        if user.iter().any(|&(_, n, declares)| declares && n == name) {
            let to = renamed.entry(name).or_insert_with(|| free.next());
            bytes[at] = to.unwrap_or(name);
        }
    }
    String::from_utf8(bytes)
        .expect("a letter replaces a letter")
        .into()
}

/// The host needs only the parallel functions for ordinary Core programs.
pub const PARALLEL: &str = concat!(
    "module std.wasmgc_prelude\n",
    include_str!("parallel.shiki")
);

/// The linked name of prelude function `f`.
pub fn function(f: &str) -> String {
    format!("{PATH}::{f}")
}

/// The linked name of the prelude struct standing for builtin type `t`
/// (`Map` is `WgMap`).
pub fn name(t: &str) -> String {
    format!("{PATH}::Wg{t}")
}

/// Shared functions for the numeric method bridge (ADR 0343).
pub const COMPLEX: &str = include_str!("complex.shiki");

/// Basic operations for native programs (#657). Linked after [`SOURCE`]
/// and [`COMPLEX`] by the self-hosted frontend only.
pub const BASIC: &str = include_str!("basic.shiki");

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn type_parameters_make_way_for_the_types_of_the_entry() {
        let text = "fn f[K, V](k: K, m: M[K, V]) -> K { \"K\" } // K";
        for entry in ["", "fn g[K](k: K) {}", "// enum K\nenum Key { K }"] {
            assert!(matches!(beside(text, entry), Cow::Borrowed(t) if t == text));
        }
        assert_eq!(
            beside(text, "enum K { A, B } struct C { x: Int }"),
            "fn f[D, V](k: D, m: M[D, V]) -> D { \"K\" } // K"
        );
        assert_eq!(
            beside(text, "newtype V = Int\nenum K { A }"),
            "fn f[B, C](k: B, m: M[B, C]) -> B { \"K\" } // K"
        );
        // Every letter is taken: keep the names and the diagnostic.
        let all = ('A'..='Z').fold(String::new(), |s, c| format!("{s}enum {c} {{ X{c} }}\n"));
        assert_eq!(beside(text, &all), text);
    }

    #[test]
    fn every_prelude_checks_beside_types_of_its_parameters() {
        let entry = "enum K { X } enum V { X } struct T { x: Int } newtype U = Int type E = Int";
        for text in [stage0(), &stage0_wasm(), PARALLEL, COMPLEX] {
            let fresh = beside(text, entry);
            assert_eq!(fresh.len(), text.len());
            for line in fresh.lines() {
                let Some((_, rest)) = line.split_once('[').filter(|_| line.starts_with("pub fn "))
                else {
                    continue;
                };
                let params = rest.split(']').next().unwrap();
                assert!(!params.split(", ").any(|p| "KVTUE".contains(p)), "{line}");
            }
        }
    }
}
