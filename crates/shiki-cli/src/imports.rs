//! Dependency discovery runs before Stage 2 can translate the package.
//! Stage 0 only needs the header, but lexes the entire file to parse it.
use shiki_syntax::{Fallible, Import};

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
    let bytes = source.as_bytes();
    let mut out = bytes.to_vec();
    // Each open f-string is either in literal text (zero) or in a field
    // with this many unmatched braces. Nested strings use their own depth.
    let mut fields = Vec::<usize>::new();
    let mut start = 0;
    let mut i = 0;
    while i < bytes.len() {
        let rest = &bytes[i..];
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
                        // Keep byte offsets intact for editor requests.
                        out[start..start + 2].copy_from_slice(b"\"\"");
                        out[start + 2..i].fill(b' ');
                    }
                }
                _ => i += 1,
            }
            continue;
        }
        match rest {
            [b'/', b'/', ..] => {
                i += rest
                    .iter()
                    .position(|b| matches!(b, b'\r' | b'\n'))
                    .unwrap_or(rest.len());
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
            }
            [b'f', b'"', ..] => {
                if fields.is_empty() {
                    start = i;
                }
                fields.push(0);
                i += 2;
            }
            [b'r', b'#' | b'"', ..] => i = quoted(bytes, i, true),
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
            [b'"' | b'\'', ..] => i = quoted(bytes, i, false),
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
    String::from_utf8(out).unwrap()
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
        let imports = parse_imports(&source).unwrap();
        assert_eq!(imports.len(), 1);
        assert_eq!(imports[0].path, "model");
        let span = imports[0].names[0].span;
        assert_eq!(&source[span.start..span.end], "Watch");
    }
}
