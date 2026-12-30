//! The Core prelude (ADR 0288). The hidden module supplies collections,
//! iterators and builtin methods. ADR 0327 also links its small array
//! kernel subset independently for the Stage 0 Core backends.

use shiki_syntax::Kind;
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
};

/// The module path the CLI links the prelude as.
pub const MODULE: &str = "std.wasmgc_prelude";

/// The prefix of the prelude's linked declaration names.
pub const PATH: &str = "std::wasmgc_prelude";

/// The host checker installs this private ADR 0327 leaf only for the
/// bundled collections module, after resolving the public call.
pub const CHUNK_LEAF: &str = "std::wasmgc_prelude::array_par_chunks";
pub const CHUNK_API: &str = "std::collections::par_flat_map_chunks";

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

/// Shared by the Stage 0 WasmGC prelude and the std.bytes provider.
pub const FLOAT_BYTES: &str = include_str!("float_bytes.shiki");

/// `stage0()` with the Wasm text limit for Stage 0 Wasm builds.
pub fn stage0_wasm() -> String {
    let mut source = stage0().replacen(
        "fn text_limit() -> Int { 16777216 }",
        "fn text_limit() -> Int { 1048576  }",
        1,
    );
    source.push_str("\nfn intrinsic_f64_bits(x: F64) -> Int { 0 }\nfn intrinsic_f64_from_bits(x: Int) -> F64 { 0.0 }\n");
    source.push_str(FLOAT_BYTES);
    source
}

/// `text`, a prelude linked beside `entry`, with fresh names for the type
/// parameters that `entry` declares as types. The entry module has no prefix,
/// so the frozen checker reads `enum K` as shadowing the `K` of `WgMap[K, V]`.
/// A free letter keeps the byte offsets of trap sites. An entry with a type for
/// every letter gets longer names, which only moves sites inside this text.
pub fn beside<'a>(text: &'a str, entry: &str) -> Cow<'a, str> {
    let user = identifiers(entry);
    let types: BTreeSet<&str> = user
        .windows(2)
        .filter(|w| matches!(w[0].1, "struct" | "enum" | "newtype" | "type"))
        .map(|w| w[1].1)
        .collect();
    let clashes: BTreeSet<&str> = type_parameters(text)
        .into_iter()
        .filter(|p| types.contains(p))
        .collect();
    if clashes.is_empty() {
        return text.into();
    }
    let own = identifiers(text);
    let taken = |name: &str, names: &[(usize, &str)]| names.iter().any(|&(_, n)| n == name);
    // Only a type shadows a parameter, so a variant or a local of the entry
    // leaves its letter free.
    let letters = ('A'..='Z')
        .map(String::from)
        .filter(|n| !types.contains(n.as_str()));
    let longer = (0..)
        .map(|n| format!("ShikiPreludeT{n}"))
        .filter(|n| !taken(n, &user));
    let fresh = letters.chain(longer).filter(|n| !taken(n, &own));
    let renamed: BTreeMap<&str, String> = clashes.into_iter().zip(fresh).collect();
    let mut out = String::with_capacity(text.len());
    let mut end = 0;
    for (at, name) in own {
        if let Some(to) = renamed.get(name) {
            out.push_str(&text[end..at]);
            out.push_str(to);
            end = at + name.len();
        }
    }
    out.push_str(&text[end..]);
    out.into()
}

fn tokens(source: &str) -> impl Iterator<Item = (Kind, usize, &str)> {
    shiki_syntax::lex_recovering(source)
        .0
        .into_iter()
        .filter(|t| t.kind != Kind::Trivia)
        .map(move |t| (t.kind, t.span.start, t.text(source)))
}

/// The identifiers and keywords of `source` with their positions.
fn identifiers(source: &str) -> Vec<(usize, &str)> {
    tokens(source)
        .filter(|t| t.0 == Kind::Ident)
        .map(|(_, at, name)| (at, name))
        .collect()
}

/// The names that the brackets after a declared name or `impl` introduce.
fn type_parameters(source: &str) -> BTreeSet<&str> {
    let tokens: Vec<_> = tokens(source).collect();
    let word = |i: usize| tokens.get(i).map_or("", |t| t.2);
    let mut out = BTreeSet::new();
    for i in 0..tokens.len() {
        let open = match word(i) {
            "fn" | "struct" | "enum" | "newtype" | "type" | "trait" => i + 2,
            "impl" => i + 1,
            _ => continue,
        };
        if word(open) != "[" {
            continue;
        }
        let mut depth = 0;
        for (k, &(kind, _, name)) in tokens.iter().enumerate().skip(open) {
            match name {
                "[" => depth += 1,
                "]" => depth -= 1,
                _ => {}
            }
            if depth == 0 {
                break;
            }
            if depth == 1 && kind == Kind::Ident && matches!(word(k - 1), "[" | ",") {
                out.insert(name);
            }
        }
    }
    out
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
        // A variant or a parameter of the entry does not shadow anything.
        assert_eq!(
            beside(text, "enum K { A, B } struct C { x: Int }"),
            "fn f[A, V](k: A, m: M[A, V]) -> A { \"K\" } // K"
        );
        assert_eq!(
            beside(text, "newtype V = Int\nenum K { A } struct B { x: Int }"),
            "fn f[A, C](k: A, m: M[A, C]) -> A { \"K\" } // K"
        );
    }

    #[test]
    fn only_type_parameters_are_renamed() {
        let text =
            "fn f[T: Ord, E](o: Option[T], e: E) -> T { match o { Some(x) => x, _ => T.e() } }";
        for entry in [
            "struct x { value: Int }",
            "enum e { o } struct f { x: Int }",
        ] {
            assert!(matches!(beside(text, entry), Cow::Borrowed(t) if t == text));
        }
        assert_eq!(
            beside(
                text,
                "struct x { value: Int } enum T { x } struct Ord { x: Int }"
            ),
            "fn f[A: Ord, E](o: Option[A], e: E) -> A { match o { Some(x) => x, _ => A.e() } }"
        );
        // Every parameter is a letter, and a capital letter is a parameter.
        for text in [stage0(), &stage0_wasm(), PARALLEL, COMPLEX] {
            let params = type_parameters(text);
            for (_, name) in identifiers(text) {
                let letter = name.len() == 1 && name.as_bytes()[0].is_ascii_uppercase();
                assert_eq!(params.contains(name), letter, "{name}");
            }
        }
    }

    #[test]
    fn replacements_never_run_out() {
        let text = "fn f[K, V](k: K) -> V { ShikiPreludeT1(k) }";
        let all = ('A'..='Z').fold(String::new(), |s, c| format!("{s}enum {c} {{ X{c} }}\n"));
        assert_eq!(
            beside(text, &all),
            "fn f[ShikiPreludeT0, ShikiPreludeT2](k: ShikiPreludeT0) -> ShikiPreludeT2 { ShikiPreludeT1(k) }"
        );
        assert_eq!(
            beside(text, &format!("{all}fn g(ShikiPreludeT0: Int) {{}}")),
            "fn f[ShikiPreludeT2, ShikiPreludeT3](k: ShikiPreludeT2) -> ShikiPreludeT3 { ShikiPreludeT1(k) }"
        );
    }

    #[test]
    fn no_prelude_keeps_a_type_of_the_entry() {
        let some = "enum K { X } enum V { X } struct T { x: Int } newtype U = Int type E = Int";
        let all = ('A'..='Z').fold(String::new(), |s, c| format!("{s}enum {c} {{ X{c} }}\n"));
        for text in [stage0(), &stage0_wasm(), PARALLEL, COMPLEX] {
            let fresh = beside(text, some);
            assert_eq!(fresh.len(), text.len());
            assert!(type_parameters(&fresh).is_disjoint(&["K", "V", "T", "U", "E"].into()));
            let fresh = beside(text, &all);
            assert!(type_parameters(&fresh).iter().all(|p| p.len() > 1));
            assert_eq!(identifiers(&fresh).len(), identifiers(text).len());
        }
    }
}
