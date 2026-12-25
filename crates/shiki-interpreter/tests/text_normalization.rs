//! Issue #707, ADR 0385: `std.text` normalization in the evaluator. The
//! official rows are tested in `shiki-syntax`, and the targets are compared
//! in `shiki-cli`.
use shiki_interpreter::{Checked, check};
use shiki_syntax::{Program, load};
use std::io::ErrorKind;

fn program(source: &str) -> Program {
    load(source, |_, _| Err(ErrorKind::NotFound.into())).unwrap_or_else(|e| panic!("load: {e:?}"))
}

fn checked(program: &Program) -> Checked<'_> {
    check(program).unwrap_or_else(|e| panic!("check: {e:?}"))
}

fn run(source: &str) {
    checked(&program(source))
        .run(&mut vec![])
        .unwrap_or_else(|e| panic!("run: {e:?}"));
}

#[test]
fn converts_and_checks_the_four_forms() {
    run(r#"
import std.text

fn main() {
  // Voiced kana, as a file name from macOS spells it.
  assert text.nfc("か\u{3099}") == Ok("が")
  assert text.nfd("ぱ") == Ok("は\u{309A}")
  assert !text.is_nfc("か\u{3099}") && text.is_nfd("か\u{3099}")
  assert text.is_nfc("が") && !text.is_nfd("が")
  // Full-width letters and half-width kana change only under NFKC and NFKD.
  assert text.nfc("ＡＢＣｶﾞ") == Ok("ＡＢＣｶﾞ")
  assert text.nfkc("ＡＢＣｶﾞ") == Ok("ABCガ")
  assert text.nfkd("ＡＢＣｶﾞ") == Ok("ABCカ\u{3099}")
  assert text.is_nfc("ＡＢＣ") && !text.is_nfkc("ＡＢＣ")
  // Hangul syllables with and without a final consonant.
  assert text.nfd("각가") == Ok("\u{1100}\u{1161}\u{11A8}\u{1100}\u{1161}")
  assert text.nfc("\u{1100}\u{1161}\u{11A8}\u{1100}\u{1161}") == Ok("각가")
  // NFKC loses information.
  assert text.nfkc("①") == Ok("1") && text.nfkc("1") == Ok("1")
  assert text.nfc("") == Ok("") && text.is_nfkd("")
  assert text.nfkd("plain ASCII\n") == Ok("plain ASCII\n")
}
"#);
}

#[test]
fn equality_keys_and_length_do_not_normalize() {
    run(r#"
import std.text

fn main() {
  let one = "が"
  let two = "か\u{3099}"
  assert one != two && one.len() == 1 && two.len() == 2
  assert Map.new().insert(one, 1).insert(two, 2).len() == 2
  assert text.nfc(one) == text.nfc(two)
}
"#);
}

#[test]
fn a_conversion_over_one_mebibyte_is_an_error() {
    run(r#"
import std.text

fn main() {
  let limit = Err("normalization input or output exceeds 1 MiB")
  let full = "a".repeat(1048576)
  assert text.nfc(full) == Ok(full)
  assert text.nfc(full + "a") == limit
  // U+FDFA is 3 bytes and becomes 18 characters, 33 bytes.
  assert text.nfkd("\u{FDFA}".repeat(31775)).unwrap().byte_len() == 1048575
  assert text.nfkd("\u{FDFA}".repeat(31776)) == limit
  assert text.nfd("\u{FDFA}".repeat(31776)).is_ok()
  // The checks have no limit.
  assert text.is_nfc(full + "a") && !text.is_nfd(full + "が")
}
"#);
}

/// A library export is generated Rust, which has no tables. Importing the
/// module without normalizing keeps it portable.
#[test]
fn only_a_program_that_normalizes_needs_the_tables() {
    let pure = program(
        "import std.text\npub fn snake(s: String) -> String { text.to_snake_case(s) }\nfn main() {}",
    );
    let pure = checked(&pure);
    assert!(pure.runtime_features().is_empty());
    pure.lower_library().unwrap();
    for source in [
        "import std.text\npub fn f(s: String) -> Bool { text.is_nfkc(s) }\nfn main() {}",
        "import std.text\npub fn f(s: Array[String]) -> Array[Bool] { s.iter().map(text.is_nfc).collect() }\nfn main() {}",
        "import std.text.{nfd}\npub fn f(s: String) -> Result[String, String] { nfd(s) }\nfn main() {}",
    ] {
        let uses = program(source);
        let uses = checked(&uses);
        assert_eq!(uses.runtime_features(), ["unicode"], "{source}");
        assert_eq!(uses.lower_library().unwrap_err().code, "SHK-B001");
    }
}
