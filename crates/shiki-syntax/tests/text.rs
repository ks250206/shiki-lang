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
    let original = Text::from("shared text that lives on the heap");
    let copy = original.clone();
    assert!(copy.shares(&original));
    let mut written = copy.clone();
    written.push('!');
    assert!(!written.shares(&original));
    assert_eq!(
        (original.as_str(), written.as_str()),
        (
            "shared text that lives on the heap",
            "shared text that lives on the heap!"
        )
    );
    assert_eq!(Text::new().as_str(), "");
    assert_eq!(Text::from(String::new()), Text::new());
    // Inline texts stay compact and promote cleanly across the 22-byte boundary.
    assert_eq!(std::mem::size_of::<Text>(), 24);
    let mut short = Text::from("0123456789012345678901");
    assert_eq!(short.len(), 22);
    let short_copy = short.clone();
    short.push('!');
    assert_eq!(short.as_str(), "0123456789012345678901!");
    assert_eq!(short_copy.as_str(), "0123456789012345678901");
}

/// A number that renders its digits on demand and counts the renders.
struct Digits(u64, std::sync::Arc<std::sync::atomic::AtomicUsize>);

impl shiki_syntax::TextSource for Digits {
    fn render(&self) -> String {
        self.1.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.0.to_string()
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
    fn same_text(&self, other: &dyn shiki_syntax::TextSource) -> Option<bool> {
        Some(self.0 == other.as_any().downcast_ref::<Digits>()?.0)
    }
}

/// ADR 0245: a lazy text renders once, on its first read, and is equal,
/// ordered and hashed as its text.
#[test]
fn lazy_text_renders_once_and_behaves_as_its_text() {
    use std::hash::{DefaultHasher, Hash, Hasher};
    use std::sync::{Arc, atomic::AtomicUsize, atomic::Ordering::Relaxed};
    let renders = Arc::new(AtomicUsize::new(0));
    let lazy = |n| Text::lazy(Digits(n, renders.clone()));
    let a = lazy(1234);
    let b = a.clone();
    assert!(!a.is_rendered());
    assert_eq!(a.source_as::<Digits>().map(|d| d.0), Some(1234));
    // Two sources compare without rendering.
    assert_eq!(a, lazy(1234));
    assert_ne!(a, lazy(1235));
    assert_eq!(renders.load(Relaxed), 0);
    // The first read renders, for every clone.
    assert_eq!(a.as_str(), "1234");
    assert!(b.is_rendered());
    assert_eq!((b.len(), b.char_len(), b.char_at(1)), (4, 4, Some('2')));
    assert_eq!(renders.load(Relaxed), 1);
    // Against a plain text, and as a key, it is its text.
    assert_eq!(a, Text::from("1234"));
    assert_eq!(lazy(99).cmp(&Text::from("990")), std::cmp::Ordering::Less);
    let hash = |t: &Text| {
        let mut h = DefaultHasher::new();
        t.hash(&mut h);
        h.finish()
    };
    assert_eq!(hash(&lazy(7)), hash(&Text::from("7")));
    assert_eq!(format!("{} {:?}", lazy(5), lazy(6)), "5 \"6\"");
    assert_eq!(lazy(8).into_string(), "8");
    assert_eq!(String::from(b.clone()), "1234");
    // A change renders, drops the source and leaves the clone unchanged.
    let mut c = b.clone();
    c.push('5');
    assert_eq!((c.as_str(), b.as_str()), ("12345", "1234"));
    assert!(c.source().is_none() && b.source().is_some());
    let mut d = lazy(42);
    d.push('!');
    assert_eq!(d.as_str(), "42!");
    assert!(d.source().is_none());
    assert!(Text::from("x").is_rendered() && Text::new().source().is_none());
}
