//! Leave the parts of the runtime out of a TypeScript package that nothing in
//! it names (#1139). A single-file module keeps the whole runtime, whose lines
//! Stage 2 also counts (ADR 0298).
//!
//! The runtime is one declaration after another, each at the start of a line,
//! so no JavaScript parser is needed. Every word outside a `//` line counts as
//! a use, unless it is clearly the text of a string: the runtime never looks up
//! its own names by a string. That can only keep too much. A test checks that
//! the pieces cover the runtime.
use std::collections::{HashMap, HashSet};

/// The functions whose `switch` selects a `case` by a word that is always
/// written out as a string somewhere: the first of a type descriptor for the
/// conversions at the boundary, and the name of a trait hook. So a case is
/// left out if no string has its label.
const CONVERSIONS: [&str; 3] = ["fromJS", "toJS", "builtinHook"];

/// Lines of the runtime that are kept or left out together.
#[derive(Default)]
struct Piece<'a> {
    /// The top-level declaration that this belongs to.
    owner: usize,
    text: String,
    names: Vec<&'a str>,
    words: HashSet<&'a str>,
    strings: HashSet<&'a str>,
    /// Of a case in a conversion. Empty for any other piece.
    labels: Vec<&'a str>,
}

fn name_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '$')
}

/// The names in a line, except those of properties (`x.name`) and the text of
/// messages. Where other quotes, a template, an escape or a slash (perhaps a
/// regular expression) could hide a `"`, words in strings count too.
fn words(line: &str) -> impl Iterator<Item = &str> {
    let plain = !line.contains(['\'', '`', '\\', '/'])
        && !line.contains("${")
        && line.matches('"').count().is_multiple_of(2);
    line.split('"')
        .enumerate()
        .filter(move |(i, _)| !plain || i % 2 == 0)
        .flat_map(|(_, part)| code_words(part))
}

fn code_words(line: &str) -> impl Iterator<Item = &str> {
    let mut last = 0;
    line.split(|c| !name_char(c)).filter(move |word| {
        let at = last;
        last += word.len();
        // One separator, which can have several bytes.
        last += line[last..].chars().next().map_or(0, char::len_utf8);
        let before = &line[..at];
        !word.is_empty() && (!before.ends_with('.') || before.ends_with("..."))
    })
}

/// The quoted words in a line. `@add#F64` is the hook `@add`.
fn strings(line: &str) -> impl Iterator<Item = &str> {
    line.split(['"', '\''])
        .skip(1)
        .map(|s| s.split('#').next().unwrap_or(s))
}

fn comment(line: &str) -> bool {
    line.trim_start().starts_with("//")
}

/// The rest of `text` after a string, template, comment or regular expression
/// at its start, or `None` if it starts with code. `value` is whether a value
/// ends just before, so that a slash divides.
fn skip_literal(text: &str, value: bool) -> Option<&str> {
    let end = |mark: &str| text[2..].find(mark).map_or(text.len(), |i| i + 2);
    if text.starts_with("//") {
        return Some(&text[end("\n")..]);
    }
    if text.starts_with("/*") {
        return Some(&text[(end("*/") + 2).min(text.len())..]);
    }
    let quote = text.chars().next()?;
    if !(matches!(quote, '"' | '\'' | '`') || quote == '/' && !value) {
        return None;
    }
    let mut rest = &text[1..];
    // A slash in a class does not end a regular expression.
    let mut class = false;
    while let Some(c) = rest.chars().next() {
        if quote == '`' && rest.starts_with("${") {
            rest = skip_group(&rest[1..]);
            continue;
        }
        rest = &rest[c.len_utf8()..];
        match c {
            '\\' => rest = &rest[rest.chars().next().map_or(0, char::len_utf8)..],
            '[' if quote == '/' => class = true,
            ']' if quote == '/' => class = false,
            c if c == quote && !class => break,
            _ => {}
        }
    }
    Some(rest)
}

/// The code in `text` one step at a time: a name or number, or one character.
/// Literals, comments and spaces are left out.
struct Code<'a> {
    rest: &'a str,
    value: bool,
}

impl<'a> Iterator for Code<'a> {
    type Item = &'a str;

    fn next(&mut self) -> Option<&'a str> {
        loop {
            self.rest = self.rest.trim_start();
            let Some(rest) = skip_literal(self.rest, self.value) else {
                break;
            };
            // Comments leave it as it was.
            self.value |= !(self.rest.starts_with("//") || self.rest.starts_with("/*"));
            self.rest = rest;
        }
        let first = self.rest.chars().next()?;
        let end = if name_char(first) {
            self.rest.find(|c| !name_char(c)).unwrap_or(self.rest.len())
        } else {
            first.len_utf8()
        };
        let (token, rest) = self.rest.split_at(end);
        self.rest = rest;
        self.value = matches!(token, ")" | "]" | "}")
            || name_char(first) && !matches!(token, "return" | "typeof" | "case" | "in" | "of");
        Some(token)
    }
}

fn code(rest: &str) -> Code<'_> {
    Code { rest, value: false }
}

fn nesting(token: &str) -> isize {
    match token {
        "(" | "[" | "{" => 1,
        ")" | "]" | "}" => -1,
        _ => 0,
    }
}

/// The rest of `text` after the brackets that open at its start.
fn skip_group(text: &str) -> &str {
    let mut tokens = code(text);
    let mut depth = 0;
    for token in tokens.by_ref() {
        depth += nesting(token);
        if depth == 0 {
            break;
        }
    }
    tokens.rest
}

/// The names that `text`, one or more whole declarations, declares.
fn declared(text: &str) -> Vec<&str> {
    let mut names = vec![];
    let mut tokens = code(text);
    while let Some(token) = tokens.next() {
        match token {
            "async" => {}
            "function" | "class" => {
                names.extend(tokens.by_ref().find(|token| *token != "*"));
                // The body has no top-level names.
                break;
            }
            "const" | "let" | "var" => {
                let mut depth = 0;
                // Between a comma, or the keyword, and an initializer.
                let mut target = true;
                for token in tokens.by_ref() {
                    depth += nesting(token);
                    match token {
                        ";" if depth == 0 => break,
                        "," if depth == 0 => target = true,
                        "=" if depth == 0 => target = false,
                        // All names in a pattern. A key or a default value is
                        // a word too many, which is harmless.
                        _ if target && token.starts_with(name_char) => names.push(token),
                        _ => {}
                    }
                }
            }
            _ => break,
        }
    }
    names
}

fn labels(line: &str) -> Vec<&str> {
    let mut found = vec![];
    let mut rest = line.trim_start();
    while let Some((label, after)) = rest
        .strip_prefix("case \"")
        .and_then(|rest| rest.split_once("\":"))
    {
        found.push(label);
        rest = after.trim_start();
    }
    found
}

fn pieces(runtime: &str) -> Vec<Piece<'_>> {
    let mut found: Vec<Piece> = vec![];
    // Where each declaration starts, with its index.
    let mut starts = vec![];
    let mut at = 0;
    // Comments at the start of a line belong to what follows.
    let mut comments = String::new();
    let mut owner = 0;
    let mut conversion = false;
    for line in runtime.split_inclusive('\n') {
        let start = at;
        at += line.len();
        if line.starts_with("//") {
            comments.push_str(line);
            continue;
        }
        let first = line.chars().next().unwrap_or('\n');
        if found.is_empty() || !(first.is_whitespace() || "})]".contains(first)) {
            owner = found.len();
            starts.push((start, owner));
            conversion = line
                .strip_prefix("function ")
                .and_then(|rest| rest.split_once('('))
                .is_some_and(|(name, _)| CONVERSIONS.contains(&name));
            found.push(Piece {
                owner,
                ..Piece::default()
            });
        } else if conversion && (line.starts_with("    case ") || line == "  }\n") {
            found.push(Piece {
                owner,
                labels: labels(line),
                ..Piece::default()
            });
        }
        let piece = found.last_mut().expect("a declaration");
        piece.text.push_str(&std::mem::take(&mut comments));
        piece.text.push_str(line);
        if !comment(line) {
            piece.words.extend(words(line));
            // A case does not name itself.
            if labels(line).is_empty() {
                piece.strings.extend(strings(line));
            }
        }
    }
    if let Some(last) = found.last_mut() {
        last.text.push_str(&comments);
    }
    let ends = starts.iter().skip(1).map(|(start, _)| *start);
    for (&(start, owner), end) in starts.iter().zip(ends.chain([runtime.len()])) {
        found[owner].names = declared(&runtime[start..end]);
    }
    found
}

/// The part of `runtime` that `program`, the code after it, can reach.
pub(super) fn runtime(runtime: &str, program: &str) -> String {
    let pieces = pieces(runtime);
    let mut declarations: HashMap<&str, Vec<usize>> = HashMap::new();
    // The conversions' other pieces are kept with their declaration.
    let mut parts: HashMap<usize, Vec<usize>> = HashMap::new();
    // Statements such as a loop that fills a table are kept with the table.
    let mut statements = vec![];
    for (i, piece) in pieces.iter().enumerate() {
        for name in &piece.names {
            declarations.entry(name).or_default().push(i);
        }
        if piece.owner != i {
            parts.entry(piece.owner).or_default().push(i);
        } else if piece.names.is_empty() {
            statements.push(i);
        }
    }
    let state = |name: &str| {
        declarations.get(name).is_some_and(|found| {
            found.iter().any(|&i| {
                let mut lines = pieces[i].text.lines().filter(|line| !comment(line));
                lines.next().is_some_and(|line| {
                    ["const ", "let ", "var "]
                        .iter()
                        .any(|k| line.starts_with(k))
                })
            })
        })
    };
    let mut kept = vec![false; pieces.len()];
    let mut seen: HashSet<&str> = HashSet::new();
    let mut quoted: HashSet<&str> = HashSet::new();
    let mut queue: Vec<&str> = vec![];
    for line in program.lines().filter(|line| !comment(line)) {
        queue.extend(words(line));
        quoted.extend(strings(line));
    }
    loop {
        let mut added = vec![];
        while let Some(word) = queue.pop() {
            if !seen.insert(word) {
                continue;
            }
            added.extend(declarations.get(word).into_iter().flatten().copied());
            if state(word) {
                let uses = |&&i: &&usize| pieces[i].words.contains(word);
                added.extend(statements.iter().filter(uses).copied());
            }
        }
        for (&owner, parts) in &parts {
            let wanted = |&&i: &&usize| {
                let labels = &pieces[i].labels;
                labels.is_empty() || labels.iter().any(|label| quoted.contains(label))
            };
            if kept[owner] || added.contains(&owner) {
                added.extend(parts.iter().filter(wanted).copied());
            }
        }
        added.retain(|&i| !std::mem::replace(&mut kept[i], true));
        if added.is_empty() {
            break;
        }
        for i in added {
            queue.extend(&pieces[i].words);
            quoted.extend(&pieces[i].strings);
        }
    }
    let mut out = String::new();
    for (piece, kept) in pieces.iter().zip(kept) {
        if kept {
            out.push_str(&piece.text);
        } else if piece.text.contains("Copyright") {
            // The notice of a file precedes its first declaration only.
            let notice = piece.text.split_inclusive('\n');
            out.extend(notice.take_while(|line| comment(line)));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::super::RUNTIME;
    use super::*;

    #[test]
    fn pieces_cover_the_runtime() {
        let pieces = pieces(&RUNTIME);
        let text: String = pieces.iter().map(|p| p.text.as_str()).collect();
        assert!(text == *RUNTIME);
        // The names of all declarations, and no name twice.
        let mut names = HashSet::new();
        for piece in &pieces {
            for name in &piece.names {
                assert!(!name.is_empty() && names.insert(*name), "{name}");
            }
        }
        // Of several in one declaration, and of those over several lines.
        for name in [
            "hexPairs",
            "hexValues",
            "FM_INV_PIO2",
            "FM_PIO2_1",
            "FM_PIO2_1T",
            "FM_PIO2_2",
            "FM_PIO2_2T",
            "FM_PIO2_3",
            "FM_PIO2_3T",
            "FM_TO_INT",
            "FM_PIO2_LO",
            "FM_LN2_LO",
            "FM_INVLN2",
        ] {
            assert!(names.contains(name), "{name}");
        }
        for line in RUNTIME.lines() {
            let mut rest = line.strip_prefix("async ").unwrap_or(line).split(' ');
            if matches!(
                rest.next(),
                Some("function" | "function*" | "class" | "const" | "let" | "var")
            ) {
                let name = rest.next().unwrap().trim_start_matches('*');
                let name = &name[..name.find(|c| !name_char(c)).unwrap_or(name.len())];
                assert!(names.contains(name), "{line}");
            }
        }
        // A case that another one falls into cannot be left out by itself.
        for owner in CONVERSIONS {
            let owner = pieces.iter().position(|p| p.names == [owner]).unwrap();
            let cases: Vec<_> = pieces
                .iter()
                .filter(|p| p.owner == owner && !p.labels.is_empty())
                .collect();
            assert!(cases.len() > 8);
            for case in &cases[..cases.len() - 1] {
                let code: Vec<_> = case.text.trim_end().lines().collect();
                if code[0].contains("\": return ") {
                    continue;
                }
                // The rest of a long expression is deeper than its statement.
                let last = code
                    .iter()
                    .rev()
                    .find(|line| {
                        !line.trim().trim_matches(['}', ';']).is_empty()
                            && !line.starts_with("       ")
                    })
                    .unwrap();
                assert!(
                    ["return", "break"].iter().any(|exit| last.contains(exit)),
                    "{}",
                    case.text
                );
            }
        }
    }

    #[test]
    fn declarations_name_every_binding() {
        for (source, names) in [
            ("const a = 1, b = 2;\n", "a b"),
            ("let a, b = f(1, 2), c;\n", "a b c"),
            (
                "var a = [1, 2], b = { x: 1, y: [3] }, c = (4, 5);\n",
                "a b c",
            ),
            (
                "const a = 1.5e-3,\n  // c = 3,\n  b = 2, /* d = 4, */\n  e = 5;\n",
                "a b e",
            ),
            (
                "const a = \", x = 1\", b = ', y', c = `, z ${f(`,`, { w: 1 })}, v`, d = 1;\n",
                "a b c d",
            ),
            (
                "const a = '\\'', b = /[/,\"]\\/,/g, c = x / 2, d = y / 3;\n",
                "a b c d",
            ),
            (
                "const a = (x, y) => { let z = 1, w; return x < y; }, b = 2;\n",
                "a b",
            ),
            ("const a = x => x, b = a == 1;\n", "a b"),
            (
                "const [a, b,\n  c] = f(1, 2), { d, ...e } = g;\n",
                "a b c d e",
            ),
            ("let a = 1; let b = 2, c = 3;\n", "a b c"),
            ("async function* f(a, b = 1) { const c = 1, d = 2; }\n", "f"),
            ("class A extends B { x = 1; }\n", "A"),
            ("for (let i = 0, j = 1; i < 4; i++) t.push(i);\n", ""),
        ] {
            assert_eq!(declared(source).join(" "), names, "{source}");
        }
    }

    #[test]
    fn keeps_a_declaration_for_each_of_its_names() {
        let two = "const a = 1, b = 2;\n";
        for name in ["a", "b"] {
            assert_eq!(runtime(two, name), two);
        }
        assert_eq!(runtime(two, "c"), "");
        let lines = "const a = f(1, 2), b = 2,\n  c = [3,\n    4], d = 5;\nfunction f(x, y) { return x; }\nconst z = 1;\n";
        for name in ["a", "b", "c", "d"] {
            assert_eq!(runtime(lines, name), lines.replace("const z = 1;\n", ""));
        }
        // The loop that fills a table belongs to its second name, too.
        let table = "const a = [], b = [];\nfor (let i = 0; i < 4; i++) b.push(i);\n";
        assert_eq!(runtime(table, "b"), table);
        for (name, line) in [
            ("hexValues", "const hexPairs = [], hexValues = "),
            ("FM_PIO2_1", "const FM_INV_PIO2 = "),
            ("FM_TO_INT", "const FM_INV_PIO2 = "),
            ("FM_PIO2_LO", "const FM_PIO2_HI = "),
            ("FM_INVLN2", "const FM_LN2_HI = "),
        ] {
            let kept = runtime(&RUNTIME, name);
            assert!(kept.contains(line), "{name}");
            assert!(kept.len() < 4_000, "{name} {}", kept.len());
        }
    }

    #[test]
    fn keeps_what_the_program_reaches() {
        let all = "\
// Copyright the authors.
const table = [];
for (let i = 0; i < 4; i++) table.push(i);
// Twice.
function twice(x) { return x + x; }
function lookup(i) {
  return twice(table[i]);
}
let count, limit = 1;
function fromJS(type, value) {
  switch (type[0]) {
    case \"map\": return twice(value);
    case \"set\": case \"array\":
      return lookup(value);
  }
  throw new TypeError(type);
}
";
        let kept = |program: &str| runtime(all, program);
        assert_eq!(
            kept("x.twice(1);\n// lookup"),
            "// Copyright the authors.\n"
        );
        assert_eq!(
            kept("f(...count)"),
            "// Copyright the authors.\nlet count, limit = 1;\n"
        );
        let map = kept("fromJS([\"map\"], 1)");
        assert!(map.contains("twice(x)") && !map.contains("table") && !map.contains("lookup"));
        assert!(map.contains("throw new TypeError(type);\n}\n"));
        let array = kept("fromJS([\"array\"], 1)");
        assert!(array.contains("table.push(i)") && !array.contains("\"map\""));
        assert_eq!(
            kept("fromJS(['map', 'set'])").len() + "let count, limit = 1;\n".len(),
            all.len()
        );
    }
}
