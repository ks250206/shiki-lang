//! Adapt new syntax before the frozen Stage 0 parser sees a module (ADR 0321).
use crate::origin::{Origin, Rewrite};
use shiki_syntax::{Kind, Token};
use std::hash::{DefaultHasher, Hash, Hasher};

pub fn prepare_host(path: &str, source: String, trace: bool) -> String {
    prepare_translated(path, source, trace, None).0
}

/// The text for the frozen parser alone, where no diagnostic needs its origin.
pub fn seed_text(source: &str) -> String {
    prepare_host("", source.to_owned(), false)
}

pub fn prepare_translated(
    path: &str,
    source: String,
    trace: bool,
    original: Option<&str>,
) -> (String, Origin) {
    if !source.contains(".=")
        && !source.contains("dbg")
        && !source.contains("to_uppercase")
        && !mentions_postfix_await(&source)
    {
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

/// Stream frame construction needs ordinary assignments. Keep dbg! calls
/// intact so the Core compiler can attach their original labels.
#[cfg(not(target_family = "wasm"))]
#[allow(
    dead_code,
    reason = "only the compiler bridge requests a stream rewrite"
)]
pub fn stream_source(source: &str) -> (String, Origin) {
    let mut input = parse("", source, false);
    input.preserve_traces = true;
    input
        .render(0, input.tokens.len(), 0, source.len(), 0)
        .finish()
}

/// Whether any `.await` stands in the code. Comments may split its tokens.
pub fn mentions_postfix_await(source: &str) -> bool {
    if !source.contains("await") {
        return false;
    }
    let mut dot = false;
    for t in shiki_syntax::lex_recovering(source).0 {
        if matches!(t.kind, Kind::Trivia | Kind::Newline) {
            continue;
        }
        let word = t.text(source);
        if dot && word == "await" {
            return true;
        }
        dot = word == ".";
    }
    false
}

/// The seed only knows the prefix form, so it would name neither await of
/// `await e.await` (ADR 0469).
pub fn check_awaits(path: &str, source: &str) -> shiki_syntax::Fallible<()> {
    if !mentions_postfix_await(source) {
        return Ok(());
    }
    match parse(path, source, false).awaits.mixed {
        Some(span) => Err(shiki_syntax::Diagnostic::new(
            "SHK-E002",
            span,
            "cannot combine prefix 'await' with postfix '.await'; use either 'await e' or 'e.await'",
        )),
        None => Ok(()),
    }
}

/// Replace each postfix `await` with `name`, which the frozen formatter lays
/// out as a member.
pub fn mask_awaits(source: &str, name: &str) -> String {
    let input = parse("", source, false);
    let mut out = source.to_owned();
    for i in (1..input.tokens.len()).rev() {
        if input.is_postfix_await(i - 1) {
            let span = input.tokens[i].span;
            out.replace_range(span.start..span.end, name);
        }
    }
    out
}

fn parse<'a>(path: &'a str, source: &'a str, trace: bool) -> Input<'a> {
    let mut tokens = Vec::new();
    let mut fresh = Vec::new();
    let mut newline = false;
    for t in shiki_syntax::lex_recovering(source).0 {
        match t.kind {
            Kind::Trivia => {}
            Kind::Newline => newline = true,
            _ => {
                tokens.push(t);
                fresh.push(std::mem::take(&mut newline));
            }
        }
    }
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
    let mut input = Input {
        path,
        source,
        defines_uppercase: tokens
            .windows(2)
            .any(|w| w[0].text(source) == "fn" && w[1].text(source) == "to_uppercase"),
        tokens,
        fresh,
        pair,
        heads: Default::default(),
        preserve_traces: false,
        value: format!("__shiki_dbg_v{id:016x}"),
        trace,
        labels: Default::default(),
        awaits: Default::default(),
    };
    if (1..input.tokens.len()).any(|i| input.is_postfix_await(i)) {
        input.heads = input.find_heads();
        input.awaits = input.find_awaits();
    }
    input
}

/// Every postfix `.await` by its dot, and the first token of its operand.
#[derive(Default)]
struct Awaits {
    /// The prefixes to write before a token, the innermost first.
    opens: std::collections::HashMap<usize, Vec<&'static str>>,
    closes: std::collections::HashMap<usize, &'static str>,
    /// The tokens after the chain of an `else if`, which became a block.
    ends: std::collections::HashSet<usize>,
    /// The first operand that has both forms of `await`.
    mixed: Option<shiki_syntax::Span>,
}

/// Reserved words that a value follows, so a bracket after one opens a group
/// or an array and not the arguments of a call.
const HEADS: [&str; 21] = [
    "assert",
    "await",
    "break",
    "decreases",
    "defer",
    "else",
    "ensures",
    "errdefer",
    "if",
    "in",
    "invariant",
    "is",
    "let",
    "match",
    "mut",
    "requires",
    "return",
    "where",
    "while",
    "yield",
    "for",
];

/// The binary operators that bind tighter than `|>`, and `|>` itself.
const OPERATORS: [&str; 25] = [
    "**", "*", "/", "%", "+", "-", "<<", ">>", "&", "^", "|", "<", "<=", ">", ">=", "is", "in",
    "==", "!=", "&&", "||", "..<", "..=", "==>", "|>",
];

struct Input<'a> {
    path: &'a str,
    source: &'a str,
    tokens: Vec<Token>,
    /// Whether a token is the first one on its line.
    fresh: Vec<bool>,
    pair: Vec<usize>,
    /// The keyword that each `{` of a body belongs to.
    heads: std::collections::HashMap<usize, usize>,
    value: String,
    preserve_traces: bool,
    trace: bool,
    defines_uppercase: bool,
    labels: std::collections::HashMap<usize, (usize, Vec<&'a str>)>,
    awaits: Awaits,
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

    fn is_postfix_await(&self, dot: usize) -> bool {
        self.word(dot) == "." && self.word(dot + 1) == "await"
    }

    /// Whether `i` is an `await` before its operand.
    fn is_prefix_await(&self, i: usize) -> bool {
        self.word(i) == "await" && !(i > 0 && self.is_postfix_await(i - 1))
    }

    fn adjacent(&self, i: usize) -> bool {
        i > 0 && self.tokens[i - 1].span.end == self.tokens[i].span.start
    }

    /// Whether an operand can end with the token before `i`, on its line.
    fn continues(&self, i: usize) -> bool {
        if i == 0 || self.fresh[i] {
            return false;
        }
        self.ends_operand(i - 1)
    }

    /// Whether the token `i` is the second `?` of the operator `??` and not
    /// of two postfix `?`. The rule is that of the seed's `coalesce_ahead`.
    fn coalesces(&self, i: usize) -> bool {
        if i < 2 || self.word(i) != "?" || self.word(i - 1) != "?" || !self.adjacent(i) {
            return false;
        }
        let next = i + 1;
        let spaced = !self.adjacent(i - 1);
        if self.fresh.get(next).is_none_or(|fresh| *fresh && !spaced) {
            return false;
        }
        match self.word(next) {
            "(" | "[" => spaced || !self.adjacent(next),
            "." => self.adjacent(next + 1) && self.word(next + 1).starts_with(char::is_uppercase),
            "-" => spaced || self.adjacent(next + 1),
            "!" | "~" | "{" => true,
            "else" | "as" | "is" | "in" | "where" | "requires" | "ensures" | "invariant"
            | "decreases" => false,
            _ => !matches!(self.tokens[next].kind, Kind::Symbol | Kind::Eof),
        }
    }

    /// Pair the body of each `if`, `match`, loop, `comptime` and `fn` with its
    /// keyword. The last keyword comes first, so that a header skips the
    /// bodies of the expressions inside it. A header has no bare record
    /// literal, so the first brace that is left opens the body.
    fn find_heads(&self) -> std::collections::HashMap<usize, usize> {
        let mut heads = std::collections::HashMap::new();
        for head in (0..self.tokens.len()).rev() {
            let word = self.word(head);
            let function = word == "fn";
            let keyword = match word {
                "if" | "match" | "while" | "for" | "loop" | "fn" => true,
                "comptime" => self.word(head + 1) == "{",
                _ => false,
            };
            if !keyword || head > 0 && self.word(head - 1) == "." {
                continue;
            }
            // `for P { a } in` and `if let P { a } =` match a record.
            let mut pattern = word == "for";
            let mut i = head + 1;
            while i < self.tokens.len() {
                match self.word(i) {
                    "let" => pattern = true,
                    "in" => pattern = false,
                    "=" if function => break,
                    "=" => pattern = false,
                    ")" | "]" | "}" | "," | ";" | "=>" => break,
                    // A signature may have no body.
                    "fn" | "pub" | "async" | "extern" | "struct" | "enum" | "impl" | "trait"
                    | "import" | "type" | "const" | "@"
                        if function && self.fresh[i] =>
                    {
                        break;
                    }
                    "{" => {
                        let inner = pattern
                            || heads.contains_key(&i)
                            || self.word(i - 1) == "effects"
                            || !self.ends_operand(i - 1);
                        if !inner {
                            heads.insert(i, head);
                            break;
                        }
                    }
                    _ => {}
                }
                i = self.pair[i].max(i) + 1;
            }
        }
        heads
    }

    /// The first token of the expression that the block `open` belongs to:
    /// its `if`, `match`, loop or `fn`, else the block itself. A postfix
    /// after `else if` belongs to that inner `if` alone.
    fn block_start(&self, open: usize) -> usize {
        let mut at = self.heads.get(&open).copied().unwrap_or(open);
        if at == open
            && let Some(yes) = self.else_branch(open)
        {
            at = self.heads.get(&yes).copied().unwrap_or(open);
        }
        match self.word(at) {
            "fn" if at > 0 && self.word(at - 1) == "async" => at - 1,
            "while" | "for" | "loop"
                if at > 1
                    && self.word(at - 1) == ":"
                    && self.tokens[at - 2].kind == Kind::Label =>
            {
                at - 2
            }
            _ => at,
        }
    }

    /// The block before the `else` that `i` follows.
    fn else_branch(&self, i: usize) -> Option<usize> {
        (i > 1 && self.word(i - 1) == "else" && self.word(i - 2) == "}")
            .then(|| self.pair[i - 2])
            .filter(|&open| open < i)
    }

    /// The first token of the postfix chain that ends before `end`, and
    /// whether the chain has a `?` of its own.
    fn chain_start(&self, end: usize) -> Option<(usize, bool)> {
        let mut tried = false;
        let mut end = end;
        loop {
            let i = end.checked_sub(1)?;
            match self.word(i) {
                "?" => {
                    tried = true;
                    end = i;
                }
                "}" => {
                    let open = (self.pair[i] < i).then_some(self.pair[i])?;
                    let start = self.block_start(open);
                    // `W { n: 1 }` begins with the path of its type.
                    let record = start == open
                        && self.continues(open)
                        && (self.word(open - 1) == "]"
                            || self.tokens[open - 1].kind == Kind::Ident);
                    if !record {
                        return Some((start, tried));
                    }
                    end = open;
                }
                ")" | "]" => {
                    let open = (self.pair[i] < i).then_some(self.pair[i])?;
                    if open > 1
                        && self.word(open - 1) == "!"
                        && self.adjacent(open - 1)
                        && self.tokens[open - 2].kind == Kind::Ident
                    {
                        end = open - 1;
                    } else if self.continues(open) {
                        end = open;
                    } else {
                        return Some((open, tried));
                    }
                }
                _ if matches!(self.tokens[i].kind, Kind::Symbol | Kind::Label | Kind::Eof) => {
                    return None;
                }
                word if i > 0 && self.word(i - 1) == "." => {
                    let dot = i - 1;
                    let variant = word.starts_with(char::is_uppercase) && self.fresh[dot];
                    let member = dot > 0
                        && (self.continues(dot) || self.fresh[dot] && self.ends_operand(dot - 1));
                    if variant || !member {
                        return Some((dot, tried));
                    }
                    end = dot;
                }
                _ => return Some((i, tried)),
            }
        }
    }

    /// The token after the postfix chain that goes on at `i`.
    fn chain_end(&self, mut i: usize) -> usize {
        loop {
            i = match self.word(i) {
                "?" if !self.coalesces(i + 1) => i + 1,
                "." if self.tokens.get(i + 1).is_some_and(|t| t.kind == Kind::Int)
                    || !(self.fresh[i] && self.word(i + 1).starts_with(char::is_uppercase)) =>
                {
                    i + 2
                }
                "(" | "[" if !self.fresh[i] && self.pair[i] > i => self.pair[i] + 1,
                _ => return i,
            }
        }
    }

    fn ends_operand(&self, i: usize) -> bool {
        match self.tokens[i].kind {
            Kind::Symbol => matches!(self.word(i), ")" | "]" | "}" | "?") && !self.coalesces(i),
            Kind::Ident => i > 0 && self.word(i - 1) == "." || !HEADS.contains(&self.word(i)),
            _ => true,
        }
    }

    /// The first token of the left side of the pipe at `op`. Every other
    /// binary operator binds tighter.
    fn pipe_start(&self, op: usize) -> Option<usize> {
        let mut end = op;
        loop {
            let (mut start, _) = self.chain_start(end)?;
            while let Some(yes) = self.else_branch(start) {
                start = self.heads.get(&yes).copied()?;
            }
            while start > 0
                && (matches!(self.word(start - 1), "!" | "~")
                    || self.is_prefix_await(start - 1)
                    || self.word(start - 1) == "-" && !(start > 1 && self.ends_operand(start - 2)))
            {
                start -= 1;
            }
            let mut before = start;
            if start > 1 && self.word(start - 1) == "?" && self.word(start - 2) == "?" {
                before -= 2;
            }
            while before > 0 && OPERATORS.contains(&self.word(before - 1)) {
                before -= 1;
            }
            // `for x in xs |> f` pipes only what follows `in`.
            let header = before < start
                && self.word(before) == "in"
                && (0..before)
                    .rev()
                    .take_while(|&i| !matches!(self.word(i), "{" | "}" | ";" | "&&" | "||"))
                    .any(|i| self.word(i) == "for");
            if before == start || header {
                return Some(start);
            }
            end = before;
        }
    }

    // Each postfix await becomes a prefix around the chain before it. A chain
    // with a question mark is grouped too: the seed's prefix stops there.
    fn find_awaits(&self) -> Awaits {
        let mut out = Awaits::default();
        let mut branches = std::collections::HashMap::new();
        for dot in 1..self.tokens.len() {
            // `.await()` stays, so that the seed reports it.
            if !self.is_postfix_await(dot) || self.word(dot + 2) == "(" && !self.fresh[dot + 2] {
                continue;
            }
            let Some((mut start, mut grouped)) = self.chain_start(dot) else {
                continue;
            };
            if start > 1
                && self.word(start - 1) == "|>"
                && self.tokens[start].kind == Kind::Ident
                && !matches!(
                    self.word(start),
                    "if" | "match" | "while" | "for" | "loop" | "fn" | "async"
                )
                && !(self.word(start) == "comptime" && self.word(start + 1) == "{")
                && let Some(first) = self.pipe_start(start - 1)
            {
                start = first;
                grouped = true;
            }
            if start > 0 && grouped && self.is_prefix_await(start - 1) {
                start -= 1;
            }
            if out.mixed.is_none()
                && let Some((first, last)) = self.mixed_operand(start, dot)
            {
                out.mixed = Some(shiki_syntax::Span {
                    end: self.tokens[last].span.end,
                    ..self.tokens[first].span
                });
            }
            let (open, close) = if grouped {
                ("(await (", "))")
            } else {
                ("(await ", ")")
            };
            // Only a block or an `if` may follow `else`.
            if self.else_branch(start).is_some() {
                branches.insert(start, self.chain_end(dot + 2));
            }
            out.opens.entry(start).or_default().push(open);
            out.closes.insert(dot, close);
        }
        for (start, end) in branches {
            out.opens.entry(start).or_default().push("{ ");
            out.ends.insert(end);
        }
        out
    }

    /// The awaited operand, by its first and last token, when the postfix
    /// await of `start..dot` is the operand of a prefix await or awaits one.
    fn mixed_operand(&self, start: usize, dot: usize) -> Option<(usize, usize)> {
        let (mut first, mut last) = (start, dot + 1);
        while first > 0 && self.word(first - 1) == "(" && self.pair[first - 1] == last + 1 {
            first -= 1;
            last += 1;
        }
        let next = self.word(last + 1);
        let continued = next == "." || matches!(next, "[" | "(") && !self.fresh[last + 1];
        if first > 0 && self.is_prefix_await(first - 1) && !continued {
            return Some((first, last));
        }
        // `(await f()).await`
        let (mut first, mut last) = (start, dot - 1);
        while self.word(first) == "(" && self.pair[first] == last && first + 1 < last {
            first += 1;
            last -= 1;
        }
        let (operand, tried) = self.chain_start(last + 1)?;
        (first > start && self.is_prefix_await(first) && operand == first + 1 && !tried)
            .then_some((start, dot - 1))
    }

    /// Close the block of an `else if` chain that ends before `i`.
    fn close_branch(&self, out: &mut Rewrite<'a>, i: usize, cursor: usize) -> usize {
        if !self.awaits.ends.contains(&i) {
            return cursor;
        }
        let end = self.tokens[i - 1].span.end;
        out.copy(cursor..end);
        out.insert(" }");
        end
    }

    fn open_awaits(&self, out: &mut Rewrite<'a>, i: usize) {
        for prefix in self.awaits.opens.get(&i).into_iter().flatten().rev() {
            out.insert(prefix);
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
    ) -> Rewrite<'a> {
        let mut out = Rewrite::new(self.source);
        // The method of `.=` already opened the awaits around its receiver.
        let mut opened = usize::MAX;
        while i < end {
            let start = self.tokens[i].span.start;
            cursor = self.close_branch(&mut out, i, cursor);
            if i != opened && self.awaits.opens.contains_key(&i) {
                out.copy(cursor..start);
                self.open_awaits(&mut out, i);
                cursor = start;
            }
            if let Some(close) = self.awaits.closes.get(&i) {
                let stop = self.tokens[i + 1].span.end;
                out.copy(cursor..start);
                out.replace(start..stop, close);
                cursor = stop;
                i += 2;
            } else if self.word(i) == "."
                && self.word(i + 1) == "="
                && self.tokens[i].span.end == self.tokens[i + 1].span.start
                && i > 0
                && self.call_open(i + 2).is_some()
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
                self.open_awaits(&mut out, i + 2);
                opened = i + 2;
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
            } else if depth < 96
                && !self.preserve_traces
                && self.is_trace(i)
                && self.pair[i + 2] < end
            {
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
        cursor = self.close_branch(&mut out, end, cursor);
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
            ("get()[0].step().await", "(await xs.get()[0].step())"),
            ("a().await.b()", "(await xs.a()).b()"),
            ("a().await.b().await?", "(await (await xs.a()).b())?"),
        ] {
            assert_eq!(
                prepare_host("case", format!("xs .= {rhs}"), true),
                format!("xs = {expected}")
            );
        }
    }

    #[test]
    fn postfix_awaits_become_prefixes() {
        for (written, expected) in [
            ("make(1)?.go().await?", "(await (make(1)?.go()))?"),
            (
                "fetch(1).await?.go().await?",
                "(await ((await fetch(1))?.go()))?",
            ),
            ("-f().await", "-(await f())"),
            ("a - f().await", "a - (await f())"),
            ("!f().await", "!(await f())"),
            ("f()\n  .await\n  .n", "(await f()\n  )\n  .n"),
            ("x\n(f)(1).await", "x\n(await (f)(1))"),
            ("f(g(1).await).await[0]", "(await f((await g(1))))[0]"),
            (
                "[f().await, a[1](2).await]",
                "[(await f()), (await a[1](2))]",
            ),
            ("await f()?.g().await", "(await (await f()?.g()))"),
            ("await f(g().await)?", "await f((await g()))?"),
            ("W { n: 1 }.go().await", "(await W { n: 1 }.go())"),
            ("P[Int] { n: 1 }.go().await", "(await P[Int] { n: 1 }.go())"),
            (
                "let a = if c { f } else { g }.go().await",
                "let a = (await if c { f } else { g }.go())",
            ),
            (
                "match f().await { A => W { n }.go().await }",
                "match (await f()) { A => (await W { n }.go()) }",
            ),
            (
                "async fn(x: Int) -> Int effects { Async } { x }(1).await",
                "(await async fn(x: Int) -> Int effects { Async } { x }(1))",
            ),
            ("m!(1).go().await", "(await m!(1).go())"),
            (".Ready(1).go().await", "(await .Ready(1).go())"),
            ("return (f()).await", "return (await (f()))"),
            ("x |> m.f(2).await?", "(await (x |> m.f(2)))?"),
            ("a + -b |> f |> g.await", "(await (a + -b |> f |> g))"),
            (
                "a |> if b { f } else { g }.await",
                "a |> (await if b { f } else { g })",
            ),
            ("for x in y |> f.await {}", "for x in (await (y |> f)) {}"),
            ("a ?? f().await", "a ?? (await f())"),
            ("a ?? .Def.go().await", "a ?? (await .Def.go())"),
            ("a ??\n  .Def.go().await", "a ??\n  (await .Def.go())"),
            ("a ?? (f()).await", "a ?? (await (f()))"),
            ("a?? (f()).await", "a?? (await (f()))"),
            ("a ?? -f().await", "a ?? -(await f())"),
            ("a??.go().await", "(await (a??.go()))"),
            ("a??(1).await", "(await (a??(1)))"),
            ("f()./*c*/await", "(await f())"),
            ("f(). // c\n  await", "(await f())"),
            (
                "if a { 1 } else { 2 } + W { n: 3 }.go().await",
                "if a { 1 } else { 2 } + (await W { n: 3 }.go())",
            ),
            (
                "if a { 1 } else if b { 2 } else { 3 } + P[Int] { n: 3 }.go().await",
                "if a { 1 } else if b { 2 } else { 3 } + (await P[Int] { n: 3 }.go())",
            ),
            (
                "match 1 { _ => 2 } + W { n: 3 }.go().await",
                "match 1 { _ => 2 } + (await W { n: 3 }.go())",
            ),
            (
                "fn(x: Int) -> Int { x }(1) + W { n: 3 }.go().await",
                "fn(x: Int) -> Int { x }(1) + (await W { n: 3 }.go())",
            ),
            (
                "fn(x: Int) -> Int effects { E } { x }(1) + m.W { n: 3 }.await",
                "fn(x: Int) -> Int effects { E } { x }(1) + (await m.W { n: 3 })",
            ),
            (
                "{ 1 } + W { n: 3 }.go().await",
                "{ 1 } + (await W { n: 3 }.go())",
            ),
            (
                "1 + if a { 1 } else { 2 }.go().await",
                "1 + (await if a { 1 } else { 2 }.go())",
            ),
            (
                "if a { 1 } else { 2 } + { f }.go().await",
                "if a { 1 } else { 2 } + (await { f }.go())",
            ),
            (
                "if a { 1 } else { 2 } + match b { _ => f }.go().await",
                "if a { 1 } else { 2 } + (await match b { _ => f }.go())",
            ),
            (
                "match if a { b } else { c } { _ => f }.go().await",
                "(await match if a { b } else { c } { _ => f }.go())",
            ),
            (
                "if let P { a } = b && let Q { c } = d { f } else { g }.go().await",
                "(await if let P { a } = b && let Q { c } = d { f } else { g }.go())",
            ),
            (
                "if a.await { f } else if b.await { g } else { h }.await",
                "if (await a) { f } else { (await if (await b) { g } else { h }) }",
            ),
            (
                "if a { 1 } else if b { 2 } else if c { f } else { g }?.h().await?",
                "if a { 1 } else if b { 2 } else { (await (if c { f } else { g }?.h()))? }",
            ),
            (
                "f(if a { 1 } else if b { f } else { g }.await.h().await[0].n ?? 1)",
                "f(if a { 1 } else { (await (await if b { f } else { g }).h())[0].n } ?? 1)",
            ),
            (
                "if a { 1 } else if b { 2 } else { 3 } |> f.await",
                "(await (if a { 1 } else if b { 2 } else { 3 } |> f))",
            ),
            (
                "match { a } { _ => f }.go().await",
                "(await match { a } { _ => f }.go())",
            ),
            (
                "'a: loop { break 'a f }.go().await",
                "(await 'a: loop { break 'a f }.go())",
            ),
            (
                "let f: fn(Int) -> Int = W { n: 3 }.go().await",
                "let f: fn(Int) -> Int = (await W { n: 3 }.go())",
            ),
            ("t.0.f().await.1", "(await t.0.f()).1"),
        ] {
            assert_eq!(prepare_host("case", written.into(), true), expected);
        }
        for same in [
            "\"f().await\"",
            "f() // g().await",
            "/* f().await */ await f()",
            "r\"f().await\"",
            "f().await()",
        ] {
            assert_eq!(prepare_host("case", same.into(), true), same);
        }
    }

    #[test]
    fn postfix_awaits_keep_their_written_location() {
        assert_eq!(
            place("  名前(1 / z).await\n", "  (await 名前(«1 / z»))\n"),
            "1:6 1 / z"
        );
        assert_eq!(
            place("  let a = f(1).await?\n", "  let a = («await f(1)»)?\n"),
            "1:11 f(1)"
        );
        assert_eq!(
            place("  let a = f(1).await?\n", "  let a = «(await f(1))?»\n"),
            "1:11 f(1).await?"
        );
        assert_eq!(
            place(
                "  f().await?.g(b).await\n",
                "  (await ((await f())?.g(«b»)))\n"
            ),
            "1:16 b"
        );
    }

    #[test]
    fn both_forms_of_await_do_not_combine() {
        for (source, operand) in [
            ("await f().await", "f().await"),
            ("await f().await?", "f().await"),
            ("await f()./*c*/await", "f()./*c*/await"),
            ("-await (f().await)", "(f().await)"),
            ("(await f(1)).await", "(await f(1))"),
            ("await f().await.await", "f().await.await"),
        ] {
            let d = check_awaits("case", source).unwrap_err();
            assert_eq!(
                (d.code, &source[d.span.start..d.span.end]),
                ("SHK-E002", operand)
            );
        }
        for source in [
            "await f().await.g()",
            "await f()?.g().await",
            "await f(g().await)",
            "(await f()).g().await",
            "(await f()?).await",
            "x.await\nawait f()",
        ] {
            assert!(check_awaits("case", source).is_ok(), "{source}");
        }
    }

    #[test]
    fn uppercase_override_requires_declaration_tokens() {
        let source = "impl X { fn  to_uppercase(self: X) -> X { self } }";
        let input = format!("{source}\nfn f(x: X) -> X {{ x.to_uppercase() }}");
        assert_eq!(prepare_host("case", input.clone(), true), input);
    }
}
