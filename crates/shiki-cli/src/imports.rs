//! Dependency discovery runs before Stage 2 can translate the package.
//! Stage 0 only needs the header, but lexes the entire file to parse it.
use shiki_syntax::{Fallible, Import};
use std::ops::Range;
use std::path::{Path, PathBuf};

pub fn parse_imports(source: &str) -> Fallible<Vec<Import>> {
    if !source.contains("f\"") {
        return shiki_syntax::parse_imports(source);
    }
    shiki_syntax::parse_imports(&scrub(source))
}

/// The name that a source file declares with `module`, and where.
pub(crate) fn declared_module(source: &str) -> Option<(String, Range<usize>)> {
    use shiki_syntax::Kind;
    let text = if source.contains("f\"") {
        scrub(source)
    } else {
        source.to_owned()
    };
    let (tokens, _) = shiki_syntax::lex_recovering(&text);
    let mut tokens = tokens
        .iter()
        .filter(|t| t.kind != Kind::Trivia)
        .skip_while(|t| t.kind == Kind::Newline);
    tokens.next().filter(|t| t.text(&text) == "module")?;
    let name: Vec<_> = tokens
        .take_while(|t| t.kind == Kind::Ident || t.text(&text) == ".")
        .collect();
    let range = name.first()?.span.start..name.last()?.span.end;
    Some((text[range.clone()].to_owned(), range))
}

/// The file of `module` below the source directory `src`.
pub(crate) fn module_path(src: &Path, module: &str) -> PathBuf {
    src.join(module.replace('.', "/")).with_extension("shiki")
}

/// The module that `MISMATCH` names: the linker reports the import, but the
/// `module` declaration of the imported file is what is wrong.
pub(crate) fn mismatched(message: &str) -> Option<&str> {
    message
        .strip_prefix("module name does not match '")?
        .strip_suffix('\'')
}

/// What to write instead when a file in `tests/`, whose sources are at
/// `from`, imports a module of its own package without the package name.
/// `deps` are the aliases and source directories that the file can use.
pub(crate) fn own_module_hint<'a>(
    from: &Path,
    deps: impl IntoIterator<Item = (&'a str, &'a Path)>,
    import: &str,
) -> Option<String> {
    let alias = deps.into_iter().find_map(|(alias, src)| {
        let package = src.parent()?;
        (from != src && from.starts_with(package) && module_path(src, import).is_file())
            .then_some(alias)
    })?;
    let path = if import == "lib" {
        alias.to_owned()
    } else {
        format!("{alias}.{import}")
    };
    Some(format!(
        "; '{import}' is a module of this package, which tests/ imports by the package name: `import {path}`"
    ))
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
    for range in scan(source).strings {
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
    for range in scan(source).text {
        for b in &mut out[range] {
            if !matches!(b, b'\r' | b'\n') {
                *b = b' ';
            }
        }
    }
    String::from_utf8(out).unwrap()
}

/// The text of an f-string up to the brace of a field or the last quote. It
/// starts with `f"` or the brace that closes the field before it.
#[allow(dead_code)]
pub(crate) struct Part {
    pub range: Range<usize>,
    pub first: bool,
    pub last: bool,
}

/// The parts of all f-strings in the order of the source. The last part has
/// no brace and no quote at its end if the source ends within it.
#[allow(dead_code)]
pub(crate) fn f_string_parts(source: &str) -> Vec<Part> {
    if !source.contains("f\"") {
        return Vec::new();
    }
    scan(source).parts
}

struct Scan {
    /// The outermost f-strings.
    strings: Vec<Range<usize>>,
    /// All text that is no code: comments, literals and the text and quotes
    /// around the fields of an f-string.
    text: Vec<Range<usize>>,
    parts: Vec<Part>,
}

fn scan(source: &str) -> Scan {
    let bytes = source.as_bytes();
    let mut strings = Vec::new();
    let mut text = Vec::new();
    let mut parts = Vec::new();
    // Each open f-string is either in literal text (zero) or in a field
    // with this many unmatched braces. Nested strings use their own depth.
    let mut fields = Vec::<usize>::new();
    let mut start = 0;
    // The part that `i` is in, and whether it is the first of its string.
    let mut part = (0, true);
    let mut i = 0;
    while i < bytes.len() {
        let rest = &bytes[i..];
        let from = i;
        if fields.last() == Some(&0) {
            match rest {
                // The braces of `\u{7b}` hold no field.
                [b'\\', b'u', b'{', ..] => {
                    i += 3;
                    while bytes.get(i).is_some_and(u8::is_ascii_hexdigit) {
                        i += 1;
                    }
                    i += usize::from(bytes.get(i) == Some(&b'}'));
                }
                [b'\\', _, ..] | [b'{', b'{', ..] | [b'}', b'}', ..] => i += 2,
                [b'{', ..] => {
                    *fields.last_mut().unwrap() = 1;
                    i += 1;
                    parts.push(Part {
                        range: part.0..i,
                        first: part.1,
                        last: false,
                    });
                }
                [b'"', ..] => {
                    fields.pop();
                    i += 1;
                    parts.push(Part {
                        range: part.0..i,
                        first: part.1,
                        last: true,
                    });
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
                part = (i, true);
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
                if *depth == 0 {
                    part = (i, false);
                }
                i += 1;
            }
            _ => i += 1,
        }
    }
    if fields.last() == Some(&0) {
        parts.push(Part {
            range: part.0..bytes.len(),
            first: part.1,
            last: false,
        });
    }
    Scan {
        strings,
        text,
        parts,
    }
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

    #[test]
    fn parts_split_at_fields_and_not_at_escapes() {
        let source = r#"f"a\u{7b}{{{f"{x}"}}}b" + f"" + f"{y"#;
        let parts = f_string_parts(source)
            .into_iter()
            .map(|p| (&source[p.range], p.first, p.last))
            .collect::<Vec<_>>();
        assert_eq!(
            parts,
            [
                (r#"f"a\u{7b}{{{"#, true, false),
                (r#"f"{"#, true, false),
                (r#"}""#, false, true),
                (r#"}}}b""#, false, true),
                (r#"f"""#, true, true),
                (r#"f"{"#, true, false),
            ]
        );
    }

    #[test]
    fn a_module_declaration_is_found_with_its_place() {
        for (source, name) in [
            ("module money\n\npub fn one() -> Int { 1 }\n", "money"),
            ("\n// note\nmodule a.b\nimport c\n", "a.b"),
            ("module m\nfn f() -> String { f\"{1}\" }\n", "m"),
        ] {
            let (found, range) = declared_module(source).unwrap();
            assert_eq!((found.as_str(), &source[range]), (name, name));
        }
        assert!(declared_module("import module_a\n").is_none());
        assert!(declared_module("").is_none());
        assert_eq!(mismatched("module name does not match 'lib'"), Some("lib"));
    }
}
