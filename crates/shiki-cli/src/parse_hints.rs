//! Hints for the messages of the frozen parser. `compiler/parser.shiki`
//! (`leading_operator`) writes the same text directly.
use shiki_syntax::{Diagnostic, Kind};

/// The binary operators that are no prefix operator as well.
const BINARY: &[&str] = &[
    "**", "*", "/", "%", "+", "<<", ">>", "&", "^", "|", "<", "<=", ">", ">=", "==", "!=", "&&",
    "||", "..<", "..=", "==>", "|>",
];

/// A line that starts with a binary operator cannot continue the complete
/// expression above it.
pub fn explain(mut d: Diagnostic, source: &str) -> Diagnostic {
    if d.code != "SHK-P001" || d.message != "expected expression" {
        return d;
    }
    let (tokens, _) = shiki_syntax::lex_recovering(source);
    let Some(at) = tokens
        .iter()
        .position(|t| t.span.start == d.span.start && t.kind == Kind::Symbol)
    else {
        return d;
    };
    let operator = tokens[at].text(source);
    let mut newline = false;
    let previous = tokens[..at].iter().rev().find(|t| {
        newline |= t.kind == Kind::Newline;
        !matches!(t.kind, Kind::Trivia | Kind::Newline)
    });
    if newline
        && BINARY.contains(&operator)
        && previous.is_some_and(|t| {
            let text = t.text(source);
            match t.kind {
                Kind::Symbol => matches!(text, ")" | "]" | "}" | "?"),
                Kind::Ident => {
                    matches!(text, "true" | "false") || !shiki_syntax::RESERVED.contains(&text)
                }
                _ => true,
            }
        })
    {
        d.message.push_str(&format!(
            "; '{operator}' cannot start a line, put it at the end of the previous line"
        ));
    }
    d
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(source: &str) -> String {
        let d = shiki_syntax::parse(source).unwrap_err();
        explain(d, source).message
    }

    #[test]
    fn a_leading_binary_operator_belongs_to_the_previous_line() {
        for operator in BINARY {
            for left in ["a", "1", "f(a)", "xs[0]", "\"s\"", "a // note\n"] {
                let source = format!("fn g() {{\n  let s = {left}\n    {operator} b\n}}\n");
                assert_eq!(
                    message(&source),
                    format!(
                        "expected expression; '{operator}' cannot start a line, put it at the end of the previous line"
                    ),
                    "{source}"
                );
            }
        }
    }

    #[test]
    fn an_f_string_is_a_complete_expression() {
        for left in ["f\"v={a}\"", "f\"{a}{a}\"", "f\"v\""] {
            let source = format!("fn g() {{\n  let s = {left}\n    + b\n}}\n");
            // The frozen parser has no f-strings. Its place is the same.
            let d = shiki_syntax::parse(&source.replace("f\"", " \"")).unwrap_err();
            assert_eq!(
                explain(d, &source).message,
                "expected expression; '+' cannot start a line, put it at the end of the previous line",
                "{source}"
            );
        }
    }

    #[test]
    fn other_missing_expressions_stay_as_they_are() {
        for source in [
            "fn g() {\n  + b\n}\n",
            "fn g() {\n  let s = a + * b\n}\n",
            "fn g() {\n  let s = a +\n    * b\n}\n",
        ] {
            assert_eq!(message(source), "expected expression", "{source}");
        }
        assert!(shiki_syntax::parse("fn g(a: Int) -> Int {\n  let s = a\n  -s\n}\n").is_ok());
        assert!(shiki_syntax::parse("fn g(a: Bool) -> Bool {\n  let s = a\n  !s\n}\n").is_ok());
    }
}
