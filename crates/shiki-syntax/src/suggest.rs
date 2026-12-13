//! Close-name suggestions for diagnostics. Ranking is deterministic: a
//! smaller edit distance wins, then a word-prefix relation, then the
//! lexicographically smaller candidate. Unrelated names are never offered.

/// Optimal string alignment distance over Unicode scalar values, so a
/// transposition such as `lenght` -> `length` costs one edit.
pub fn edit_distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut previous: Vec<usize> = (0..=b.len()).collect();
    let mut before = vec![0; b.len() + 1];
    let mut current = vec![0; b.len() + 1];
    for i in 1..=a.len() {
        current[0] = i;
        for j in 1..=b.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            let mut best = (previous[j] + 1)
                .min(current[j - 1] + 1)
                .min(previous[j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                best = best.min(before[j - 2] + 1);
            }
            current[j] = best;
        }
        std::mem::swap(&mut before, &mut previous);
        std::mem::swap(&mut previous, &mut current);
    }
    previous[b.len()]
}

/// One name of at least three characters starts the other, as in `now`
/// and `now_millis` or `std_dev` and `std`.
fn word_prefix(a: &str, b: &str) -> bool {
    let (short, long) = if a.len() <= b.len() { (a, b) } else { (b, a) };
    short.chars().count() >= 3 && long.starts_with(short)
}

/// The closest candidate to `target`, if any is close enough. Candidates
/// equal to the target are ignored.
pub fn closest<'a>(target: &str, candidates: impl IntoIterator<Item = &'a str>) -> Option<&'a str> {
    let target_len = target.chars().count();
    if target_len == 0 || target_len > 128 {
        return None;
    }
    let limit = (target_len / 3).max(1);
    let lower = target.to_lowercase();
    candidates
        .into_iter()
        .filter(|c| *c != target && !c.is_empty())
        .filter_map(|c| {
            let cand_len = c.chars().count();
            if cand_len > 128 {
                return None;
            }
            if c.to_lowercase() == lower {
                return Some(((0, 0), c));
            }
            if target_len.abs_diff(cand_len) <= limit {
                let distance = edit_distance(target, c);
                if distance <= limit && distance < cand_len {
                    return Some(((0, distance), c));
                }
            }
            if word_prefix(target, c) {
                return Some(((1, target_len.abs_diff(cand_len)), c));
            }
            None
        })
        .min()
        .map(|(_, c)| c)
}

/// `"; did you mean 'x'?"` for the closest candidate, or an empty string.
pub fn did_you_mean<'a>(target: &str, candidates: impl IntoIterator<Item = &'a str>) -> String {
    closest(target, candidates)
        .map(|c| format!("; did you mean '{c}'?"))
        .unwrap_or_default()
}

/// `"expected one of 'a', 'b' or 'c'"` for a closed set of valid values.
pub fn one_of(values: &[&str]) -> String {
    match values {
        [] => "no values are accepted".into(),
        [only] => format!("expected '{only}'"),
        [init @ .., last] => {
            let init: Vec<String> = init.iter().map(|v| format!("'{v}'")).collect();
            format!("expected one of {} or '{last}'", init.join(", "))
        }
    }
}

/// A closed-set message: the closest value when one is close, then the
/// full list, as in `"; did you mean 'read'? expected one of ..."`.
pub fn unknown_value(found: &str, values: &[&str]) -> String {
    let hint = closest(found, values.iter().copied())
        .map(|c| format!("did you mean '{c}'? "))
        .unwrap_or_default();
    format!("{hint}{}", one_of(values))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distance_counts_transpositions_once() {
        assert_eq!(edit_distance("lenght", "length"), 1);
        assert_eq!(edit_distance("kitten", "sitting"), 3);
        assert_eq!(edit_distance("", "abc"), 3);
        assert_eq!(edit_distance("日本", "日本語"), 1);
    }

    #[test]
    fn closest_prefers_distance_then_word_prefix_then_name() {
        assert_eq!(closest("lenght", ["length", "left"]), Some("length"));
        assert_eq!(
            closest("now", ["handle", "now_millis", "monotonic_nanos"]),
            Some("now_millis")
        );
        assert_eq!(closest("std_dev", ["mean", "std", "sem"]), Some("std"));
        assert_eq!(closest("ab", ["ac", "ad"]), Some("ac"));
        assert_eq!(closest("write", ["read", "create", "modify"]), None);
        assert_eq!(closest("x", ["y", "z"]), None);
        assert_eq!(closest("foo", ["foo"]), None);
        assert_eq!(closest("Foo", ["foo"]), Some("foo"));
    }

    #[test]
    fn lists_values() {
        assert_eq!(one_of(&["a"]), "expected 'a'");
        assert_eq!(one_of(&["a", "b", "c"]), "expected one of 'a', 'b' or 'c'");
        assert_eq!(
            unknown_value("raed", &["read", "create"]),
            "did you mean 'read'? expected one of 'read' or 'create'"
        );
    }
}
