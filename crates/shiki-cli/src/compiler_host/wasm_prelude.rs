//! Select a smaller first attempt at the sealed Wasm prelude (ADR 0437).
//! Only the compiler's own definitions are candidates for removal. The
//! ordinary checker and emitter still decide whether the attempt succeeds.
use std::collections::{HashMap, HashSet};
use std::ops::Range;

/// Faster forms of functions that the sealed Wasm prelude also defines
/// (#1120, #1121). Each has the result of the definition it replaces, so an
/// attempt with the original text stays correct. They follow the library: the
/// offsets of its own definitions do not move.
const FASTER: &str = include_str!("wasm_prelude.shiki");

fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .filter(|s| !s.is_empty())
}

// Lowering can introduce these names without a corresponding method in
// the source. A missing optional helper can change which branch is taken,
// even when the smaller program still checks. Keep these roots independent
// of the source scan. Only functions present in this target are retained.
fn implicit(name: &str) -> bool {
    match name {
        // Operators, conversions, assertions and ordering.
        "assertion_message"
        | "int_pow"
        | "int_min"
        | "unsigned_shifted"
        | "complex_add"
        | "complex_sub"
        | "complex_mul"
        | "complex_divide"
        | "complex_neg"
        | "complex_abs"
        | "exact_neg"
        | "exact_unwrap"
        | "converted"
        | "converted_checked"
        | "string_to_char"
        | "string_to_int"
        | "string_to_f64"
        | "number_parse"
        | "number_try_from"
        | "order_of"
        | "order_fields"
        | "total_order"
        | "derived_order"
        | "array_order"
        | "option_order"
        | "canonical_key_order"
        | "array_key_order"
        | "text_hash"
        | "int_hash" => true,
        // Collection literals, indexing, membership and iteration.
        "map_new"
        | "set_new"
        | "map_get"
        | "map_entry"
        | "map_insert"
        | "map_items"
        | "set_to_array"
        | "map_contains_key"
        | "set_contains"
        | "array_contains"
        | "string_contains"
        | "map_for_items"
        | "map_value_items"
        | "set_for_items"
        | "deque_for_items"
        | "binaryheap_for_items"
        | "orderheap_for_items"
        | "enumset_from_array"
        // The native and JS preludes alone have it.
        | "console_buffer"
        | "enumset_items"
        | "strview_chars"
        | "strview_at"
        | "iter_pull"
        | "iter_unfold"
        | "iter_length"
        | "closing_end"
        | "range_exclusive"
        | "range_inclusive"
        | "char_range"
        | "u64_range"
        | "closed_shift"
        | "closed_end"
        | "closed_full"
        | "closed_skip"
        | "collect_buffer"
        | "window_count"
        | "window_items"
        | "window_zip" => true,
        // String interpolation, formatting and implicit display.
        "string_bounded"
        | "string_repeated"
        | "string_pad_start"
        | "string_pad_end"
        | "quantity_display"
        | "quantity_format"
        | "quantity_f32_text"
        | "quantity_text"
        | "format_float"
        | "wasm_format_int"
        | "wasm_format_text"
        | "format_checked"
        | "format_group"
        | "format_zero"
        | "format_debug"
        | "format_int"
        | "format_text"
        | "format_f64"
        | "int_to_string_radix"
        | "half_text"
        | "text_option"
        | "text_result"
        | "text_array"
        | "text_map"
        | "text_set"
        | "text_deque"
        | "text_heap"
        | "text_named" => true,
        _ => false,
    }
}

// A method may be specialized by receiver, argument type or failure mode.
// For example, "join" can select array_join_text, "sum" iter_sum_whole.
fn root(name: &str, used: &HashSet<&str>) -> bool {
    if implicit(name) || name.starts_with("std_") {
        return true;
    }
    let Some((_, member)) = name.split_once('_') else {
        return false;
    };
    let checked = member.strip_suffix("_checked");
    used.contains(member)
        || checked.is_some_and(|base| used.contains(base))
        || name == "iter_collect_strings" && used.contains("collect_string")
        || name == "sort_between" && used.contains("sort_by")
        || name == "skip_count" && used.contains("skip")
        || name == "take_count" && used.contains("take")
        || matches!(name, "complex_real_fft" | "complex_f32_fft")
            && ["fft", "ifft", "rfft"]
                .iter()
                .any(|method| used.contains(method))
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

/// The functions of `library` with the text of each, or `None` for a text
/// that does not lex, is not balanced, or defines a function twice.
fn definitions(library: &str) -> Option<HashMap<&str, Range<usize>>> {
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
    Some(functions)
}

pub(super) fn select(library: &str, sources: &[&str]) -> Option<String> {
    // Exercise the original retry as an independent test oracle. A forced
    // retry can neither read nor populate the graph or module caches.
    if crate::incremental::disabled()
        && std::env::var("SHIKI_TEST_WASM_FULL_PRELUDE").as_deref() == Ok("1")
    {
        return None;
    }
    let used: HashSet<_> = sources.iter().flat_map(|s| words(s)).collect();
    let mut functions: HashMap<_, _> = definitions(library)?
        .into_iter()
        .map(|(name, range)| (name, (library, range)))
        .collect();
    let mut text = library.as_bytes().to_vec();
    let mut blank = |range: Range<usize>| {
        for byte in &mut text[range] {
            if *byte != b'\n' {
                *byte = b' ';
            }
        }
    };
    // Only a function that this library defines has callers that expect it, and
    // only a library with the range methods has the helper of `tree_between`.
    let ranges = functions.contains_key("tree_range");
    for (name, range) in definitions(FASTER)? {
        if (name != "tree_between" || ranges)
            && let Some(slower) = functions.get_mut(name)
        {
            blank(std::mem::replace(slower, (FASTER, range)).1);
        }
    }
    // References in retained bodies are by full identifier. Include words
    // in comments and literals as well, so interpolation cannot hide an edge.
    let mut todo: Vec<_> = functions
        .keys()
        .copied()
        .filter(|name| root(name, &used))
        .collect();
    let mut added = Vec::new();
    while let Some(name) = todo.pop() {
        if let Some((source, range)) = functions.remove(name) {
            todo.extend(words(&source[range.clone()]).filter(|word| functions.contains_key(word)));
            if source == FASTER {
                added.push(range);
            }
        }
    }
    for (source, range) in functions.into_values() {
        if source != FASTER {
            blank(range);
        }
    }
    added.sort_by_key(|range| range.start);
    for range in added {
        text.push(b'\n');
        text.extend_from_slice(FASTER[range].as_bytes());
    }
    String::from_utf8(text).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lowering_keeps_every_optional_prelude_helper() {
        // Inspect tokens so comments, wrapping and whitespace cannot defeat
        // the guard. Member-derived lookups have no fixed helper name.
        let lower = include_str!("../../../../compiler/lower.shiki");
        let tokens: Vec<_> = shiki_syntax::lex(lower)
            .unwrap()
            .into_iter()
            .filter(|t| {
                !matches!(
                    t.kind,
                    shiki_syntax::Kind::Trivia | shiki_syntax::Kind::Newline
                )
            })
            .map(|t| t.text(lower))
            .collect();
        let mut checked = HashSet::new();
        for chunk in tokens.windows(7) {
            let ["by_name", ".", "contains_key" | "get", "(", arg, op, tail] = *chunk else {
                continue;
            };
            let name = match (arg, op, tail) {
                ("owner" | "prefix", "+", suffix) => suffix.strip_prefix("\"."),
                (_, ")", _) => arg.strip_prefix("\"<prelude>."),
                _ => None,
            };
            if let Some(name) = name.and_then(|s| s.strip_suffix('"')) {
                assert!(root(name, &HashSet::new()), "missing root for {name}");
                checked.insert(name);
            }
        }
        // Exercise both kinds of lookup even if the lowering idiom changes.
        for name in [
            "assertion_message",
            "enumset_from_array",
            "quantity_display",
        ] {
            assert!(checked.contains(name), "missed lookup of {name}");
        }
    }

    #[test]
    fn implicit_calls_need_no_source_method() {
        let helpers = [
            "assertion_message",
            "int_pow",
            "map_get",
            "map_entry",
            "map_insert",
            "map_for_items",
            "set_for_items",
            "format_float",
            "wasm_format_int",
            "format_checked",
        ];
        let library: String = helpers
            .iter()
            .map(|name| format!("fn {name}() {{}}\n"))
            .collect();
        assert_eq!(
            select(&library, &["assert m[k] == 2 ** 3"]).unwrap(),
            library
        );
    }

    #[test]
    fn method_names_can_change_in_lowering() {
        for (method, helper) in [
            ("sort_by", "sort_between"),
            ("skip", "skip_count"),
            ("take", "take_count"),
            ("fft", "complex_real_fft"),
            ("rfft", "complex_f32_fft"),
        ] {
            assert!(root(helper, &HashSet::from([method])), "{helper}");
        }
    }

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

    // An override the prelude no longer defines would never be linked, and
    // one that calls a missing helper would turn every attempt into the retry.
    #[test]
    fn faster_forms_replace_functions_of_the_sealed_prelude() {
        let collections = include_str!("../../../../compiler/compute_collections.shiki");
        let prelude = include_str!("../../../../compiler/compute_prelude.shiki");
        let shared = include_str!("../../../shiki-interpreter/src/ir/prelude.shiki");
        let basic = include_str!("../../../shiki-interpreter/src/ir/basic.shiki");
        let mut known = HashSet::new();
        for name in definitions(FASTER).unwrap().into_keys() {
            let head = format!("fn {name}");
            assert!(
                [collections, prelude, shared].iter().any(|text| {
                    text.match_indices(&head)
                        .any(|(at, _)| matches!(text.as_bytes()[at + head.len()], b'(' | b'['))
                }),
                "{name}"
            );
            known.insert(name);
        }
        assert_eq!(
            known,
            HashSet::from(["tree_between", "string_splitn", "string_reverse"])
        );
        assert!(
            basic.contains("fn tree_range[K, V](t: WgTree[K, V], lo: K, hi: K, inclusive: Bool)")
        );
    }

    #[test]
    fn a_faster_form_moves_no_offset_and_brings_its_helpers() {
        let library = "fn count_error() {}\npub fn string_splitn() { old_helper() }\nfn old_helper() {}\nfn next_match() {}\nfn std_append() {}\nfn unused() {}\n";
        let selected = select(library, &["s.splitn(2, sep)"]).unwrap();
        for name in ["count_error", "next_match", "std_append"] {
            assert_eq!(selected.find(name), library.find(name), "{name}");
        }
        assert!(!selected.contains("old_helper") && !selected.contains("unused"));
        assert!(!selected.contains("string_reverse"));
        let (kept, added) = selected.split_at(library.len());
        assert!(!kept.contains("string_splitn"));
        assert_eq!(added.matches("fn string_splitn").count(), 1);
        // A program that names no replaced function gets no new text.
        assert_eq!(select(library, &["s.trim()"]).unwrap().len(), library.len());
    }

    #[test]
    fn a_faster_form_needs_the_original_and_its_helpers() {
        // `between` is a name of the program, which has no range method.
        let library = "fn map_items() {}\nfn tree_between() { map_items() }\n";
        let program = "fn between(x: Int) -> Bool { x > 0 }\nfn main() { println(between(3)) }";
        assert_eq!(select(library, &[program]).unwrap(), library);
        // The prelude of a target may lack the function altogether.
        let library = "fn map_items() {}\n";
        let program = "fn between() {} fn splitn() {} fn reverse() {}";
        assert_eq!(select(library, &[program]).unwrap(), library);
        // With the range methods, their helper comes along.
        let library = "fn map_items() {}\nfn tree_between() { slow() }\nfn slow() {}\nfn tree_range() {}\npub fn map_range() { tree_between() }\n";
        let selected = select(library, &["m.range(1, 2)"]).unwrap();
        let (kept, added) = selected.split_at(library.len());
        assert!(!kept.contains("fn tree_between") && !kept.contains("slow"));
        assert!(kept.contains("fn tree_range()"));
        assert_eq!(added.matches("fn tree_between[").count(), 1);
    }
}
