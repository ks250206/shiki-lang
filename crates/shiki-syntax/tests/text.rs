//! The cached counts of a string value never change what it means.
use shiki_syntax::Text;

fn naive(s: &str, i: usize) -> Option<char> {
    s.chars().nth(i)
}

#[test]
fn char_at_matches_chars_in_every_access_order() {
    for s in [
        "",
        "a",
        "ascii only",
        "é",
        "aé式🍎b",
        "🍎🍎🍎",
        "式a式a式a式a",
    ] {
        let text = Text::from(s);
        let n = s.chars().count();
        assert_eq!(text.char_len(), n, "{s}");
        assert_eq!(text.is_ascii_text(), s.is_ascii(), "{s}");
        // Forward, backward, then jumps around the cached position.
        let forward: Vec<_> = (0..=n).map(|i| text.char_at(i)).collect();
        let backward: Vec<_> = (0..=n).rev().map(|i| text.char_at(i)).collect();
        assert_eq!(forward, (0..=n).map(|i| naive(s, i)).collect::<Vec<_>>());
        assert_eq!(
            backward,
            (0..=n).rev().map(|i| naive(s, i)).collect::<Vec<_>>()
        );
        for i in [n / 2, 0, n.saturating_sub(1), 1, n / 3, n, n + 5] {
            assert_eq!(text.char_at(i), naive(s, i), "{s} at {i}");
        }
    }
}

#[test]
fn caches_follow_clones_and_mutation() {
    let mut text = Text::from("ab");
    assert_eq!(text.char_len(), 2);
    assert_eq!(text.char_at(1), Some('b'));
    let copy = text.clone();
    text.push_str("式d");
    assert_eq!(text.char_len(), 4);
    assert_eq!(text.char_at(2), Some('式'));
    assert_eq!(text.char_at(3), Some('d'));
    assert!(!text.is_ascii_text());
    // The clone kept its own text and counts.
    assert_eq!(copy.char_len(), 2);
    assert_eq!(copy.char_at(2), None);
    text.clear();
    assert_eq!(text.char_len(), 0);
    assert_eq!(text.char_at(0), None);
    // Equality, ordering and hashing see the text only.
    let (a, b) = (Text::from("x式"), Text::from("x式"));
    a.char_at(1);
    assert_eq!(a, b);
    assert_eq!(a.cmp(&b), std::cmp::Ordering::Equal);
    assert_eq!(format!("{a:?}"), "\"x式\"");
}

#[test]
fn sequential_scan_of_a_long_non_ascii_string_is_linear() {
    let s: String = (0..200_000)
        .map(|i| if i % 3 == 0 { '式' } else { 'a' })
        .collect();
    let text = Text::from(s.as_str());
    let start = std::time::Instant::now();
    let mut count = 0;
    for i in 0..text.char_len() {
        if text.char_at(i) == Some('式') {
            count += 1;
        }
    }
    assert_eq!(count, 66_667);
    // A quadratic scan takes minutes; a linear one milliseconds, even
    // unoptimized.
    assert!(start.elapsed().as_secs() < 10, "{:?}", start.elapsed());
}

#[test]
fn char_slices_match_chars_from_any_cached_position() {
    // ADR 0227: slices start from the cached position and never change
    // what the text means.
    for s in ["", "abc", "aé式🍎b", "式a式a式a式a", "🍎x🍎"] {
        let text = Text::from(s);
        let chars: Vec<char> = s.chars().collect();
        let n = chars.len();
        for start in 0..=n + 1 {
            for end in 0..=n + 1 {
                // Move the cursor somewhere else between slices.
                let _ = text.char_at((start * 7 + end) % (n + 1));
                let expected: Option<String> =
                    (start <= end && end <= n).then(|| chars[start..end].iter().collect());
                assert_eq!(
                    text.char_slice(start, end).map(str::to_owned),
                    expected,
                    "{s} {start} {end}"
                );
            }
        }
    }
}

#[test]
fn copies_share_their_storage_until_written() {
    let original = Text::from("shared text");
    let copy = original.clone();
    assert!(copy.shares(&original));
    let mut written = copy.clone();
    written.push('!');
    assert!(!written.shares(&original));
    assert_eq!(
        (original.as_str(), written.as_str()),
        ("shared text", "shared text!")
    );
    assert_eq!(Text::new().as_str(), "");
    assert_eq!(Text::from(String::new()), Text::new());
}
