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

thread_local! {
    // The latest rewritten text of each module, beside the text on disk or
    // in the editor. Only one version per path is kept, so watch rebuilds
    // and LSP edits do not accumulate.
    static WRITTEN: std::cell::RefCell<std::collections::HashMap<String, (String, String)>> =
        Default::default();
}

/// Remember the text `path` had before the host rewrote it for the seed.
pub fn record(path: &str, generated: &str, original: String) {
    WRITTEN.with_borrow_mut(|files| {
        if generated == original {
            files.remove(path);
        } else {
            files.insert(path.to_owned(), (generated.to_owned(), original));
        }
    });
}

/// The source text a user wrote and the location in it of a span of the
/// rewritten `source`. Text that no pass changed has no entry.
pub fn written(
    path: &str,
    source: &str,
    span: shiki_syntax::Span,
) -> Option<(String, shiki_syntax::Span)> {
    WRITTEN.with_borrow(|files| {
        let (generated, original) = files.get(path)?;
        (generated == source && !span.is_synthetic())
            .then(|| (original.clone(), original_span(source, original, span)))
    })
}

/// The line and column where a span of the rewritten `source` was written.
pub fn location(path: &str, source: &str, span: shiki_syntax::Span) -> (usize, usize) {
    match written(path, source, span) {
        Some((text, span)) => crate::lines::line_column(&text, span.start),
        None => crate::lines::line_column(source, span.start),
    }
}

// Every edit is local to a statement, apart from imports and default
// helpers added at the ends. Align unchanged lines, so that an identical
// expression elsewhere in the module is never taken for the edited one.
struct Alignment<'a> {
    generated: Vec<(usize, &'a str)>,
    original: Vec<(usize, &'a str)>,
    // Original lines of each generated line: itself when unchanged,
    // otherwise the lines that the edit replaced.
    lines: Vec<(bool, std::ops::Range<usize>)>,
}

impl<'a> Alignment<'a> {
    fn new(generated: &'a str, original: &'a str) -> Self {
        // A larger edited region uses the whole region as one window.
        const CELLS: usize = 1 << 22;
        let split = |text: &'a str| {
            let mut at = 0;
            let mut lines = Vec::new();
            for line in text.split_inclusive('\n') {
                lines.push((at, line));
                at += line.len();
            }
            lines
        };
        let (g, o) = (split(generated), split(original));
        let same = |i: usize, j: usize| g[i].1 == o[j].1;
        let most = g.len().min(o.len());
        let head = (0..most).take_while(|&i| same(i, i)).count();
        let tail = (0..most - head)
            .take_while(|&i| same(g.len() - 1 - i, o.len() - 1 - i))
            .count();
        let (rows, columns) = (g.len() - head - tail, o.len() - head - tail);
        let mut pairs: Vec<_> = (0..head).map(|i| (i, i)).collect();
        if rows.saturating_mul(columns) <= CELLS {
            let width = columns + 1;
            let mut longest = vec![0u32; (rows + 1) * width];
            for i in (0..rows).rev() {
                for j in (0..columns).rev() {
                    longest[i * width + j] = if same(head + i, head + j) {
                        longest[(i + 1) * width + j + 1] + 1
                    } else {
                        longest[(i + 1) * width + j].max(longest[i * width + j + 1])
                    };
                }
            }
            let (mut i, mut j) = (0, 0);
            while i < rows && j < columns {
                if same(head + i, head + j) {
                    pairs.push((head + i, head + j));
                    i += 1;
                    j += 1;
                } else if longest[(i + 1) * width + j] >= longest[i * width + j + 1] {
                    i += 1;
                } else {
                    j += 1;
                }
            }
        }
        pairs.extend((0..tail).map(|i| (g.len() - tail + i, o.len() - tail + i)));
        pairs.push((g.len(), o.len()));
        let mut lines = Vec::with_capacity(g.len());
        let (mut i, mut j) = (0, 0);
        for (a, b) in pairs {
            // Rewrites keep the number of lines of a statement unless a
            // literal or a helper added some.
            let paired = a - i == b - j;
            for k in 0..a - i {
                lines.push((false, if paired { j + k..j + k + 1 } else { j..b }));
            }
            if a < g.len() {
                lines.push((true, b..b + 1));
            }
            (i, j) = (a + 1, b + 1);
        }
        Self {
            generated: g,
            original: o,
            lines,
        }
    }

    fn row(&self, byte: usize) -> usize {
        self.generated
            .partition_point(|&(at, _)| at <= byte)
            .saturating_sub(1)
    }

    fn start(&self, line: usize) -> usize {
        self.original.get(line).map_or_else(
            || self.original.last().map_or(0, |(at, s)| at + s.len()),
            |&(at, _)| at,
        )
    }

    // The exact text of `start..end` in the lines it was written on. An
    // edited line can repeat it (`a = a.f(a)`); compare the text around it.
    fn find(
        &self,
        generated: &str,
        original: &str,
        start: usize,
        end: usize,
        elsewhere: bool,
    ) -> Option<std::ops::Range<usize>> {
        let text = &generated[start..end];
        if text.is_empty() {
            return None;
        }
        let (first, last) = (self.row(start), self.row(end - 1));
        let (same, lines) = self.lines.get(first)?;
        if *same {
            let at = self.start(lines.start) + start - self.generated[first].0;
            if original.get(at..at + text.len()) == Some(text) {
                return Some(at..at + text.len());
            }
        }
        let base = self.generated[first].0;
        let stop = self.lines.get(last)?.1.end.max(lines.end);
        let near = self.start(lines.start)..self.start(stop);
        // A helper that a pass moved to the end has no line of its own.
        for window in [near, 0..original.len()]
            .into_iter()
            .take(1 + usize::from(elsewhere))
        {
            let found = original[window.clone()]
                .match_indices(text)
                .map(|(at, _)| window.start + at)
                .max_by_key(|&at| {
                    let left = generated[..start]
                        .bytes()
                        .rev()
                        .zip(original[..at].bytes().rev())
                        .take(64)
                        .take_while(|(a, b)| a == b)
                        .count();
                    let right = generated[end..]
                        .bytes()
                        .zip(original[at + text.len()..].bytes())
                        .take(64)
                        .take_while(|(a, b)| a == b)
                        .count();
                    let column = (at - window.start).abs_diff(start - base);
                    (left + right, std::cmp::Reverse(column))
                });
            if let Some(at) = found {
                return Some(at..at + text.len());
            }
        }
        None
    }
}

// Anchor the exact highlighted bytes, even if a default helper, import or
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
    let align = Alignment::new(generated, original);
    let find = |a, b, elsewhere| align.find(generated, original, a, b, elsewhere);
    // An interpolated value is grouped by parentheses nobody wrote.
    let grouped = || {
        let inner = generated[start..end].strip_prefix('(')?.strip_suffix(')')?;
        let at = start + 1 + inner.len() - inner.trim_start().len();
        find(at, at + inner.trim().len(), false)
    };
    if let Some(at) = find(start, end, false)
        .or_else(grouped)
        .or_else(|| find(start, end, true))
    {
        return shiki_syntax::Span {
            start: at.start,
            end: at.end,
            ..span
        };
    }
    // The span encloses an edit, as the whole call of `xs .= push(x)` does.
    // Its first and last words are still the written ones.
    let text = &generated[start..end];
    let tokens: Vec<_> = shiki_syntax::lex_recovering(text)
        .0
        .into_iter()
        .filter(|t| !matches!(t.kind, Kind::Trivia | Kind::Newline) && !t.text(text).is_empty())
        .collect();
    if let (Some(a), Some(b)) = (tokens.first(), tokens.last())
        && let Some(first) = find(start + a.span.start, start + a.span.end, false)
        && let Some(last) = find(start + b.span.start, start + b.span.end, false)
        && first.start <= last.start
    {
        return shiki_syntax::Span {
            start: first.start,
            end: last.end,
            ..span
        };
    }
    let row = align.row(start);
    let lines = align
        .lines
        .get(row)
        .map_or(0..0, |(_, lines)| lines.clone());
    let offset = align.start(lines.start);
    let width = align
        .original
        .get(lines.start)
        .map_or(0, |(_, s)| s.trim_end_matches(['\n', '\r']).len());
    let column = start - align.generated.get(row).map_or(0, |&(at, _)| at);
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

    fn mapped(written: &str, marked: &str) -> String {
        let start = marked.find('«').unwrap();
        let end = marked.find('»').unwrap() - '«'.len_utf8();
        let generated = marked.replace(['«', '»'], "");
        assert_ne!(written, generated);
        let span = original_span(
            &generated,
            written,
            shiki_syntax::Span {
                file: 0,
                start,
                end,
            },
        );
        let line = written[..span.start].matches('\n').count() + 1;
        let column = written[..span.start]
            .rsplit('\n')
            .next()
            .unwrap()
            .chars()
            .count();
        format!("{line}:{} {}", column + 1, &written[span.start..span.end])
    }

    #[test]
    fn reassignment_operands_keep_their_written_location() {
        // The receiver is copied in front of the operand.
        assert_eq!(
            mapped("  名前 .= push(1 / z)\n", "  名前 = 名前.push(«1 / z»)\n"),
            "1:14 1 / z"
        );
        // An argument that repeats the receiver is not the copied one.
        assert_eq!(mapped("  a .= push(a)\n", "  a = a.push(«a»)\n"), "1:13 a");
        // Equal statements differ only by their line.
        let twice = "  a .= push(1 / z)\n  a .= push(1 / z)\n  a .= push(1 / z)\n";
        assert_eq!(
            mapped(
                twice,
                "  a = a.push(1 / z)\n  a = a.push(«1 / z»)\n  a = a.push(1 / z)\n"
            ),
            "2:13 1 / z"
        );
        // An operand on its own line, below a helper that a pass added.
        assert_eq!(
            mapped(
                "fn f() {\n  a .= push(\n    1 / z,\n  )\n  b(1 / z)\n}\n",
                "import h\nfn f() {\n  a = a.push(\n    «1 / z»,\n  )\n  b(1 / z)\n}\n"
            ),
            "3:5 1 / z"
        );
        // An interpolation is grouped, and its literal is escaped.
        assert_eq!(
            mapped(
                "fn f() {\n  s += f\"値 {1 / g(z)}\"\n}\n",
                "fn f() {\n  s = s + (\"\\u{5024} \" + «(1 / g(z))».to_string() + \"\")\n}\n"
            ),
            "2:13 1 / g(z)"
        );
        // The span encloses the edit.
        assert_eq!(
            mapped("  a .= pop(b)\n", "  a = «a.pop(b)»\n"),
            "1:3 a .= pop(b)"
        );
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
