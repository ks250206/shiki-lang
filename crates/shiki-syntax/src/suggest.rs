//! Close-name suggestions for diagnostics. Ranking is deterministic: a
//! smaller edit distance wins, then a word-prefix relation, then the
//! lexicographically smaller candidate. Unrelated names are never offered.

// The frozen lib.rs (ADR 0310) declares only this module as public, and only
// this crate depends on `unicode-normalization` in the lockfile (ADR 0385).
#[path = "normalization.rs"]
pub mod normalization;

/// Optimal string alignment distance over Unicode scalar values, so a
/// transposition such as `lenght` -> `length` costs one edit.
pub fn edit_distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut rows = vec![0; 3 * (b.len() + 1)];
    osa(&a, &b, &mut rows)
}

/// [`edit_distance`] over characters, with three rows of `b.len() + 1`
/// cells as scratch space.
fn osa(a: &[char], b: &[char], rows: &mut [usize]) -> usize {
    let width = b.len() + 1;
    let (before, rest) = rows.split_at_mut(width);
    let (previous, current) = rest.split_at_mut(width);
    let (mut before, mut previous, mut current) = (before, previous, &mut current[..width]);
    for (j, cell) in previous.iter_mut().enumerate() {
        *cell = j;
    }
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

/// Longest name, in characters, that is compared at all.
const LONGEST: usize = 128;

/// A target name prepared for [`Target::rank`]: its characters and
/// lowercase form, computed once for every candidate.
struct Target<'t> {
    text: &'t str,
    chars: Vec<char>,
    lower: String,
    limit: usize,
}

/// How close a candidate is: a smaller rank is closer.
type Rank = (usize, usize);

impl<'t> Target<'t> {
    fn new(text: &'t str) -> Option<Self> {
        let chars: Vec<char> = text.chars().collect();
        if chars.is_empty() || chars.len() > LONGEST {
            return None;
        }
        Some(Self {
            text,
            limit: (chars.len() / 3).max(1),
            lower: text.to_lowercase(),
            chars,
        })
    }

    /// The rank of a candidate close enough to be offered. Candidates equal
    /// to the target are ignored. So are internal names such as `Shape@Rect`,
    /// which no source spells, unless the target is one too.
    fn rank(&self, c: &str, scratch: &mut Scratch) -> Option<Rank> {
        if c == self.text || c.is_empty() {
            return None;
        }
        if c.find('@').is_some_and(|i| i > 0) && !self.text.contains('@') {
            return None;
        }
        let cand_len = c.chars().count();
        if cand_len > LONGEST {
            return None;
        }
        // An ASCII name has an ASCII lowercase form of the same length.
        let same_lowercase = if c.is_ascii() {
            c.len() == self.lower.len()
                && c.bytes()
                    .zip(self.lower.bytes())
                    .all(|(x, y)| x.to_ascii_lowercase() == y)
        } else {
            c.to_lowercase() == self.lower
        };
        if same_lowercase {
            return Some((0, 0));
        }
        let target_len = self.chars.len();
        if target_len.abs_diff(cand_len) <= self.limit {
            scratch.chars.clear();
            scratch.chars.extend(c.chars());
            scratch.rows.clear();
            scratch.rows.resize(3 * (cand_len + 1), 0);
            let distance = osa(&self.chars, &scratch.chars, &mut scratch.rows);
            if distance <= self.limit && distance < cand_len {
                return Some((0, distance));
            }
        }
        if word_prefix(self.text, c) {
            return Some((1, target_len.abs_diff(cand_len)));
        }
        None
    }
}

/// Buffers reused across the candidates of one search.
#[derive(Default)]
struct Scratch {
    chars: Vec<char>,
    rows: Vec<usize>,
}

/// The closest candidate to `target`, if any is close enough. Candidates
/// equal to the target are ignored.
pub fn closest<'a>(target: &str, candidates: impl IntoIterator<Item = &'a str>) -> Option<&'a str> {
    let target = Target::new(target)?;
    let mut scratch = Scratch::default();
    best(&target, candidates, &mut scratch).map(|(_, c)| c)
}

fn best<'a>(
    target: &Target<'_>,
    candidates: impl IntoIterator<Item = &'a str>,
    scratch: &mut Scratch,
) -> Option<(Rank, &'a str)> {
    candidates
        .into_iter()
        .filter_map(|c| Some((target.rank(c, scratch)?, c)))
        .min()
}

/// A large, fixed set of candidate names, indexed so that a search ranks
/// only the names that can be close: those with the target's lowercase
/// form, those within the edit limit in length, and those in a word-prefix
/// relation with it. [`Names::closest`] gives the same answer as
/// [`closest`] over the same names, in time that does not grow with the
/// names of other lengths.
#[derive(Default)]
pub struct Names {
    /// Every name, sorted and without duplicates.
    sorted: Vec<String>,
    /// Indices into `sorted` by length in characters.
    by_length: Vec<Vec<usize>>,
    /// Indices into `sorted` by lowercase form.
    by_lowercase: std::collections::HashMap<String, Vec<usize>>,
}

impl Names {
    pub fn new(names: impl IntoIterator<Item = String>) -> Self {
        let mut sorted: Vec<String> = names
            .into_iter()
            .filter(|n| !n.is_empty() && n.chars().count() <= LONGEST)
            .collect();
        sorted.sort_unstable();
        sorted.dedup();
        let mut by_length: Vec<Vec<usize>> = vec![];
        let mut by_lowercase = std::collections::HashMap::<String, Vec<usize>>::new();
        for (i, n) in sorted.iter().enumerate() {
            let len = n.chars().count();
            if by_length.len() <= len {
                by_length.resize_with(len + 1, Vec::new);
            }
            by_length[len].push(i);
            by_lowercase.entry(n.to_lowercase()).or_default().push(i);
        }
        Self {
            sorted,
            by_length,
            by_lowercase,
        }
    }

    /// The closest name to `target` among these names and `extra`, as
    /// [`closest`] over both would choose it.
    pub fn closest<'a>(
        &'a self,
        target: &str,
        extra: impl IntoIterator<Item = &'a str>,
    ) -> Option<&'a str> {
        let target = Target::new(target)?;
        let mut scratch = Scratch::default();
        let sorted = &self.sorted;
        let name = |i: &usize| sorted[*i].as_str();
        let same_lowercase = self.by_lowercase.get(&target.lower).into_iter().flatten();
        let length = target.chars.len();
        let lengths = length.saturating_sub(target.limit)..=length + target.limit;
        let similar_length = self.by_length.iter().enumerate();
        let similar_length = similar_length
            .filter(move |(len, _)| lengths.contains(len))
            .flat_map(|(_, names)| names);
        // Names that the target starts with, and names that start with it.
        let text = target.text;
        let prefixes = text
            .char_indices()
            .skip(1)
            .filter_map(|(i, _)| sorted.binary_search_by(|n| n.as_str().cmp(&text[..i])).ok());
        let from = sorted.partition_point(|n| n.as_str() < text);
        let extensions = sorted[from..]
            .iter()
            .take_while(|n| n.starts_with(text))
            .map(String::as_str);
        let indexed = same_lowercase
            .chain(similar_length)
            .map(name)
            .chain(prefixes.map(|i| sorted[i].as_str()))
            .chain(extensions);
        best(&target, indexed.chain(extra), &mut scratch).map(|(_, c)| c)
    }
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
    fn internal_names_are_never_offered() {
        // Two enums of one module share a variant (#1107).
        assert_eq!(closest("Failed", ["A@Failed", "B@Failed"]), None);
        assert_eq!(closest("Failed", ["A@Failed", "Faild"]), Some("Faild"));
        // A key of the program can start with the sign.
        assert_eq!(closest("type", ["@type"]), Some("@type"));
    }

    #[test]
    fn indexed_names_choose_as_a_scan_does() {
        let names = [
            "count",
            "Count",
            "COUNT",
            "cuont",
            "compute",
            "comp",
            "now",
            "now_millis",
            "std",
            "std_dev",
            "a",
            "ab",
            "abc",
            "abcd",
            "x1",
            "f0",
            "f12",
            "f123",
            "length",
            "lenght",
            "left",
            "日本",
            "日本語",
            "Straße",
            "STRASSE",
            "ΣΑΣ",
            "σας",
            "İx",
            "i̇x",
            "_private",
            "Light@Red",
            "Red",
            "red",
            "rde",
        ];
        let index = Names::new(names.iter().map(|n| (*n).to_owned()));
        let targets = names.iter().copied().chain([
            "",
            "c",
            "co",
            "cou",
            "coutn",
            "compte",
            "no",
            "now_m",
            "std_d",
            "日",
            "日本語語",
            "strasse",
            "σας",
            "ix",
            "lengthy",
            "Rde",
            "_privat",
            "f1",
            "f1234",
            "zzz",
        ]);
        for target in targets {
            for extra in [&[][..], &["cnt", "counter"], &["count"]] {
                let all = names.iter().chain(extra).copied();
                assert_eq!(
                    index.closest(target, extra.iter().copied()),
                    closest(target, all),
                    "{target:?} {extra:?}"
                );
            }
        }
        let long = "y".repeat(LONGEST + 1);
        assert_eq!(Names::new([long.clone()]).closest(&long[1..], []), None);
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
