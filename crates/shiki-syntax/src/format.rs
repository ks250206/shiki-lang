//! Formatting preserves the spelling of every token, including comments.
//! Existing line breaks can terminate statements, so never join two lines.
use super::{Diagnostic, Fallible, Kind, Span, Token, lex, module_info};

fn significant<'a>(tokens: &'a [Token], source: &'a str) -> impl Iterator<Item = &'a str> {
    tokens
        .iter()
        .map(|t| t.text(source))
        .filter(|s| !s.trim().is_empty())
}

/// A loop label such as `'outer` (a character literal also ends with `'`).
fn label(word: &str) -> bool {
    word.len() > 1 && word.starts_with('\'') && !word.ends_with('\'')
}

fn needs_space(prev: &str, current: &str, prefix: bool, binding: bool) -> bool {
    // `n @ pattern` binds; `@derive` starts an attribute (ADR 0118).
    if binding {
        return true;
    }
    if prefix
        || matches!(prev, "" | "(" | "[" | "." | "@" | "..<" | "..=")
        || (prev == ".." && current != "}")
        || matches!(
            current,
            ")" | "]" | "." | "," | ";" | ":" | "?" | "..<" | "..="
        )
        || (current == "!" && !unary(prev))
        || (prev == "{" && current == "}")
    {
        return false;
    }
    if matches!(current, "(" | "[") {
        // `"text"[1..<3]` and `r#"text"#[1..<3]` slice a string literal (#216, #409).
        return !matches!(prev, ")" | "]" | "?" | "}")
            && !(current == "["
                && (prev.ends_with('"') || (prev.starts_with('r') && prev.ends_with('#'))))
            && (matches!(
                prev,
                "let"
                    | "for"
                    | "if"
                    | "while"
                    | "in"
                    | "break"
                    | "return"
                    | "yield"
                    | "await"
                    | "assert"
                    | "match"
                    | "requires"
                    | "ensures"
                    | "invariant"
                    | "decreases"
            ) || label(prev)
                || prev
                    .chars()
                    .last()
                    .is_none_or(|c| !unicode_ident::is_xid_continue(c)));
    }
    true
}

fn unary(prev: &str) -> bool {
    // `break 'outer -1`: an operand follows a label.
    label(prev)
        || matches!(
            prev,
            "" | "("
                | "["
                | "{"
                | ","
                | ";"
                | ":"
                | "="
                | "+"
                | "-"
                | "*"
                | "**"
                | "/"
                | "%"
                | "!"
                | "~"
                | "&&"
                | "||"
                | "|"
                | "&"
                | "^"
                | "=="
                | "!="
                | "<"
                | ">"
                | "<="
                | ">="
                | "<<"
                | ">>"
                | "+="
                | "-="
                | "*="
                | "/="
                | "%="
                | ".."
                | "..<"
                | "..="
                | "|>"
                | "=>"
                | "==>"
                | "if"
                | "while"
                | "break"
                | "return"
                | "yield"
                | "in"
                | "match"
                | "assert"
                | "requires"
                | "ensures"
                | "invariant"
                | "decreases"
        )
}

/// A binary operator that leaves its expression open at the end of a line:
/// the next line continues it and is indented one more level.
fn continues(code: &str, before: &str) -> bool {
    matches!(
        code,
        "+" | "-"
            | "*"
            | "**"
            | "/"
            | "%"
            | "&&"
            | "||"
            | "&"
            | "|"
            | "^"
            | "=="
            | "!="
            | "<"
            | ">"
            | "<="
            | ">="
            | "<<"
            | ">>"
            | "|>"
            | "==>"
    ) && !(code == "*" && before == ".")
}

/// The parentheses of `(await f())?`, now written `await f()?` (#252):
/// a `(` in operand position whose contents are `await` and a postfix
/// chain on one line, closed by a `)` that a `?` follows directly.
fn redundant_await_parens(tokens: &[Token], source: &str) -> std::collections::HashSet<usize> {
    let code = |i: usize| tokens[i].kind != Kind::Trivia && tokens[i].kind != Kind::Newline;
    let mut dropped = std::collections::HashSet::new();
    let mut previous = "";
    for (i, token) in tokens.iter().enumerate() {
        if !code(i) {
            continue;
        }
        let word = token.text(source);
        let before = std::mem::replace(&mut previous, word);
        if word != "(" || !unary(before) || label(before) {
            continue;
        }
        let mut rest = (i + 1..tokens.len()).filter(|&j| tokens[j].kind != Kind::Trivia);
        if rest
            .next()
            .is_none_or(|j| tokens[j].text(source) != "await")
            || rest
                .clone()
                .next()
                .is_none_or(|j| tokens[j].kind != Kind::Ident)
        {
            continue;
        }
        let mut depth = 0usize;
        let mut close = None;
        for j in rest {
            let t = tokens[j];
            let text = t.text(source);
            match text {
                "(" | "[" => depth += 1,
                ")" | "]" if depth > 0 => depth -= 1,
                ")" => {
                    close = Some(j);
                    break;
                }
                _ if depth > 0 => {}
                "." => {}
                _ if matches!(t.kind, Kind::Ident | Kind::Int) => {}
                _ => break,
            }
        }
        let Some(close) = close else { continue };
        if tokens[close + 1..]
            .iter()
            .find(|t| t.kind != Kind::Trivia)
            .is_some_and(|t| t.text(source) == "?")
        {
            dropped.insert(i);
            dropped.insert(close);
        }
    }
    dropped
}

/// The same formatter is used by the native CLI, language server and WASI.
pub fn format_source(source: &str) -> Fallible<String> {
    module_info(source)?;
    let source = source.strip_prefix('\u{feff}').unwrap_or(source);
    let tokens = lex(source)?;
    let dropped = redundant_await_parens(&tokens, source);
    let mut formatted = String::new();
    let mut prev = "";
    let mut prefix = false;
    let mut breaks = 0usize;
    let mut stack = vec![];
    let mut last_comment = false;
    let mut after_statement = false;
    let mut record = false;
    let mut code = "";
    // The code token before `code`.
    let mut before = "";
    // The first code token of the current line, and whether the formatter
    // is inside the braces of `import a.{X, Y}` (#216).
    let mut line_head = "";
    let mut selection = false;
    // The last token was the `@` of a `name @ pattern` binding.
    let mut binding = false;
    // The indentation level of the current line. A bracket indents its
    // contents one level past the line that opens it, however many brackets
    // that line opens (#252).
    let mut line_indent = 0usize;
    for (index, token) in tokens.iter().enumerate() {
        if dropped.contains(&index) {
            continue;
        }
        let word = token.text(source);
        match token.kind {
            Kind::Eof => break,
            Kind::Newline => {
                breaks += 1;
                continue;
            }
            Kind::Trivia if word.trim().is_empty() => continue,
            _ => {}
        }
        let comment = token.kind == Kind::Trivia;
        if !comment && (breaks > 0 || formatted.is_empty()) {
            line_head = word;
        }
        // `pub import a.{X}` re-exports (ADR 0167).
        if line_head == "pub" && word == "import" && prev == "pub" {
            line_head = word;
        }
        let tight = selection && (prev == "{" || word == "}");
        if word == "{" && prev == "." && line_head == "import" {
            selection = true;
        } else if word == "}" {
            selection = false;
        }
        if stack.is_empty() && !comment && word == "struct" {
            record = true;
        } else if stack.is_empty()
            && !comment
            && matches!(
                word,
                "fn" | "async"
                    | "generator"
                    | "enum"
                    | "trait"
                    | "impl"
                    | "const"
                    | "type"
                    | "newtype"
                    | "effect"
                    | "macro"
                    | "ghost"
                    | "lemma"
                    | "theorem"
                    | "axiom"
                    | "extern"
                    | "import"
                    | "@"
            )
        {
            record = false;
        }
        if word == "}" && stack.len() == 1 {
            record = false;
        }
        // The level of the line that opened the bracket `word` closes.
        let mut closed = None;
        if matches!(word, "}" | "]" | ")") {
            if let Some((_, multiline, inner)) = stack.pop() {
                if multiline && word == "}" {
                    breaks = breaks.max(1);
                }
                closed = Some(inner - 1);
            }
        } else if prev == "{"
            && (matches!(
                word,
                "let" | "assert" | "while" | "loop" | "for" | "return" | "yield" | "defer"
            ) || token.kind == Kind::Label && code != "break" && code != "continue")
        {
            breaks = breaks.max(1);
        }
        if after_statement && !comment && word != "}" {
            breaks = breaks.max(1);
        }
        if !formatted.is_empty() {
            if breaks > 0 {
                formatted.push_str(if breaks > 1 { "\n\n" } else { "\n" });
                // A comment line is indented like the code line it precedes.
                let lead = if comment {
                    tokens[index + 1..]
                        .iter()
                        .find(|t| {
                            !matches!(t.kind, Kind::Newline | Kind::Trivia) || t.kind == Kind::Eof
                        })
                        .map_or("", |t| t.text(source))
                } else {
                    word
                };
                let extra = usize::from(
                    (matches!(
                        lead,
                        "requires" | "ensures" | "invariant" | "decreases" | "."
                    ) && !(record && stack.len() == 1 && lead == "invariant"))
                        || continues(code, before),
                );
                let base = closed.unwrap_or_else(|| stack.last().map_or(0, |&(.., inner)| inner));
                line_indent = base + extra;
                formatted.push_str(&"  ".repeat(line_indent));
            } else if comment
                || (last_comment && !matches!(word, ")" | "]" | "," | ";"))
                || (!tight
                    && ((word == "?" && unary(code)) || needs_space(prev, word, prefix, binding)))
            {
                formatted.push(' ');
            }
        }
        if breaks > 0
            && let Some((_, open, _)) = stack.last_mut()
        {
            *open = true;
        }
        if matches!(word, "{" | "(" | "[") {
            stack.push((word, false, line_indent + 1));
        }
        if !comment {
            binding = word == "@"
                && breaks == 0
                && code != "pub"
                && code
                    .chars()
                    .last()
                    .is_some_and(unicode_ident::is_xid_continue);
            after_statement = word == ";";
            let in_group = stack.last().is_some_and(|&(delim, ..)| delim != "{");
            prefix = matches!(word, "!" | "~")
                || (matches!(word, "-" | "?") && (unary(code) || (breaks > 0 && !in_group)));
            before = code;
            code = word;
        }
        formatted.push_str(word);
        last_comment = comment;
        prev = word;
        breaks = 0;
    }
    if !formatted.is_empty() {
        formatted.push('\n');
    }
    // Fail closed on accidental token fusion, including a new multi-byte operator.
    let result = lex(&formatted)?;
    let kept: Vec<Token> = tokens
        .iter()
        .enumerate()
        .filter(|(i, _)| !dropped.contains(i))
        .map(|(_, t)| *t)
        .collect();
    if !significant(&kept, source).eq(significant(&result, &formatted)) {
        return Err(Diagnostic::new(
            "SHK-F001",
            Span::default(),
            "formatting would change tokens",
        ));
    }
    module_info(&formatted)?;
    Ok(formatted)
}
