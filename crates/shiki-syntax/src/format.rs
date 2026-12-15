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
        // `"text"[1..<3]` slices a string literal (#216).
        return !matches!(prev, ")" | "]" | "?" | "}")
            && !(current == "[" && prev.ends_with('"'))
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
    ) && !(code == "*" && before == ".")
}

/// The same formatter is used by the native CLI, language server and WASI.
pub fn format_source(source: &str) -> Fallible<String> {
    module_info(source)?;
    let source = source.strip_prefix('\u{feff}').unwrap_or(source);
    let tokens = lex(source)?;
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
    for (index, token) in tokens.iter().enumerate() {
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
        if word == "struct" && stack.is_empty() {
            record = true;
        }
        if word == "}" && stack.len() == 1 {
            record = false;
        }
        if matches!(word, "}" | "]" | ")") {
            if stack.pop().unwrap_or(false) && word == "}" {
                breaks = breaks.max(1);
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
                formatted.push_str(&"  ".repeat(stack.len() + extra));
            } else if comment
                || (last_comment && !matches!(word, ")" | "]" | "," | ";"))
                || (!tight
                    && ((word == "?" && unary(code)) || needs_space(prev, word, prefix, binding)))
            {
                formatted.push(' ');
            }
        }
        if breaks > 0
            && let Some(open) = stack.last_mut()
        {
            *open = true;
        }
        if matches!(word, "{" | "(" | "[") {
            stack.push(false);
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
            prefix = matches!(word, "!" | "~")
                || (matches!(word, "-" | "?") && (unary(code) || breaks > 0));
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
    if !significant(&tokens, source).eq(significant(&result, &formatted)) {
        return Err(Diagnostic::new(
            "SHK-F001",
            Span::default(),
            "formatting would change tokens",
        ));
    }
    module_info(&formatted)?;
    Ok(formatted)
}
