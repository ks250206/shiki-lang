//! Adapt new syntax before the frozen Stage 0 parser sees a module (ADR 0321).
use crate::origin::{Origin, Rewrite};
use shiki_syntax::{Kind, Token};
use std::hash::{DefaultHasher, Hash, Hasher};

pub fn prepare_host(path: &str, source: String, trace: bool) -> String {
    prepare_translated(path, source, trace, None).0
}

pub fn prepare_translated(
    path: &str,
    source: String,
    trace: bool,
    original: Option<&str>,
) -> (String, Origin) {
    if !source.contains(".=") && !source.contains("dbg") && !source.contains("to_uppercase") {
        let origin = Origin::same(&source);
        return (source, origin);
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
    input
        .render(0, input.tokens.len(), 0, source.len(), 0)
        .finish()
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
    ) -> Rewrite<'a> {
        let mut out = Rewrite::new(self.source);
        let mut awaited = Vec::new();
        while i < end {
            let start = self.tokens[i].span.start;
            if awaited.last() == Some(&i) {
                awaited.pop();
                out.copy(cursor..start);
                out.insert("))");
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
                out.copy(cursor..start);
                out.replace(self.tokens[i].span.start..self.tokens[i + 1].span.end, "=");
                let gap = self.tokens[i + 1].span.end..self.tokens[i + 2].span.start;
                if gap.is_empty() {
                    out.insert(" ");
                } else {
                    out.copy(gap);
                }
                for at in self.postfix_awaits(open, end).into_iter().rev() {
                    awaited.push(at);
                    out.insert("(await (");
                }
                let receiver = self.render(place, i, lhs, self.tokens[i - 1].span.end, depth + 1);
                out.append(receiver);
                out.insert(".");
                cursor = self.tokens[i + 2].span.start;
                i += 2;
            } else if i > 0
                && (self.word(i - 1) == "."
                    || (i >= 2 && self.word(i - 2) == "." && self.word(i - 1) == "="))
                && self.word(i) == "to_uppercase"
                && self.word(i + 1) == "("
                && !self.defines_uppercase
            {
                out.copy(cursor..start);
                out.replace(
                    self.tokens[i].span.start..self.tokens[i].span.end,
                    "to_upper",
                );
                cursor = self.tokens[i].span.end;
                i += 1;
            } else if depth < 96 && self.is_trace(i) && self.pair[i + 2] < end {
                let close = self.pair[i + 2];
                let written = self.labels.get(&i);
                let line = written.map_or_else(|| self.line(i), |(n, _)| *n);
                let mut ordinal = 0;
                let label = format!("[{}:{line}]", self.path);
                out.copy(cursor..start);
                let mut first = i + 3;
                let mut j = first;
                out.replace(start..self.tokens[i + 2].span.end, "(");
                if j == close && self.trace {
                    out.insert(&format!("{{ let {} = {label:?}; }}", self.value));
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
                                out.insert(&format!("{{ let {} = {loc:?}; ", self.value));
                                out.append(arg);
                                out.insert(" }");
                            } else {
                                out.append(arg);
                            }
                        }
                        if j + 1 < close {
                            out.insert(", ");
                        }
                        first = j + 1;
                    }
                    j = self.pair[j].max(j) + 1;
                }
                out.copy(self.tokens[close].span.start..self.tokens[close].span.end);
                cursor = self.tokens[close].span.end;
                i = close + 1;
            } else {
                i += 1;
            }
        }
        out.copy(cursor..stop);
        out
    }
}

/// A module as the host rewrote it, beside the text a user wrote.
struct Written {
    generated: String,
    original: String,
    origin: Origin,
}

thread_local! {
    // The latest rewritten text of each module, beside the text on disk or
    // in the editor. Only one version per path is kept, so watch rebuilds
    // and LSP edits do not accumulate.
    static WRITTEN: std::cell::RefCell<std::collections::HashMap<String, Written>> =
        Default::default();
}

/// Remember the text `path` had before the host rewrote it for the seed.
pub fn record(path: &str, generated: &str, original: String, origin: Origin) {
    WRITTEN.with_borrow_mut(|files| {
        if generated == original {
            files.remove(path);
        } else {
            files.insert(
                path.to_owned(),
                Written {
                    generated: generated.to_owned(),
                    original,
                    origin,
                },
            );
        }
    });
}

pub type VectorInputs = Option<std::collections::HashMap<String, VectorInput>>;

/// Keep both sides of the text the native emitter can reparse. Its Core
/// snapshot consumes the supplied origin but drops a later argument rewrite.
pub struct VectorInput {
    pub text: String,
    pub bound: Origin,
    pub seed: Origin,
}

/// Apply vector edits before seed-only rewrites, preserving dbg! calls.
/// Native consumes already-bound arguments so all spans share one origin.
pub fn vector_source(
    file: usize,
    (path, generated): &(String, String),
    original: Option<&(String, String)>,
    prepared: Option<&VectorInput>,
    edits: Vec<(usize, usize, String)>,
) -> shiki_syntax::Fallible<String> {
    use shiki_syntax::{Diagnostic, Span};
    let written = original.map_or(generated, |(_, text)| text);
    let input = prepared.map_or(written, |p| &p.text);
    let mut out = Rewrite::new(input);
    let mut cursor = 0;
    for (start, end, value) in edits {
        let span = Span { file, start, end };
        let at = match prepared {
            Some(p) => p.seed.span(generated, input, span),
            None => original_span(generated, written, span),
        };
        if at.start < cursor || input.get(at.start..at.end).is_none() {
            return Err(Diagnostic::new(
                "SHK-B001",
                at,
                "unsupported SIMD source spans",
            ));
        }
        out.copy(cursor..at.start);
        out.replace(at.start..at.end, &value);
        cursor = at.end;
    }
    out.copy(cursor..input.len());
    let (text, origin) = out.finish();
    let origin = match prepared {
        Some(p) => origin.after(&p.bound),
        None => origin,
    };
    record(path, &text, written.clone(), origin);
    Ok(text)
}

/// Before generated declarations that follow all text of a module.
#[cfg(not(target_family = "wasm"))]
#[allow(dead_code)]
pub const APPENDED: &str = "\n// Generated by shiki after the text of this module.\n";

#[cfg(not(target_family = "wasm"))]
pub fn emitter_origin(path: &str, source: &str) -> Option<[String; 4]> {
    WRITTEN.with_borrow(|files| {
        let w = files.get(path)?;
        let rest = source.strip_prefix(&w.generated)?;
        (rest.is_empty() || rest.starts_with(APPENDED)).then(|| {
            let mut origin = w.origin.encode();
            if !rest.is_empty() {
                origin += &format!(" i{}", rest.len());
            }
            [
                "<origin>".into(),
                origin,
                path.to_owned(),
                w.original.clone(),
            ]
        })
    })
}

/// Map a whole table of emitter sites without copying source text per site.
#[cfg(not(target_family = "wasm"))]
pub fn written_span(path: &str, source: &str, span: shiki_syntax::Span) -> shiki_syntax::Span {
    WRITTEN.with_borrow(|files| {
        files
            .get(path)
            .filter(|w| w.generated == source && !span.is_synthetic())
            .map_or(span, |w| w.origin.span(source, &w.original, span))
    })
}

/// The source text a user wrote and the location in it of a span of the
/// rewritten `source`. Text that no pass changed has no entry.
pub fn written(
    path: &str,
    source: &str,
    span: shiki_syntax::Span,
) -> Option<(String, shiki_syntax::Span)> {
    WRITTEN.with_borrow(|files| {
        let w = files.get(path)?;
        (w.generated == source && !span.is_synthetic())
            .then(|| (w.original.clone(), w.origin.span(source, &w.original, span)))
    })
}

/// The line and column where a span of the rewritten `source` was written.
pub fn location(path: &str, source: &str, span: shiki_syntax::Span) -> (usize, usize) {
    match written(path, source, span) {
        Some((text, span)) => crate::lines::line_column(&text, span.start),
        None => crate::lines::line_column(source, span.start),
    }
}

/// The place in `original` of a span of `generated`, a module that the host
/// rewrote.
pub fn original_span(
    generated: &str,
    original: &str,
    span: shiki_syntax::Span,
) -> shiki_syntax::Span {
    if generated == original {
        return span;
    }
    WRITTEN.with_borrow(|files| {
        files
            .values()
            .find(|w| w.generated == generated && w.original == original)
            .map_or_else(
                || Origin::between(generated, original).span(generated, original, span),
                |w| w.origin.span(generated, original, span),
            )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    // Mark a part of the rewritten text by its last occurrence of `«…»`.
    fn place(written: &str, marked: &str) -> String {
        let (generated, origin) = prepare_translated("case", written.to_owned(), false, None);
        let start = marked.find('«').unwrap();
        let end = marked.find('»').unwrap() - '«'.len_utf8();
        assert_eq!(generated, marked.replace(['«', '»'], ""));
        let span = origin.span(
            &generated,
            written,
            shiki_syntax::Span {
                file: 0,
                start,
                end,
            },
        );
        let (line, column) = crate::lines::line_column(written, span.start);
        format!("{line}:{column} {}", &written[span.start..span.end])
    }

    #[test]
    fn reassignment_operands_keep_their_written_location() {
        // The receiver is copied in front of the operand.
        assert_eq!(
            place("  名前 .= push(1 / z)\n", "  名前 = 名前.push(«1 / z»)\n"),
            "1:14 1 / z"
        );
        // Both copies of the receiver are the written one.
        for marked in ["  «a» = a.push(a)\n", "  a = «a».push(a)\n"] {
            assert_eq!(place("  a .= push(a)\n", marked), "1:3 a");
        }
        // An argument that repeats the receiver is not the copied one.
        assert_eq!(place("  a .= push(a)\n", "  a = a.push(«a»)\n"), "1:13 a");
        // Equal operands, on one line and on several.
        assert_eq!(
            place("  a .= f(1 / z, 1 / z)\n", "  a = a.f(1 / z, «1 / z»)\n"),
            "1:17 1 / z"
        );
        assert_eq!(
            place(
                "  a .= push(1 / z); a .= push(1 / z)\n",
                "  a = a.push(«1 / z»); a = a.push(1 / z)\n"
            ),
            "1:13 1 / z"
        );
        // The span encloses the edit.
        assert_eq!(
            place("  a .= pop(b)\n", "  a = «a.pop(b)»\n"),
            "1:3 a .= pop(b)"
        );
        // Nobody wrote the added dot. The receiver is beside it.
        assert_eq!(place("  a .= pop(b)\n", "  a = a«.»pop(b)\n"), "1:4 ");
    }

    #[test]
    fn unrecorded_rewrites_replace_one_region() {
        let written = "fn f() { 日本(x) }";
        let generated = "import m\nfn f() { 日本(y, z) }";
        let origin = Origin::between(generated, written);
        let at = |text: &str| {
            let start = generated.find(text).unwrap();
            let span = shiki_syntax::Span {
                file: 3,
                start,
                end: start + text.len(),
            };
            let span = origin.span(generated, written, span);
            (span.file, &written[span.start..span.end])
        };
        assert_eq!(at(") }"), (3, ") }"));
        assert_eq!(at("y, z").1, "fn f() { 日本(x");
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
