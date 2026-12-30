//! Dependency discovery runs before Stage 2 can translate the package.
//! Stage 0 only needs the header, but lexes the entire file to parse it.
use shiki_syntax::{Fallible, Import};
use std::ops::Range;

pub fn parse_imports(source: &str) -> Fallible<Vec<Import>> {
    if !source.contains("f\"") {
        return shiki_syntax::parse_imports(source);
    }
    shiki_syntax::parse_imports(&scrub(source))
}

#[cfg(not(target_family = "wasm"))]
#[allow(dead_code)]
pub(crate) fn scrub_f_strings(source: &str) -> String {
    if !source.contains("f\"") {
        return source.to_owned();
    }
    scrub(source)
}

// Skip an ordinary, multiline or raw string, or a character literal.
fn quoted(bytes: &[u8], start: usize, raw: bool) -> usize {
    let after_prefix = start + usize::from(raw);
    let mut i = after_prefix;
    while raw && bytes.get(i) == Some(&b'#') {
        i += 1;
    }
    if raw && bytes.get(i) != Some(&b'"') {
        return i;
    }
    let hashes = &bytes[after_prefix..i];
    let width = if bytes[i..].starts_with(b"\"\"\"") {
        3
    } else {
        1
    };
    let quote = &bytes[i..i + width];
    i += width;
    while i < bytes.len() {
        if bytes[i..].starts_with(quote) && bytes[i + width..].starts_with(hashes) {
            return i + width + hashes.len();
        }
        i += if !raw && bytes[i] == b'\\' { 2 } else { 1 };
    }
    bytes.len()
}

fn scrub(source: &str) -> String {
    let mut out = source.as_bytes().to_vec();
    // Keep byte offsets intact for editor requests.
    for range in scan(source).0 {
        out[range.start..range.start + 2].copy_from_slice(b"\"\"");
        out[range.start + 2..range.end].fill(b' ');
    }
    String::from_utf8(out).unwrap()
}

/// `source` with every comment and literal blank, at the same offsets. The
/// fields of an f-string are code, so they stay.
#[cfg(not(target_family = "wasm"))]
#[allow(dead_code)]
pub(crate) fn code(source: &str) -> String {
    let mut out = source.as_bytes().to_vec();
    for range in scan(source).1 {
        for b in &mut out[range] {
            if !matches!(b, b'\r' | b'\n') {
                *b = b' ';
            }
        }
    }
    String::from_utf8(out).unwrap()
}

/// The outermost f-strings, and all text that is no code: comments, literals
/// and the text and quotes around the fields of an f-string.
fn scan(source: &str) -> (Vec<Range<usize>>, Vec<Range<usize>>) {
    let bytes = source.as_bytes();
    let mut strings = Vec::new();
    let mut text = Vec::new();
    // Each open f-string is either in literal text (zero) or in a field
    // with this many unmatched braces. Nested strings use their own depth.
    let mut fields = Vec::<usize>::new();
    let mut start = 0;
    let mut i = 0;
    while i < bytes.len() {
        let rest = &bytes[i..];
        let from = i;
        if fields.last() == Some(&0) {
            match rest {
                [b'\\', _, ..] | [b'{', b'{', ..] | [b'}', b'}', ..] => i += 2,
                [b'{', ..] => {
                    *fields.last_mut().unwrap() = 1;
                    i += 1;
                }
                [b'"', ..] => {
                    fields.pop();
                    i += 1;
                    if fields.is_empty() {
                        strings.push(start..i);
                    }
                }
                _ => i += 1,
            }
            text.push(from..i.min(bytes.len()));
            continue;
        }
        match rest {
            [b'/', b'/', ..] => {
                i += rest
                    .iter()
                    .position(|b| matches!(b, b'\r' | b'\n'))
                    .unwrap_or(rest.len());
                text.push(from..i);
            }
            [b'/', b'*', ..] => {
                i += 2;
                let mut depth = 1;
                while i < bytes.len() && depth > 0 {
                    match &bytes[i..] {
                        [b'/', b'*', ..] => {
                            depth += 1;
                            i += 2;
                        }
                        [b'*', b'/', ..] => {
                            depth -= 1;
                            i += 2;
                        }
                        _ => i += 1,
                    }
                }
                text.push(from..i.min(bytes.len()));
            }
            [b'f', b'"', ..] => {
                if fields.is_empty() {
                    start = i;
                }
                fields.push(0);
                i += 2;
                text.push(from..i);
            }
            [b'r', b'#' | b'"', ..] => {
                i = quoted(bytes, i, true);
                text.push(from..i);
            }
            [b'a'..=b'z' | b'A'..=b'Z' | b'_', ..] => {
                // An identifier ending in f or r is not a string prefix.
                while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                    i += 1;
                }
            }
            // A loop label such as 'outer has no closing quote.
            [b'\'', ..]
                if source[i + 1..].chars().next().is_some_and(|c| {
                    (c == '_' || c.is_alphabetic())
                        && bytes.get(i + 1 + c.len_utf8()) != Some(&b'\'')
                }) =>
            {
                i += 1
            }
            [b'"' | b'\'', ..] => {
                i = quoted(bytes, i, false);
                text.push(from..i);
            }
            [b'{' | b'}', ..] if !fields.is_empty() => {
                let depth = fields.last_mut().unwrap();
                if bytes[i] == b'{' {
                    *depth += 1;
                } else {
                    *depth -= 1;
                }
                i += 1;
            }
            _ => i += 1,
        }
    }
    (strings, text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_fields_do_not_hide_imports_or_consume_following_code() {
        let prefix = r####"// f"{ ignored
/* outer /* nested */ f"{ */
import model.{Watch}
let a = "f\"{"
let b = r#"f"{"#
let c = '"'
let d = "####;
        let literal = r####"f"{{\"}} { f"{Thing { x: "a\"b", y: '}', z: '\'' } /* }" */}" // }"
 + r#""}"# + """}""" }""####;
        let source = format!("{prefix}{literal}\nlet e = f\"{{1}}\";");
        assert_eq!(
            scrub(&source),
            format!(
                "{prefix}{:width$}\nlet e = \"\"    ;",
                "\"\"",
                width = literal.len()
            )
        );
        let code = code(&source);
        assert_eq!(code.len(), source.len());
        assert_eq!(
            code.split_whitespace().collect::<Vec<_>>().join(" "),
            "import model.{Watch} let a = let b = let c = let d = \
             Thing { x: , y: , z: } } + + } let e = 1} ;"
        );
        let imports = parse_imports(&source).unwrap();
        assert_eq!(imports.len(), 1);
        assert_eq!(imports[0].path, "model");
        let span = imports[0].names[0].span;
        assert_eq!(&source[span.start..span.end], "Watch");
    }
}
