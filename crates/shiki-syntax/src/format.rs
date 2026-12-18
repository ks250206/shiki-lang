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

fn needs_space(
    prev: &str,
    current: &str,
    prefix: bool,
    binding: bool,
    str_prefix_dots: bool,
    infix_is: bool,
) -> bool {
    // `n @ pattern` binds; `@derive` starts an attribute (ADR 0118).
    if binding {
        return true;
    }
    if prefix
        || matches!(prev, "" | "(" | "[" | "." | "@" | "..<" | "..=")
        || (prev == ".." && current != "}" && !str_prefix_dots)
        || (current == "." && !unary(prev) && !infix_is)
        || matches!(current, ")" | "]" | "," | ";" | ":" | "?" | "..<" | "..=")
        || (current == "!" && !unary(prev) && !infix_is)
        || (prev == "{" && current == "}")
    {
        return false;
    }
    if matches!(current, "(" | "[") {
        // `"text"[1..<3]` and `r#"text"#[1..<3]` slice a string literal (#216, #409).
        return !matches!(prev, ")" | "]" | "?" | "}")
            && !(current == "["
                && (prev.ends_with('"') || (prev.starts_with('r') && prev.ends_with('#'))))
            && (infix_is
                || matches!(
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
                )
                || label(prev)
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
fn continues(code: &str, before: &str, infix_is: bool) -> bool {
    (infix_is
        || matches!(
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
                | "in"
        ))
        && !(code == "*" && before == ".")
}

/// Whether token `index` sits inside the header of an `if`/`while`/`match`/`for`
/// statement at the current bracket depth, where a following `{` opens the body
/// rather than a block expression on the right-hand side of `??`.
fn in_condition_header(tokens: &[Token], index: usize, source: &str) -> bool {
    let mut depth = 0usize;
    for t in tokens[..index].iter().rev() {
        match t.kind {
            Kind::Trivia => continue,
            Kind::Newline if depth == 0 => return false,
            Kind::Newline => continue,
            _ => {}
        }
        match t.text(source) {
            ")" | "]" | "}" => depth += 1,
            "(" | "[" | "{" => {
                if depth == 0 {
                    return false;
                }
                depth -= 1;
            }
            ";" | "=>" if depth == 0 => return false,
            "if" | "while" | "match" | "for" if depth == 0 => return true,
            _ => {}
        }
    }
    false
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
    // State for binary `??` (1 = on first `?`, 2 = just emitted second `?`).
    let mut coalesce = 0u8;
    // State for `use ... <- ...` arrow (1 = on `<`, 2 = just emitted `-`).
    let mut use_arrow = 0u8;
    // Whether the most recent code token was the contextual infix `is` operator
    // (as opposed to a variable or field named `is`).
    let mut infix_is = false;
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
                "let"
                    | "assert"
                    | "while"
                    | "loop"
                    | "for"
                    | "return"
                    | "yield"
                    | "defer"
                    | "errdefer"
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
                    (matches!(lead, "requires" | "ensures" | "invariant" | "decreases")
                        && !(record && stack.len() == 1 && lead == "invariant"))
                        || (lead == "."
                            && !tokens[index + 1..]
                                .iter()
                                .find(|t| {
                                    !matches!(t.kind, Kind::Newline | Kind::Trivia)
                                        || t.kind == Kind::Eof
                                })
                                .is_some_and(|t| {
                                    t.kind == Kind::Ident
                                        && t.text(source).starts_with(char::is_uppercase)
                                }))
                        || continues(code, before, infix_is)
                        || coalesce == 2,
                );
                let base = closed.unwrap_or_else(|| stack.last().map_or(0, |&(.., inner)| inner));
                line_indent = base + extra;
                formatted.push_str(&"  ".repeat(line_indent));
            } else {
                let starts_coalesce = word == "?"
                    && coalesce == 0
                    && tokens.get(index + 1).is_some_and(|t1| {
                        t1.kind == Kind::Symbol
                            && t1.text(source) == "?"
                            && token.span.end == t1.span.start
                    })
                    && {
                        let t1 = tokens[index + 1];
                        let prev_end = tokens[..index]
                            .iter()
                            .rev()
                            .find(|t| !matches!(t.kind, Kind::Trivia | Kind::Newline))
                            .map_or(0, |t| t.span.end);
                        let spaced_before = prev_end < token.span.start;
                        let mut j = index + 2;
                        let mut crossed_newline = false;
                        let mut ok = true;
                        while let Some(t) = tokens.get(j) {
                            match t.kind {
                                Kind::Trivia => j += 1,
                                Kind::Newline => {
                                    if !spaced_before {
                                        ok = false;
                                        break;
                                    }
                                    crossed_newline = true;
                                    j += 1;
                                }
                                _ => break,
                            }
                        }
                        ok && tokens.get(j).is_some_and(|n| match n.kind {
                            Kind::Ident => !matches!(
                                n.text(source),
                                "else"
                                    | "as"
                                    | "is"
                                    | "in"
                                    | "where"
                                    | "requires"
                                    | "ensures"
                                    | "invariant"
                                    | "decreases"
                            ),
                            Kind::Int | Kind::Float | Kind::String | Kind::Char => true,
                            Kind::Symbol => match n.text(source) {
                                "!" | "~" => true,
                                "(" | "[" => spaced_before || n.span.start > t1.span.end,
                                "{" => !in_condition_header(&tokens, index, source),
                                "." => tokens.get(j + 1).is_some_and(|m| {
                                    m.kind == Kind::Ident
                                        && m.span.start == n.span.end
                                        && m.text(source).starts_with(char::is_uppercase)
                                }),
                                "-" => {
                                    spaced_before
                                        || crossed_newline
                                        || tokens.get(j + 1).is_some_and(|m| {
                                            m.kind != Kind::Trivia
                                                && m.kind != Kind::Newline
                                                && m.span.start == n.span.end
                                        })
                                }
                                _ => false,
                            },
                            _ => false,
                        })
                    };
                if starts_coalesce {
                    coalesce = 1;
                }
                let starts_use_arrow = !comment
                    && word == "<"
                    && line_head == "use"
                    && tokens.get(index + 1).is_some_and(|n| {
                        n.kind == Kind::Symbol
                            && n.text(source) == "-"
                            && n.span.start == token.span.end
                    });
                if starts_use_arrow {
                    use_arrow = 1;
                }
                let str_prefix_dots = prev == ".."
                    && (before.ends_with('"')
                        || (before.starts_with('r') && before.ends_with('#')));
                if comment
                    || (last_comment && !matches!(word, ")" | "]" | "," | ";"))
                    || starts_coalesce
                    || starts_use_arrow
                    || (coalesce == 2 && !matches!(word, ")" | "]" | "," | ";"))
                    || (use_arrow == 2 && !matches!(word, ")" | "]" | "," | ";"))
                    || (!tight
                        && !(coalesce == 1 && prev == "?")
                        && !(use_arrow == 1 && prev == "<")
                        && ((word == "?" && (unary(code) || infix_is))
                            || needs_space(
                                prev,
                                word,
                                prefix,
                                binding,
                                str_prefix_dots,
                                infix_is && !last_comment,
                            )))
                {
                    formatted.push(' ');
                }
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
            let after_coalesce = coalesce == 2;
            let after_use_arrow = use_arrow == 2;
            let closing_use_arrow = use_arrow == 1 && word == "-" && prev == "<";
            prefix = matches!(word, "!" | "~")
                || (!closing_use_arrow
                    && matches!(word, "-" | "?")
                    && (unary(code)
                        || infix_is
                        || after_coalesce
                        || after_use_arrow
                        || (breaks > 0 && !in_group)));
            if coalesce == 1 && word == "?" && prev == "?" {
                coalesce = 2;
            } else if coalesce == 2 {
                coalesce = 0;
            }
            if closing_use_arrow {
                use_arrow = 2;
            } else if use_arrow == 2 {
                use_arrow = 0;
            }
            infix_is = word == "is"
                && breaks == 0
                && !unary(code)
                && !matches!(
                    code,
                    "." | "let"
                        | "mut"
                        | "fn"
                        | "struct"
                        | "enum"
                        | "const"
                        | "type"
                        | "for"
                        | "pub"
                );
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
