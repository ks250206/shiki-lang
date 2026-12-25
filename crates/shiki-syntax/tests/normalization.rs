//! ADR 0385: the official conformance test of Unicode normalization.
//! `scripts/normalization_fixture.py` makes the compact fixture.
use shiki_syntax::suggest::normalization::{
    Form, LIMIT, UNICODE_VERSION, is_normalized, normalize,
};
use std::collections::HashSet;

const FIXTURE: &str = include_str!("fixtures/NormalizationTest.compact.txt");

fn text(column: &str) -> String {
    column
        .split(' ')
        .map(|hex| char::from_u32(u32::from_str_radix(hex, 16).unwrap()).unwrap())
        .collect()
}

/// Section 3.12 of the Unicode Standard, independent of the tested tables.
fn hangul(index: u32) -> [String; 5] {
    let c = |n| char::from_u32(n).unwrap();
    let syllable = c(0xAC00 + index).to_string();
    let mut jamo = String::from_iter([c(0x1100 + index / 588), c(0x1161 + index % 588 / 28)]);
    if !index.is_multiple_of(28) {
        jamo.push(c(0x11A7 + index % 28));
    }
    [&syllable, &syllable, &jamo, &syllable, &jamo].map(String::clone)
}

/// Every row with its part: source, NFC, NFD, NFKC and NFKD.
fn rows() -> Vec<(&'static str, [String; 5])> {
    let mut part = "";
    let mut rows = vec![];
    for line in FIXTURE.lines().filter(|line| !line.starts_with('#')) {
        if line == "@Hangul" {
            rows.extend((0..11172).map(|i| (part, hangul(i))));
        } else if line.starts_with('@') {
            part = line;
        } else {
            let mut row: Vec<String> = vec![];
            for column in line.split(';') {
                row.push(match column.strip_prefix('=') {
                    Some(k) => row[k.parse::<usize>().unwrap() - 1].clone(),
                    None => text(column),
                });
            }
            while row.len() < 5 {
                row.push(row[row.len() - 2].clone());
            }
            rows.push((part, row.try_into().unwrap()));
        }
    }
    rows
}

fn check(source: &str, form: Form, expected: &str) {
    let actual = normalize(source, form).unwrap();
    assert_eq!(actual, expected, "{form:?} of {}", source.escape_unicode());
    assert_eq!(
        is_normalized(source, form),
        source == expected,
        "is {form:?} {}",
        source.escape_unicode()
    );
}

#[test]
fn official_rows_satisfy_every_invariant() {
    let rows = rows();
    // The number of data rows of NormalizationTest-18.0.0.txt.
    assert_eq!(rows.len(), 20171);
    for (_, [c1, c2, c3, c4, c5]) in &rows {
        for s in [c1, c2, c3] {
            check(s, Form::Nfc, c2);
            check(s, Form::Nfd, c3);
        }
        for s in [c4, c5] {
            check(s, Form::Nfc, c4);
            check(s, Form::Nfd, c5);
        }
        for s in [c1, c2, c3, c4, c5] {
            check(s, Form::Nfkc, c4);
            check(s, Form::Nfkd, c5);
        }
    }
}

/// Conformance rule 2: a character missing from Part 1 never changes.
#[test]
fn characters_outside_part_1_are_unchanged() {
    let listed: HashSet<String> = rows()
        .into_iter()
        .filter(|(part, _)| *part == "@Part1")
        .map(|(_, [source, ..])| source)
        .collect();
    assert!(listed.len() > 11172);
    let mut buffer = [0; 4];
    for c in char::MIN..=char::MAX {
        let s = c.encode_utf8(&mut buffer);
        if !listed.contains(&*s) {
            for form in Form::ALL {
                check(s, form, s);
            }
        }
    }
}

#[test]
fn the_fixture_and_the_tables_have_the_same_version() {
    let (major, minor, patch) = UNICODE_VERSION;
    let name = format!("# NormalizationTest-{major}.{minor}.{patch}.txt\n");
    assert!(FIXTURE.starts_with(&name), "regenerate the fixture: {name}");
}

#[test]
fn the_limit_covers_the_input_and_the_result() {
    // U+FDFA is the longest expansion: 18 characters, 33 bytes for 3.
    let long = "\u{FDFA}";
    assert_eq!(normalize(long, Form::Nfkd).unwrap().chars().count(), 18);
    let fits = LIMIT / 33;
    for form in [Form::Nfkc, Form::Nfkd] {
        let text = long.repeat(fits) + &"a".repeat(LIMIT - fits * 33);
        assert_eq!(normalize(&text, form).unwrap().len(), LIMIT);
        assert_eq!(normalize(&(text + "a"), form), None);
        assert_eq!(normalize(&long.repeat(LIMIT / 3), form), None);
    }
    for form in Form::ALL {
        let ascii = "a".repeat(LIMIT);
        assert_eq!(normalize(&ascii, form).unwrap(), ascii);
        assert_eq!(normalize(&(ascii + "a"), form), None);
        assert_eq!(normalize("", form).unwrap(), "");
        assert!(is_normalized("", form));
    }
    // The input counts even when the result would fit.
    let shrinks = "\u{1D400}".repeat(LIMIT / 4 + 1);
    assert_eq!(normalize(&shrinks, Form::Nfkc), None);
    // A long run of marks is sorted as a whole.
    let marks = String::from("a") + &"\u{301}\u{323}".repeat(LIMIT / 4 - 1);
    let sorted = normalize(&marks, Form::Nfd).unwrap();
    assert!(sorted.starts_with("a\u{323}\u{323}") && sorted.ends_with("\u{301}\u{301}"));
    assert_eq!(sorted.len(), marks.len());
}
