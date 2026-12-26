//! Select a smaller first attempt at the sealed Wasm prelude (ADR 0437).
//! Only the compiler's own definitions are candidates for removal. The
//! ordinary checker and emitter still decide whether the attempt succeeds.
use std::collections::{HashMap, HashSet};

fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .filter(|s| !s.is_empty())
}

// A method may be specialized by receiver, argument type or failure mode.
// For example, "join" can select array_join_text, "sum" iter_sum_whole.
// Keep the helpers tested by name in lower.shiki even for implicit calls.
fn root(name: &str, used: &HashSet<&str>) -> bool {
    if matches!(
        name,
        "order_of"
            | "format_zero"
            | "string_bounded"
            | "string_repeated"
            | "quantity_display"
            | "total_order"
            | "iter_pull"
            | "range_exclusive"
            | "range_inclusive"
    ) || name.starts_with("std_")
    {
        return true;
    }
    let Some((_, member)) = name.split_once('_') else {
        return false;
    };
    let checked = member.strip_suffix("_checked");
    used.contains(member)
        || checked.is_some_and(|base| used.contains(base))
        || name == "iter_collect_strings" && used.contains("collect_string")
        || member.rsplit_once('_').is_some_and(|(base, _)| {
            used.contains(base)
                && matches!(
                    base,
                    "sum"
                        | "product"
                        | "join"
                        | "flat_map"
                        | "collect"
                        | "collect_string"
                        | "flatten"
                        | "unique"
                        | "unique_by_key"
                        | "is_permutation_of"
                        | "pad_start"
                        | "pad_end"
                )
        })
}

pub(super) fn select(library: &str, sources: &[&str]) -> Option<String> {
    let used: HashSet<_> = sources.iter().flat_map(|s| words(s)).collect();
    // A generated width can start immediately after another function's
    // closing brace. Use token spans, including an optional pub, so a
    // comment, literal or anonymous fn cannot split a definition.
    use shiki_syntax::Kind;
    let tokens: Vec<_> = shiki_syntax::lex(library)
        .ok()?
        .into_iter()
        .filter(|t| !matches!(t.kind, Kind::Trivia | Kind::Newline))
        .collect();
    let mut functions = HashMap::new();
    let mut current = None;
    let mut depth = 0usize;
    for (i, t) in tokens.iter().enumerate() {
        let word = t.text(library);
        match word {
            "{" | "(" | "[" => depth += 1,
            "}" | ")" | "]" => depth = depth.checked_sub(1)?,
            _ => {}
        }
        if depth != 0 {
            continue;
        }
        if t.kind != Kind::Eof
            && (!matches!(word, "fn" | "const" | "struct" | "enum" | "trait")
                || tokens.get(i + 1)?.kind != Kind::Ident)
        {
            continue;
        }
        let mut first = i;
        while first > 0
            && matches!(
                tokens[first - 1].text(library),
                "pub" | "generator" | "async"
            )
        {
            first -= 1;
        }
        let start = tokens[first].span.start;
        if let Some((name, from)) = current.take()
            && functions.insert(name, from..start).is_some()
        {
            return None;
        }
        if word == "fn" {
            current = Some((tokens[i + 1].text(library), start));
        }
    }
    if depth != 0 || current.is_some() {
        return None;
    }
    // References in retained bodies are by full identifier. Include words
    // in comments and literals as well, so interpolation cannot hide an edge.
    let mut todo: Vec<_> = functions
        .keys()
        .copied()
        .filter(|name| root(name, &used))
        .collect();
    while let Some(name) = todo.pop() {
        if let Some(range) = functions.remove(name) {
            todo.extend(words(&library[range]).filter(|word| functions.contains_key(word)));
        }
    }
    let mut text = library.as_bytes().to_vec();
    for range in functions.into_values() {
        for byte in &mut text[range] {
            if *byte != b'\n' {
                *byte = b' ';
            }
        }
    }
    String::from_utf8(text).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adjacent_definitions_modifiers_and_trait_methods() {
        let library = "fn unused() {}fn i32_low() {}\n  pub fn int_convert() { i32_low() }\n  pub generator fn unused_gen() {}\npub trait Display { fn to_string(self: Self) -> String }\n";
        let selected = select(library, &["x.convert()"]).unwrap();
        assert!(!selected.contains("unused") && !selected.contains("generator"));
        assert!(selected.contains("fn i32_low()"));
        assert!(selected.contains("pub fn int_convert()"));
        assert!(selected.contains("pub trait Display { fn to_string"));
    }

    #[test]
    fn selection_preserves_offsets_overloads_and_transitive_cycles() {
        let lib = "module std.wasmgc_prelude\nfn unused() { \"雪\" }\npub enum WgOr { Good }\nfn helper() { cycle() }\nfn cycle() { helper() }\npub fn array_join_text() { helper() }\npub fn array_join_checked() {}\n  fn iter_pull() {}\n";
        let selected = select(lib, &["xs.join(\",\")"]).unwrap();
        assert_eq!(selected.len(), lib.len());
        assert!(!selected.contains("unused"));
        for name in [
            "WgOr",
            "helper",
            "cycle",
            "array_join_text",
            "array_join_checked",
            "iter_pull",
        ] {
            assert_eq!(selected.find(name), lib.find(name));
        }
        assert_eq!(selected.lines().count(), lib.lines().count());
        assert_eq!(select(lib, &["xs.join(\",\")"]).unwrap(), selected);
        assert!(select("fn a() {}\nfn a() {}", &[]).is_none());
    }
}
