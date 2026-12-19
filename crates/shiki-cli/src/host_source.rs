//! Adapt new syntax before the frozen Stage 0 parser sees a module (ADR 0321).
use shiki_syntax::{Kind, Token};
use std::hash::{DefaultHasher, Hash, Hasher};

pub fn prepare_host(path: &str, source: String, trace: bool) -> String {
    if !source.contains(".=") && !source.contains("dbg") && !source.contains("to_uppercase") {
        return source;
    }
    let tokens: Vec<_> = shiki_syntax::lex_recovering(&source)
        .0
        .into_iter()
        .filter(|t| !matches!(t.kind, Kind::Trivia | Kind::Newline))
        .collect();
    let mut stack = Vec::new();
    let mut pair = vec![0; tokens.len()];
    for (i, t) in tokens.iter().enumerate() {
        match t.text(&source) {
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
    (path, &source).hash(&mut hash);
    let id = hash.finish();
    let input = Input {
        path,
        source: &source,
        tokens,
        pair,
        value: format!("__shiki_dbg_v{id:016x}"),
        trace,
    };
    input.render(0, input.tokens.len(), 0, source.len(), 0)
}

struct Input<'a> {
    path: &'a str,
    source: &'a str,
    tokens: Vec<Token>,
    pair: Vec<usize>,
    value: String,
    trace: bool,
}
impl Input<'_> {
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

    // Stage 0 spells the final await as a prefix on the call chain.
    fn postfix_await(&self, mut method: usize) -> Option<usize> {
        loop {
            let open = self.call_open(method)?;
            let next = self.pair[open] + 1;
            if self.word(next) != "." {
                return None;
            }
            if self.word(next + 1) == "await" {
                return Some(next);
            }
            method = next + 1;
        }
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
        let mut awaited = None;
        while i < end {
            let start = self.tokens[i].span.start;
            if Some(i) == awaited {
                out.push_str(&self.source[cursor..start]);
                cursor = self.tokens[i + 1].span.end;
                i += 2;
            } else if self.word(i) == "."
                && self.word(i + 1) == "="
                && self.tokens[i].span.end == self.tokens[i + 1].span.start
                && i > 0
                && self.call_open(i + 2).is_some()
            {
                let place = self.place(i);
                let lhs = self.tokens[place].span.start;
                out.push_str(&self.source[cursor..start]);
                awaited = self.postfix_await(i + 2);
                out.push_str(if awaited.is_some() { "= await " } else { "= " });
                let receiver = self.render(place, i, lhs, self.tokens[i - 1].span.end, depth + 1);
                out.push_str(&receiver);
                out.push('.');
                cursor = self.tokens[i + 1].span.end;
                i += 2;
            } else if i > 0
                && (self.word(i - 1) == "."
                    || (i >= 2 && self.word(i - 2) == "." && self.word(i - 1) == "="))
                && self.word(i) == "to_uppercase"
                && self.word(i + 1) == "("
                && !self.source.contains("fn to_uppercase")
            {
                out.push_str(&self.source[cursor..start]);
                out.push_str("to_upper");
                cursor = self.tokens[i].span.end;
                i += 1;
            } else if depth < 96
                && self.word(i) == "dbg"
                && (i == 0 || self.word(i - 1) != ".")
                && self.word(i + 1) == "!"
                && self.word(i + 2) == "("
                && self.pair[i + 2] > i + 2
                && self.pair[i + 2] < end
            {
                let close = self.pair[i + 2];
                let line = self.source[..start].bytes().filter(|b| *b == b'\n').count() + 1;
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
                                let loc = format!("{label} {} = ", &self.source[a..b]);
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
