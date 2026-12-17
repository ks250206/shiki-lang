//! A `.shiki` notebook split into editable segments (ADR 0101).
//!
//! Joining the segments gives back the exact source, so editing one cell
//! never reformats another or drops a comment. Each top-level item starts a
//! segment together with the comment lines directly above it, so a cell's
//! `///` documentation moves with it. A run of `//!` lines is a Markdown cell.
use shiki_syntax::{Kind, lex};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Part {
    /// A function cell, by name.
    Cell(String),
    /// Standalone `//!` Markdown.
    Markdown,
    /// Imports, type aliases, macros and other shared declarations.
    Code,
}

#[derive(Clone, Debug)]
pub(crate) struct Segment {
    pub part: Part,
    pub text: String,
}

impl Segment {
    /// The cell's `///` documentation, or the text of a Markdown segment.
    pub fn markdown(&self) -> Option<String> {
        let prefix = match self.part {
            Part::Markdown => "//!",
            _ => "///",
        };
        let lines = self
            .text
            .lines()
            .map(str::trim_start)
            .skip_while(|line| {
                line.is_empty() || line.starts_with("//") && !line.starts_with(prefix)
            })
            .take_while(|line| line.starts_with(prefix) && !line.starts_with("////"))
            .map(|line| {
                let rest = &line[prefix.len()..];
                rest.strip_prefix(' ').unwrap_or(rest)
            })
            .collect::<Vec<_>>();
        (!lines.is_empty()).then(|| lines.join("\n"))
    }

    /// The segment without its `///` documentation and leading blank lines.
    pub fn code(&self) -> String {
        let mut out = vec![];
        let mut leading = true;
        for line in self.text.lines() {
            let t = line.trim_start();
            if leading
                && (t.starts_with("///") && !t.starts_with("////")
                    || t.is_empty() && out.is_empty())
            {
                continue;
            }
            if !t.is_empty() && !t.starts_with("//") {
                leading = false;
            }
            out.push(line);
        }
        out.join("\n").trim_end().to_owned()
    }
}

const ITEMS: &[&str] = &[
    "fn", "pub", "import", "type", "macro", "struct", "enum", "trait", "impl", "effect", "async",
    "ghost", "module", "theorem", "lemma", "newtype", "const", "axiom", "extern",
];

fn line_start(source: &str, at: usize) -> usize {
    source[..at].rfind('\n').map_or(0, |i| i + 1)
}

/// Split a notebook into segments. Fails only when the source cannot be
/// lexed, such as inside an unterminated string or block comment.
pub(crate) fn split(source: &str) -> Result<Vec<Segment>, String> {
    let tokens = lex(source).map_err(|e| e.message)?;
    let mut depth = 0i32;
    let mut first_on_line = true;
    // (line start, is attribute, is markdown)
    let mut starts: Vec<(usize, bool, bool)> = vec![];
    let mut previous_markdown_line = None;
    for token in &tokens {
        let text = token.text(source);
        match token.kind {
            Kind::Newline => {
                first_on_line = true;
                continue;
            }
            Kind::Trivia if text.starts_with("//!") => {
                let line = line_start(source, token.span.start);
                if first_on_line && depth == 0 && previous_markdown_line != Some(line) {
                    starts.push((line, false, true));
                }
                let tail = &source[token.span.end..];
                let eol = if tail.starts_with("\r\n") {
                    2
                } else if tail.starts_with('\n') || tail.starts_with('\r') {
                    1
                } else {
                    0
                };
                let next = token.span.end + eol;
                previous_markdown_line = Some(next);
                first_on_line = false;
                continue;
            }
            Kind::Trivia | Kind::Eof => continue,
            _ => {}
        }
        if first_on_line && depth == 0 && (ITEMS.contains(&text) || text == "@") {
            starts.push((line_start(source, token.span.start), text == "@", false));
        }
        first_on_line = false;
        if token.kind == Kind::Symbol {
            match text {
                "{" | "(" | "[" => depth += 1,
                "}" | ")" | "]" => depth = (depth - 1).max(0),
                _ => {}
            }
        }
    }
    // An attribute line belongs to the declaration below it.
    let mut merged: Vec<(usize, bool)> = vec![];
    let mut after_attribute = false;
    for (line, attribute, markdown) in starts {
        if !after_attribute || markdown {
            merged.push((line, markdown));
        }
        after_attribute = attribute;
    }
    // Comment lines directly above a declaration travel with it.
    let mut bounds = vec![];
    let mut floor = 0;
    for (index, &(line, markdown)) in merged.iter().enumerate() {
        let mut start = line;
        if !markdown {
            while start > floor {
                let above = line_start(source, start - 1);
                let text = source[above..start].trim();
                if text.starts_with("//") && !text.starts_with("//!") {
                    start = above;
                } else {
                    break;
                }
            }
        }
        bounds.push((if index == 0 { 0 } else { start }, markdown));
        floor = line;
    }
    if bounds.is_empty() && !source.is_empty() {
        bounds.push((0, false));
    }
    bounds.dedup_by_key(|b| b.0);
    let mut segments = vec![];
    for (i, &(start, markdown)) in bounds.iter().enumerate() {
        let end = bounds.get(i + 1).map_or(source.len(), |b| b.0);
        let text = source[start..end].to_owned();
        let part = classify(&text, markdown);
        segments.push(Segment { part, text });
    }
    Ok(segments)
}

/// Classify one segment of the working copy on its own.
pub(crate) fn segment(text: &str) -> Segment {
    let markdown = text.trim_start().starts_with("//!");
    Segment {
        part: classify(text, markdown),
        text: text.to_owned(),
    }
}

fn classify(text: &str, markdown: bool) -> Part {
    let Ok(tokens) = lex(text) else {
        return Part::Code;
    };
    let mut words = tokens
        .iter()
        .filter(|t| !matches!(t.kind, Kind::Trivia | Kind::Newline | Kind::Eof))
        .peekable();
    if markdown && words.peek().is_none() {
        return Part::Markdown;
    }
    let mut depth = 0;
    while let Some(token) = words.next() {
        let word = token.text(text);
        match word {
            // Skip attributes such as @inline or @memo(…).
            "@" => {
                words.next();
                if words.peek().is_some_and(|t| t.text(text) == "(") {
                    for t in words.by_ref() {
                        match t.text(text) {
                            "(" => depth += 1,
                            ")" => {
                                depth -= 1;
                                if depth == 0 {
                                    break;
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
            "pub" | "async" | "ghost" => {}
            "fn" => {
                return match words.next().and_then(|t| t.identifier(text)) {
                    Some(name) => Part::Cell(name),
                    None => Part::Code,
                };
            }
            _ => return if markdown { Part::Markdown } else { Part::Code },
        }
    }
    if markdown { Part::Markdown } else { Part::Code }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn segments_round_trip_and_keep_comments_with_cells() {
        let source = "//! # Title\n//! text\n\nimport std.ui as ui\n\n// helper note\n/// The base.\nfn base() -> Int { 20 }\n\n@inline\nfn twice() -> Int {\n  base() * 2\n}\n// trailing\n";
        let segments = split(source).unwrap();
        assert_eq!(
            segments.iter().map(|s| s.text.as_str()).collect::<String>(),
            source
        );
        let parts: Vec<_> = segments.iter().map(|s| s.part.clone()).collect();
        assert_eq!(
            parts,
            [
                Part::Markdown,
                Part::Code,
                Part::Cell("base".into()),
                Part::Cell("twice".into())
            ]
        );
        assert_eq!(segments[0].markdown().unwrap(), "# Title\ntext");
        assert_eq!(segments[2].markdown().unwrap(), "The base.");
        assert!(segments[2].text.starts_with("// helper note\n"));
        assert_eq!(
            segments[2].code(),
            "// helper note\nfn base() -> Int { 20 }"
        );
        assert!(segments[3].text.starts_with("@inline\n"));
    }

    #[test]
    fn nested_items_and_strings_do_not_split() {
        let source = "fn a() -> String {\n  \"fn b\"\n}\nfn c() -> Int {\n  let f = fn(x: Int) { x }\n  f(1)\n}\n";
        let segments = split(source).unwrap();
        assert_eq!(segments.len(), 2);
        assert!(split("fn a() -> String { \"unterminated }").is_err());
        assert!(split("").unwrap().is_empty());
    }
}
