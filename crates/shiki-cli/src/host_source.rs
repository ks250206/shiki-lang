//! Adapt new syntax before the frozen Stage 0 parser sees a module (ADR 0321).
use shiki_syntax::{Kind, Token};
use std::hash::{DefaultHasher, Hash, Hasher};

pub fn prepare_host(path: &str, source: String, trace: bool) -> String {
    prepare_translated(path, source, trace, None)
}

pub fn prepare_translated(
    path: &str,
    source: String,
    trace: bool,
    original: Option<&str>,
) -> String {
    if !source.contains(".=") && !source.contains("dbg") && !source.contains("to_uppercase") {
        return source;
    }
    let mut input = parse(path, &source, trace);
    if trace
        && let Some(raw) = original
        && raw != source
    {
        // Argument binding keeps explicit arguments in evaluation order.
        // Pair the calls before and after lowering, so generated temporaries
        // and projection functions never become part of a trace label.
        let written = parse(path, raw, trace);
        let before = written.trace_order();
        let after = input.traces().collect::<Vec<_>>();
        if before.len() == after.len() {
            for (a, b) in before.into_iter().zip(after) {
                let args = written.arguments(a);
                if args.len() == input.arguments(b).len() {
                    input.labels.insert(b, (written.line(a), args));
                }
            }
        }
    }
    input.render(0, input.tokens.len(), 0, source.len(), 0)
}

fn parse<'a>(path: &'a str, source: &'a str, trace: bool) -> Input<'a> {
    let tokens: Vec<_> = shiki_syntax::lex_recovering(source)
        .0
        .into_iter()
        .filter(|t| !matches!(t.kind, Kind::Trivia | Kind::Newline))
        .collect();
    let mut stack = Vec::new();
    let mut pair = vec![0; tokens.len()];
    for (i, t) in tokens.iter().enumerate() {
        match t.text(source) {
            "(" | "[" | "{" => stack.push(i),
            ")" | "]" | "}" => {
                if let Some(open) = stack.pop() {
                    pair[open] = i;
                    pair[i] = open;
                }
            }
            _ => {}
        }
    }
    let mut hash = DefaultHasher::new();
    (path, source).hash(&mut hash);
    let id = hash.finish();
    Input {
        path,
        source,
        defines_uppercase: tokens
            .windows(2)
            .any(|w| w[0].text(source) == "fn" && w[1].text(source) == "to_uppercase"),
        tokens,
        pair,
        value: format!("__shiki_dbg_v{id:016x}"),
        trace,
        labels: Default::default(),
    }
}

struct Input<'a> {
    path: &'a str,
    source: &'a str,
    tokens: Vec<Token>,
    pair: Vec<usize>,
    value: String,
    trace: bool,
    defines_uppercase: bool,
    labels: std::collections::HashMap<usize, (usize, Vec<&'a str>)>,
}
impl<'a> Input<'a> {
    fn is_trace(&self, i: usize) -> bool {
        self.word(i) == "dbg"
            && (i == 0 || self.word(i - 1) != ".")
            && self.word(i + 1) == "!"
            && self.word(i + 2) == "("
            && self.pair[i + 2] > i + 2
    }

    fn traces(&self) -> impl Iterator<Item = usize> + '_ {
        (0..self.tokens.len()).filter(|&i| self.is_trace(i))
    }

    // arguments.normalize appends each default expression to the module
    // in a new helper. Move its labels too, including nested dbg! calls.
    fn trace_order(&self) -> Vec<usize> {
        let mut calls = self.traces().collect::<Vec<_>>();
        if calls.len() < 2 {
            return calls;
        }
        let mut defaults = Vec::new();
        for i in 0..self.tokens.len() {
            if self.word(i) != "fn" {
                continue;
            }
            let Some(open) = self.call_open(i + 1) else {
                continue;
            };
            let mut j = open + 1;
            while j < self.pair[open] {
                if self.word(j) == "=" {
                    let start = j + 1;
                    while j < self.pair[open] && self.word(j) != "," {
                        j = self.pair[j].max(j) + 1;
                    }
                    defaults.push(start..j);
                } else {
                    j = self.pair[j].max(j) + 1;
                }
            }
        }
        calls.sort_by_key(|i| defaults.iter().any(|range| range.contains(i)));
        calls
    }

    fn line(&self, i: usize) -> usize {
        self.source[..self.tokens[i].span.start]
            .bytes()
            .filter(|b| *b == b'\n')
            .count()
            + 1
    }

    fn arguments(&self, i: usize) -> Vec<&'a str> {
        let mut args = Vec::new();
        let close = self.pair[i + 2];
        let mut first = i + 3;
        let mut j = first;
        while j <= close {
            if j == close || self.word(j) == "," {
                if first < j {
                    args.push(
                        &self.source[self.tokens[first].span.start..self.tokens[j - 1].span.end],
                    );
                }
                first = j + 1;
            }
            j = self.pair[j].max(j) + 1;
        }
        args
    }

    fn word(&self, i: usize) -> &str {
        self.tokens.get(i).map_or("", |t| t.text(self.source))
    }
    fn place(&self, mut i: usize) -> usize {
        while i > 0 {
            i -= 1;
            if self.word(i) == "]" && self.pair[i] > 0 {
                i = self.pair[i];
                continue;
            }
            if self.word(i) == ")" {
                i = self.pair[i];
            }
            if i < 2 || self.word(i - 1) != "." {
                break;
            }
            i -= 1;
        }
        i
    }

    fn call_open(&self, method: usize) -> Option<usize> {
        if self.tokens.get(method)?.kind != Kind::Ident {
            return None;
        }
        let mut open = method + 1;
        if self.word(open) == "[" {
            open = self.pair[open] + 1;
        }
        (self.word(open) == "(" && self.pair[open] > open).then_some(open)
    }

    // Each postfix await closes a prefix around the chain so far. Group its
    // operand too: a bare Stage 0 prefix stops before a postfix question mark.
    fn postfix_awaits(&self, open: usize, end: usize) -> Vec<usize> {
        let mut awaits = Vec::new();
        let mut i = self.pair[open] + 1;
        while i < end {
            match self.word(i) {
                "(" | "[" if self.pair[i] > i => i = self.pair[i] + 1,
                "?" => i += 1,
                "." if i + 1 < end
                    && matches!(self.tokens[i + 1].kind, Kind::Ident | Kind::Int) =>
                {
                    if self.word(i + 1) == "await" {
                        awaits.push(i);
                    }
                    i += 2;
                }
                _ => break,
            }
        }
        awaits
    }

    // Walk matched delimiters so commas inside calls, literals, closures and
    // nested traces stay in their original argument. Slice before rewriting.
    fn render(
        &self,
        mut i: usize,
        end: usize,
        mut cursor: usize,
        stop: usize,
        depth: u32,
    ) -> String {
        let mut out = String::new();
        let mut awaited = Vec::new();
        while i < end {
            let start = self.tokens[i].span.start;
            if awaited.last() == Some(&i) {
                awaited.pop();
                out.push_str(&self.source[cursor..start]);
                out.push_str("))");
                cursor = self.tokens[i + 1].span.end;
                i += 2;
            } else if self.word(i) == "."
                && self.word(i + 1) == "="
                && self.tokens[i].span.end == self.tokens[i + 1].span.start
                && i > 0
                && let Some(open) = self.call_open(i + 2)
            {
                let place = self.place(i);
                let lhs = self.tokens[place].span.start;
                out.push_str(&self.source[cursor..start]);
                out.push('=');
                let gap = &self.source[self.tokens[i + 1].span.end..self.tokens[i + 2].span.start];
                out.push_str(if gap.is_empty() { " " } else { gap });
                for at in self.postfix_awaits(open, end).into_iter().rev() {
                    awaited.push(at);
                    out.push_str("(await (");
                }
                let receiver = self.render(place, i, lhs, self.tokens[i - 1].span.end, depth + 1);
                out.push_str(&receiver);
                out.push('.');
                cursor = self.tokens[i + 2].span.start;
                i += 2;
            } else if i > 0
                && (self.word(i - 1) == "."
                    || (i >= 2 && self.word(i - 2) == "." && self.word(i - 1) == "="))
                && self.word(i) == "to_uppercase"
                && self.word(i + 1) == "("
                && !self.defines_uppercase
            {
                out.push_str(&self.source[cursor..start]);
                out.push_str("to_upper");
                cursor = self.tokens[i].span.end;
                i += 1;
            } else if depth < 96 && self.is_trace(i) && self.pair[i + 2] < end {
                let close = self.pair[i + 2];
                let written = self.labels.get(&i);
                let line = written.map_or_else(|| self.line(i), |(n, _)| *n);
                let mut ordinal = 0;
                let label = format!("[{}:{line}]", self.path);
                out.push_str(&self.source[cursor..start]);
                let mut first = i + 3;
                let mut j = first;
                out.push('(');
                if j == close && self.trace {
                    out.push_str(&format!("{{ let {} = {label:?}; }}", self.value));
                }
                while j <= close {
                    if j == close || self.word(j) == "," {
                        if first < j {
                            let a = self.tokens[first].span.start;
                            let b = self.tokens[j - 1].span.end;
                            let arg = self.render(first, j, a, b, depth + 1);
                            if self.trace {
                                let text =
                                    written.map_or(&self.source[a..b], |(_, args)| args[ordinal]);
                                ordinal += 1;
                                let loc = format!("{label} {text} = ");
                                out.push_str(&format!("{{ let {} = {loc:?}; {arg} }}", self.value));
                            } else {
                                out.push_str(&arg);
                            }
                        }
                        if j + 1 < close {
                            out.push_str(", ");
                        }
                        first = j + 1;
                    }
                    j = self.pair[j].max(j) + 1;
                }
                out.push(')');
                cursor = self.tokens[close].span.end;
                i = close + 1;
            } else {
                i += 1;
            }
        }
        out.push_str(&self.source[cursor..stop]);
        out
    }
}

// Most host edits preserve source lines. Anchor the exact highlighted
// bytes with their surrounding text, even if a default helper, import or
// projection has shifted the line or column. Never split a UTF-8 scalar.
pub fn original_span(
    generated: &str,
    original: &str,
    span: shiki_syntax::Span,
) -> shiki_syntax::Span {
    if generated == original {
        return span;
    }
    let start = generated.floor_char_boundary(span.start.min(generated.len()));
    let end = generated
        .ceil_char_boundary(span.end.min(generated.len()))
        .max(start);
    let text = &generated[start..end];
    let before = &generated[..start];
    let after = &generated[end..];
    // When no line was added, the same line holds the likely source, even
    // if a rewritten form has nothing else in common with it.
    let newlines = |s: &str| s.bytes().filter(|b| *b == b'\n').count();
    let row = (newlines(generated) == newlines(original)).then(|| newlines(before));
    if !text.is_empty()
        && let Some((at, _)) = original.match_indices(text).max_by_key(|(at, _)| {
            let same_line = row.is_some_and(|row| newlines(&original[..*at]) == row);
            let left = before
                .bytes()
                .rev()
                .zip(original[..*at].bytes().rev())
                .take(64)
                .take_while(|(a, b)| a == b)
                .count();
            let right = after
                .bytes()
                .zip(original[at + text.len()..].bytes())
                .take(64)
                .take_while(|(a, b)| a == b)
                .count();
            (
                same_line,
                left + right,
                std::cmp::Reverse(at.abs_diff(start)),
            )
        })
    {
        return shiki_syntax::Span {
            start: at,
            end: at + text.len(),
            ..span
        };
    }
    let line = before.bytes().filter(|b| *b == b'\n').count();
    let offset = original
        .split_inclusive('\n')
        .take(line)
        .map(str::len)
        .sum::<usize>();
    let width = original[offset..].split('\n').next().unwrap_or("").len();
    let column = before.rsplit('\n').next().unwrap_or("").len();
    let at = original.floor_char_boundary(offset + column.min(width));
    shiki_syntax::Span {
        start: at,
        end: original.ceil_char_boundary((at + text.len()).min(offset + width)),
        ..span
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diagnostic_after_rewrites_uses_the_original_utf8_span() {
        let written = "let s = f\"値={true}\"\nlet x: Int = true\n";
        let generated = "import dep\nlet s = (\"値=\" + true.to_string())\nlet x: Int = true\n";
        let start = generated.rfind("true").unwrap();
        let span = original_span(
            generated,
            written,
            shiki_syntax::Span {
                file: 1,
                start,
                end: start + 4,
            },
        );
        assert_eq!(span.file, 1);
        assert_eq!(span.start, written.rfind("true").unwrap());
        assert_eq!(&written[span.start..span.end], "true");
    }

    #[test]
    fn await_groups_only_its_operand() {
        for (rhs, expected) in [
            ("step()?.await", "(await (xs.step()?))"),
            ("get()[0].step().await", "(await (xs.get()[0].step()))"),
            ("a().await.b()", "(await (xs.a())).b()"),
            ("a().await.b().await?", "(await ((await (xs.a())).b()))?"),
        ] {
            assert_eq!(
                prepare_host("case", format!("xs .= {rhs}"), true),
                format!("xs = {expected}")
            );
        }
    }

    #[test]
    fn uppercase_override_requires_declaration_tokens() {
        let source = "impl X { fn  to_uppercase(self: X) -> X { self } }";
        let input = format!("{source}\nfn f(x: X) -> X {{ x.to_uppercase() }}");
        assert_eq!(prepare_host("case", input.clone(), true), input);
    }
}
