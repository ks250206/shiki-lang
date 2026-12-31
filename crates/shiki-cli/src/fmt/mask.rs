//! Stand-ins for syntax that only Stage 2 parses (ADR 0310). The frozen
//! formatter lays out `f"..."` and the effects of ADR 0398 once they look
//! like calls, traits and names. Each stand-in has its text back afterwards,
//! where `compiler/format.shiki` would put it.
use crate::imports::{Part, f_string_parts};
use crate::origin::{self, Origin};
use shiki_syntax::{Diagnostic, EFFECTS, Fallible, Kind, Span, Token, lex, lex_recovering};
use std::collections::BTreeSet;
use std::ops::Range;

type Edits = Vec<(usize, usize, String)>;

/// The text for the frozen formatter and where each part of it was written.
pub struct Masked {
    pub text: String,
    origin: Origin,
}

impl Masked {
    fn new(source: &str, edits: &Edits) -> Self {
        let (text, origin) = origin::apply(source, edits);
        Self { text, origin }
    }

    /// Move an error in the masked text to its place in `source`.
    pub fn place(&self, source: &str, mut error: Diagnostic) -> Diagnostic {
        error.span = self.origin.span(&self.text, source, error.span);
        error
    }
}

fn error(code: &'static str, start: usize, end: usize, message: impl Into<String>) -> Diagnostic {
    let span = Span {
        start,
        end,
        ..Span::default()
    };
    Diagnostic::new(code, span, message)
}

fn unused_name(source: &str, letter: char) -> String {
    (0..)
        .map(|n| format!("{letter}{n:04}"))
        .find(|name| !source.contains(name.as_str()))
        .expect("a source has finitely many names")
}

fn is_blank(kind: Kind, text: &str) -> bool {
    kind == Kind::Trivia && text.trim().is_empty()
}

/// `f"a{x}b{y:04}"` as the call `z0000(x)(y)`, and `f"a"` as `z0000()`.
pub struct Strings<'a> {
    pub masked: Masked,
    name: String,
    /// The written parts of each f-string, with the format of a field.
    parts: Vec<Vec<&'a str>>,
}

/// A bracket of the code, or a field of an f-string.
enum Frame {
    Bracket,
    Field {
        string: usize,
        /// The offset of the brace.
        open: usize,
        empty: bool,
        /// The colon before the format.
        colon: Option<usize>,
    },
}

const UNEXPECTED: &str = "expected '}' after interpolation expression";

impl<'a> Strings<'a> {
    pub fn mask(source: &'a str) -> Fallible<Option<Self>> {
        let parts = f_string_parts(source);
        if parts.is_empty() {
            return Ok(None);
        }
        let name = unused_name(source, 'z');
        let guard = guard(&name);
        // Brackets at the places of the parts. Every token of the code stays
        // where it is.
        let mut code = source.as_bytes().to_vec();
        for part in &parts {
            let Range { start, end } = part.range.clone();
            code[start..end].fill(b' ');
            code[start] = if part.first { b'(' } else { b')' };
            if part.first || !part.last {
                code[end - 1] = if part.last { b')' } else { b'(' };
            }
        }
        let code = String::from_utf8(code).expect("a part ends between characters");
        let (tokens, problems) = lex_recovering(&code);
        let mut edits = Edits::new();
        let mut strings: Vec<Vec<&str>> = Vec::new();
        let mut frames: Vec<Frame> = Vec::new();
        let mut rest = parts.iter().peekable();
        let mut skip = 0;
        let mut label = false;
        for (i, t) in tokens.iter().enumerate() {
            let Span { start, end, .. } = t.span;
            if start < skip || matches!(t.kind, Kind::Trivia | Kind::Newline) {
                continue;
            }
            if let Some(part) = rest.next_if(|part| part.range.start == start) {
                skip = part.range.end;
                label = false;
                check_text(source, part)?;
                let (string, from) = if part.first {
                    fill(&mut frames);
                    strings.push(Vec::new());
                    (strings.len() - 1, start)
                } else {
                    let Some(Frame::Field {
                        string,
                        open,
                        empty,
                        colon,
                    }) = frames.pop()
                    else {
                        return Err(error("SHK-P001", start, start + 1, UNEXPECTED));
                    };
                    if empty {
                        return Err(error(
                            "SHK-P001",
                            open,
                            start + 1,
                            "expected expression in interpolation",
                        ));
                    }
                    if let Some(colon) = colon
                        && !valid_format(&source[colon + 1..start])
                    {
                        return Err(error(
                            "SHK-P001",
                            colon,
                            start,
                            "invalid interpolation format specifier",
                        ));
                    }
                    (string, colon.unwrap_or(start))
                };
                let mask = match (part.first, part.last) {
                    (true, true) => format!("{name}()"),
                    (true, false) => format!("{name}("),
                    (false, true) => ")".into(),
                    (false, false) => ")(".into(),
                };
                edits.push((from, part.range.end, mask));
                strings[string].push(&source[from..part.range.end]);
                if !part.last {
                    frames.push(Frame::Field {
                        string,
                        open: part.range.end - 1,
                        empty: true,
                        colon: None,
                    });
                }
                continue;
            }
            let word = t.text(&code);
            if let Some(Frame::Field {
                open, colon, empty, ..
            }) = frames.last_mut()
            {
                if colon.is_some() {
                    continue;
                }
                match word {
                    // The scan saw a literal here that has no end.
                    "}" => return Err(unclosed(*open)),
                    ":" if !label => {
                        *colon = Some(start);
                        continue;
                    }
                    "," | ";" | ")" | "]" => {
                        return Err(error("SHK-P001", start, end, UNEXPECTED));
                    }
                    // `(await e)?` loses its parentheses in the operand of a
                    // bracket, but not at the start of a field.
                    "(" if *empty && next_word(&code, &tokens[i + 1..]) == "await" => {
                        edits.push((start, start, guard.clone()));
                    }
                    _ => {}
                }
            }
            fill(&mut frames);
            label = t.kind == Kind::Label;
            match word {
                "(" | "[" | "{" => frames.push(Frame::Bracket),
                ")" | "]" | "}" => {
                    frames.pop();
                }
                _ => {}
            }
        }
        let open = frames.iter().rev().find_map(|frame| match frame {
            Frame::Field { open, .. } => Some(*open),
            Frame::Bracket => None,
        });
        if let Some(open) = open {
            return Err(unclosed(open));
        }
        if let Some(problem) = problems.into_iter().next() {
            return Err(problem);
        }
        if rest.next().is_some() {
            return Err(changed());
        }
        Ok(Some(Self {
            masked: Masked::new(source, &edits),
            name,
            parts: strings,
        }))
    }

    /// Put the f-strings back. A field is no bracket for the layout of Stage
    /// 2: it neither indents its lines nor keeps the line breaks to itself.
    /// So lay out the lines again from the brackets that are left.
    pub fn restore(&self, formatted: &str) -> Fallible<String> {
        // An open bracket of `formatted`: the level of its contents, and the
        // f-string and the part before the field that it stands for.
        struct Open {
            inner: usize,
            field: Option<(usize, usize)>,
        }
        // An open bracket of the output.
        struct Real {
            brace: bool,
            inner: usize,
            multiline: bool,
        }
        let guard = guard(&self.name);
        let mut out = String::with_capacity(formatted.len());
        let mut masked: Vec<Open> = Vec::new();
        let mut real: Vec<Real> = Vec::new();
        // The indentation of the current line, before and after.
        let (mut old, mut new) = (0, 0);
        let mut strings = 0;
        let mut end = 0;
        // What the token before asks of the space before the next one.
        let mut glue = false;
        let mut after_comment = false;
        let mut after_string = false;
        let mut after_open = false;
        let tokens = lex(formatted)?;
        let mut tokens = tokens
            .iter()
            .filter(|t| t.kind != Kind::Newline && !is_blank(t.kind, t.text(formatted)))
            .peekable();
        while let Some(t) = tokens.next() {
            if t.kind == Kind::Eof {
                break;
            }
            let word = t.text(formatted);
            let gap = &formatted[end..t.span.start];
            end = t.span.end;
            let mut breaks = gap.matches('\n').count();
            let mut extra = 0;
            let closes = matches!(word, ")" | "]" | "}") && t.kind == Kind::Symbol;
            let closed = if closes { masked.pop() } else { None };
            if breaks > 0 {
                old = (gap.len() - gap.rfind('\n').unwrap() - 1) / 2;
                let base = match &closed {
                    Some(open) => open.inner - 1,
                    None => masked.last().map_or(0, |open| open.inner),
                };
                extra = old.saturating_sub(base);
            }
            let field = closed.as_ref().and_then(|open| open.field);
            let mut base = real.last().map_or(0, |open| open.inner);
            if closes && field.is_none() {
                base = base.saturating_sub(1);
                if let Some(open) = real.pop()
                    && open.brace
                    && open.multiline
                {
                    breaks = breaks.max(1);
                }
            }
            if breaks > 0 {
                new = base + extra;
                out.push_str(if breaks > 1 { "\n\n" } else { "\n" });
                out.push_str(&"  ".repeat(new));
                if let Some(open) = real.last_mut() {
                    open.multiline = true;
                }
            } else if field.is_some() && after_comment
                || after_string && word == "("
                // `{{` would be text.
                || after_open && word == "{"
            {
                out.push(' ');
            } else if !(glue && t.kind != Kind::Trivia) {
                out.push_str(gap);
            }
            // A sign at the start of a line of a block has one operand.
            glue = breaks > 0
                && matches!(word, "-" | "?")
                && masked.last().is_some_and(|open| open.field.is_some())
                && real.last().is_none_or(|open| open.brace);
            after_comment = t.kind == Kind::Trivia;
            after_string = false;
            after_open = false;
            let next = if word == self.name {
                strings += 1;
                Some((strings - 1, 0))
            } else {
                field.map(|(string, part)| (string, part + 1))
            };
            if let Some((string, part)) = next {
                let parts = self.parts.get(string).ok_or_else(changed)?;
                out.push_str(parts[part]);
                after_string = part + 1 == parts.len();
                after_open = !after_string;
                // The bracket after the name or between two fields. A string
                // without a field has the one pair of a call.
                let brackets = match (word == self.name, after_string) {
                    (true, true) => 2,
                    (_, false) => 1,
                    (false, true) => 0,
                };
                for _ in 0..brackets {
                    end = tokens.next().ok_or_else(changed)?.span.end;
                }
                if !after_string {
                    masked.push(Open {
                        inner: old + 1,
                        field: Some((string, part)),
                    });
                }
                continue;
            }
            if word == guard {
                continue;
            }
            out.push_str(word);
            if matches!(word, "(" | "[" | "{") {
                masked.push(Open {
                    inner: old + 1,
                    field: None,
                });
                real.push(Real {
                    brace: word == "{",
                    inner: new + 1,
                    multiline: false,
                });
            }
        }
        out.push('\n');
        // Fail closed, as the frozen formatter does for its tokens.
        let kept = Strings::mask(&out)?.is_some_and(|again| again.parts == self.parts);
        if kept { Ok(out) } else { Err(changed()) }
    }
}

fn unclosed(open: usize) -> Diagnostic {
    error(
        "SHK-P001",
        open,
        open + 1,
        "unclosed '{' in interpolated string",
    )
}

fn changed() -> Diagnostic {
    error("SHK-F001", 0, 0, "formatting would change tokens")
}

fn guard(name: &str) -> String {
    format!("{name}y")
}

fn fill(frames: &mut [Frame]) {
    if let Some(Frame::Field { empty, .. }) = frames.last_mut() {
        *empty = false;
    }
}

fn next_word<'a>(source: &'a str, tokens: &[Token]) -> &'a str {
    tokens
        .iter()
        .find(|t| !matches!(t.kind, Kind::Trivia | Kind::Newline))
        .map_or("", |t| t.text(source))
}

/// `segment` of `compiler/lexer.shiki`, for a part without its format.
fn check_text(source: &str, part: &Part) -> Fallible<()> {
    let start = part.range.start;
    let text = &source[part.range.clone()];
    let from = if part.first { 2 } else { 1 };
    let fail =
        |start: usize, end: usize, message: &str| Err(error("SHK-P001", start, end, message));
    let mut chars = text[from..].char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        let at = start + from + i;
        match c {
            '\r' | '\n' => return fail(start, at, "unterminated interpolated string"),
            '"' => return Ok(()),
            '{' if chars.next_if(|&(_, c)| c == '{').is_none() => return Ok(()),
            '}' if chars.next_if(|&(_, c)| c == '}').is_none() => {
                return fail(at, at + 1, "unmatched '}' in interpolated string; use '}}'");
            }
            '\\' if chars.next().is_some_and(|(_, c)| c == 'u')
                && chars.next_if(|&(_, c)| c == '{').is_some() =>
            {
                while chars.next_if(|(_, c)| c.is_ascii_hexdigit()).is_some() {}
                if chars.next_if(|&(_, c)| c == '}').is_none() {
                    let end = chars
                        .peek()
                        .map_or(part.range.end, |(i, _)| start + from + i);
                    return fail(start, end, "invalid Unicode escape");
                }
            }
            _ => {}
        }
    }
    fail(start, part.range.end, "unterminated interpolated string")
}

/// `format_spec` of `compiler/lexer.shiki`.
fn valid_format(spec: &str) -> bool {
    if matches!(spec, "x" | "X" | "o" | "b") {
        return true;
    }
    let number = |digits: &str, limit: u64| {
        !digits.is_empty()
            && digits.bytes().all(|b| b.is_ascii_digit())
            && digits.parse::<u64>().is_ok_and(|n| n <= limit)
    };
    let (head, precision) = match spec.split_once('.') {
        Some((head, tail)) => (head, Some(tail.strip_suffix('f').unwrap_or(tail))),
        None => (spec, None),
    };
    let (head, group) = match head.strip_suffix(',') {
        Some(head) => (head, true),
        None => (head, false),
    };
    let (digits, aligned) = match head.strip_prefix(['<', '>']) {
        Some(digits) => (digits, true),
        None => (head, false),
    };
    precision.is_none_or(|p| number(p, 18))
        && !(group && !aligned && digits.starts_with('0'))
        && if digits.is_empty() {
            !aligned && (group || precision.is_some())
        } else {
            number(digits, 1_048_576)
        }
}

/// The effects of ADR 0398. `effect Log { ... }` stands as a trait,
/// `effect group IO = { ... }` as the alias of a function type, an effect with
/// type arguments as a plain name, and the clauses of a handler as a record
/// with a name.
pub struct Effects {
    pub masked: Masked,
    /// Whether the text ends with declarations after `DECLARED`.
    pub declares: bool,
    name: String,
    /// Whether each `trait` and `type` of the text is an effect.
    keywords: Vec<bool>,
    /// The formatted text of each numbered name.
    applied: Vec<String>,
}

/// The type before the row of `effect group`, around an unused name.
const ROW: (&str, &str) = ("fn() -> ", " effects ");

/// The tokens that are no trivia, with the brackets paired.
struct Words<'a> {
    source: &'a str,
    tokens: Vec<Token>,
    /// Whether a line break stands before the token.
    fresh: Vec<bool>,
    pair: Vec<usize>,
}

impl<'a> Words<'a> {
    fn new(source: &'a str) -> Fallible<Self> {
        let mut tokens: Vec<Token> = Vec::new();
        let mut fresh = Vec::new();
        let mut pair = Vec::new();
        let mut open: Vec<usize> = Vec::new();
        let mut newline = false;
        for t in lex(source)? {
            match t.kind {
                Kind::Trivia => continue,
                Kind::Newline => {
                    newline = true;
                    continue;
                }
                _ => {}
            }
            let i = tokens.len();
            pair.push(i);
            match t.text(source) {
                "(" | "[" | "{" => open.push(i),
                ")" | "]" | "}" => {
                    if let Some(first) = open.pop() {
                        pair[first] = i;
                        pair[i] = first;
                    }
                }
                _ => {}
            }
            tokens.push(t);
            fresh.push(std::mem::take(&mut newline));
        }
        Ok(Self {
            source,
            tokens,
            fresh,
            pair,
        })
    }

    fn word(&self, i: usize) -> &'a str {
        self.tokens.get(i).map_or("", |t| t.text(self.source))
    }

    fn is_name(&self, i: usize) -> bool {
        self.tokens.get(i).is_some_and(|t| t.kind == Kind::Ident)
    }

    /// The token after the bracket at `i`, or `i` without one.
    fn after(&self, i: usize, open: &str) -> usize {
        if self.word(i) == open {
            self.pair[i].max(i) + 1
        } else {
            i
        }
    }

    /// `group_alias` of `compiler/parser.shiki`: `group` is no keyword.
    fn is_alias(&self, effect: usize) -> bool {
        self.word(effect + 1) == "group"
            && self.is_name(effect + 2)
            && self.word(effect + 2).starts_with(char::is_uppercase)
            && !self.fresh[effect + 1]
            && !self.fresh[effect + 2]
    }

    /// The rules of an `effect group` that no other row has.
    fn check_labels(&self, key: usize, open: usize) -> Fallible<()> {
        let mut i = open + 1;
        let mut empty = true;
        while i < self.pair[open] {
            if self.word(i) == "Async" && self.word(i - 1) != "." {
                return Err(self.error(
                    i,
                    i,
                    "an effect group cannot contain Async: an async declaration names it itself",
                ));
            }
            empty &= matches!(self.word(i), "," | ";");
            i = self.pair[i].max(i) + 1;
        }
        if empty {
            return Err(self.error(key, key, "an effect group names at least one effect"));
        }
        Ok(())
    }

    fn error(&self, first: usize, last: usize, message: impl Into<String>) -> Diagnostic {
        let end = self.tokens.len() - 1;
        let (start, end) = (first.min(end), last.min(end));
        error(
            "SHK-E001",
            self.tokens[start].span.start,
            self.tokens[end].span.end,
            message,
        )
    }

    /// The type parameters of an effect have no bounds.
    fn check_parameters(&self, open: usize) -> Fallible<()> {
        if self.word(open) != "[" {
            return Ok(());
        }
        match (open + 1..self.pair[open]).find(|&i| matches!(self.word(i), ":" | "const")) {
            Some(i) => {
                let name = if self.word(i) == ":" { i - 1 } else { i + 1 };
                Err(self.error(name, name, "an effect takes type parameters without bounds"))
            }
            None => Ok(()),
        }
    }

    /// The rules of `read_group` in `compiler/parser.shiki` that a trait does
    /// not have. The frozen parser reads the signatures themselves.
    fn check_operations(&self, key: usize, open: usize) -> Fallible<()> {
        let close = self.pair[open];
        let mut seen = BTreeSet::new();
        let mut i = open + 1;
        while i < close {
            if matches!(self.word(i), "," | ";") {
                i += 1;
                continue;
            }
            if self.word(i) != "fn" {
                let mut wrong = self.error(i, i, "expected 'fn' of an effect operation");
                wrong.code = "SHK-P001";
                return Err(wrong);
            }
            let name = i + 1;
            let word = self.word(name);
            if self.word(name + 1) == "[" {
                return Err(self.error(
                    name + 1,
                    self.pair[name + 1],
                    "an effect operation has no type parameters of its own; declare them on the effect",
                ));
            }
            if word == "handle" {
                return Err(self.error(
                    name,
                    name,
                    "'handle' installs the handler of an effect group; name the operation differently",
                ));
            }
            if word.starts_with(char::is_uppercase) {
                return Err(self.error(
                    name,
                    name,
                    "the operation of an effect group starts with a lowercase letter",
                ));
            }
            if !seen.insert(word) {
                return Err(self.error(name, name, format!("duplicate operation '{word}'")));
            }
            i = name + 1;
            while i < close {
                match self.word(i) {
                    "," | ";" => break,
                    // `-> fn(Int) -> Int` is a type.
                    "fn" if self.word(i - 1) != "->" => break,
                    "{" => return Err(self.error(i, i, "an effect operation has no body")),
                    clause @ ("effects" | "requires" | "ensures" | "decreases") => {
                        return Err(self.error(
                            i,
                            i,
                            format!("an effect operation has no '{clause}' clause"),
                        ));
                    }
                    _ => i = self.pair[i].max(i) + 1,
                }
            }
        }
        if seen.is_empty() {
            return Err(self.error(key, key, "an effect declares at least one operation"));
        }
        Ok(())
    }
}

impl Effects {
    /// `layout` formats a source for the frozen parser.
    pub fn mask(source: &str, layout: impl Fn(&str) -> Fallible<String>) -> Fallible<Option<Self>> {
        if !source.contains("effect") && !source.contains("handle") {
            return Ok(None);
        }
        let words = Words::new(source)?;
        let name = unused_name(source, 'Z');
        let mut edits = Edits::new();
        let mut keywords = Vec::new();
        let mut applied: Vec<String> = Vec::new();
        // The effects that only a declaration can make known to the parser.
        let mut declared = BTreeSet::new();
        // The type arguments after `i` fit on one line, as every name does.
        let apply =
            |i: usize, edits: &mut Edits, applied: &mut Vec<String>| -> Fallible<Option<String>> {
                let close = words.pair[i + 1];
                if words.word(i + 1) != "["
                    || close == i + 1
                    || words.fresh[i + 1..=close].contains(&true)
                {
                    return Ok(None);
                }
                let (start, end) = (words.tokens[i].span.start, words.tokens[close].span.end);
                let head = format!("type {name} = ");
                let line =
                    layout(&format!("{head}{}\n", &source[start..end])).map_err(|mut e| {
                        e.span.start = (start + e.span.start.saturating_sub(head.len())).min(end);
                        e.span.end = (start + e.span.end.saturating_sub(head.len())).min(end);
                        e
                    })?;
                let text = line.strip_prefix(&head).ok_or_else(changed)?.trim_end();
                let mask = format!("{name}x{}", applied.len());
                applied.push(text.to_owned());
                edits.push((start, end, mask.clone()));
                Ok(Some(mask))
            };
        // The effects with type arguments in the row that opens at `open`.
        let row = |open: usize,
                   edits: &mut Edits,
                   applied: &mut Vec<String>,
                   declared: &mut BTreeSet<String>|
         -> Fallible<()> {
            if words.pair[open] == open {
                // The declarations at the end would continue the row.
                let (line, column) = crate::line_column(source, words.tokens[open].span.start);
                return Err(error(
                    "SHK-P001",
                    source.len(),
                    source.len(),
                    format!("unclosed '{{' opened at {line}:{column}"),
                ));
            }
            let first = applied.len();
            let mut i = open + 1;
            while i < words.pair[open] && words.word(i) != "|" {
                if words.is_name(i)
                    && let Some(mask) = apply(i, edits, applied)?
                {
                    declared.insert(mask);
                    let (text, others) = applied[first..].split_last().expect("just added");
                    if words.word(i - 1) != "." && others.contains(text) {
                        let message = format!("duplicate effect '{text}'");
                        return Err(words.error(i, words.pair[i + 1], message));
                    }
                }
                i = words.after(i + 1, "[");
            }
            Ok(())
        };
        let declare = |effect: &str, declared: &mut BTreeSet<String>| {
            if effect.starts_with(char::is_uppercase) && !EFFECTS.contains(&effect) {
                declared.insert(effect.to_owned());
            }
        };
        let mut depth = 0usize;
        for i in 0..words.tokens.len() {
            match words.word(i) {
                "(" | "[" | "{" => depth += 1,
                ")" | "]" | "}" => depth = depth.saturating_sub(1),
                "trait" | "type" => keywords.push(false),
                "effect" if depth == 0 && words.is_alias(i) => {
                    let key = i + 2;
                    words.check_parameters(key + 1)?;
                    let equals = words.after(key + 1, "[");
                    let open = equals + 1;
                    if words.word(equals) == "=" && words.word(open) != "{" {
                        let mut wrong = words.error(open, open, "expected '{'");
                        wrong.code = "SHK-P001";
                        return Err(wrong);
                    }
                    let [effect, group, alias] = [i, i + 1, key].map(|i| words.tokens[i].span);
                    edits.push((effect.start, effect.end, "type".into()));
                    keywords.push(true);
                    // Comments between the two words stay with them.
                    let between = source[group.end..alias.start].trim();
                    let space = if between.is_empty() { "" } else { " " };
                    edits.push((group.start, alias.end, format!("{name}x{}", applied.len())));
                    applied.push(format!("group{space}{between} {}", words.word(key)));
                    declare(words.word(key), &mut declared);
                    if words.word(open) == "{" {
                        let start = words.tokens[open].span.start;
                        edits.push((start, start, format!("{}{name}{}", ROW.0, ROW.1)));
                        row(open, &mut edits, &mut applied, &mut declared)?;
                        words.check_labels(key, open)?;
                    }
                }
                "effect" if depth == 0 && words.is_name(i + 1) && !words.fresh[i + 1] => {
                    let open = words.after(i + 2, "[");
                    if words.word(open) == "{" && !words.fresh[open] {
                        words.check_parameters(i + 2)?;
                        if words.pair[open] > open {
                            words.check_operations(i + 1, open)?;
                        }
                        let Span { start, end, .. } = words.tokens[i].span;
                        edits.push((start, end, "trait".into()));
                        keywords.push(true);
                        declare(words.word(i + 1), &mut declared);
                    } else if words.word(open) == "(" && open > i + 2 {
                        words.check_parameters(i + 2)?;
                        apply(i + 1, &mut edits, &mut applied)?;
                    }
                }
                "effects" if words.word(i + 1) == "{" => {
                    row(i + 1, &mut edits, &mut applied, &mut declared)?;
                }
                "handle" if i > 1 && words.word(i - 1) == "." && words.word(i + 1) == "(" => {
                    // `Store.handle(body, { get: ... })`
                    let mut j = i + 2;
                    while j < words.pair[i + 1] {
                        if words.word(j) == "{"
                            && words.word(j - 1) == ","
                            && words.is_name(j + 1)
                            && matches!(words.word(j + 2), ":" | ",")
                        {
                            let start = words.tokens[j].span.start;
                            edits.push((start, start, format!("{name} ")));
                        }
                        j = words.pair[j].max(j) + 1;
                    }
                }
                _ => {}
            }
        }
        if edits.is_empty() {
            return Ok(None);
        }
        // Clauses can hold the handler of another effect.
        edits.sort_by_key(|e| e.0);
        let declares = !declared.is_empty();
        if declares {
            let mut text = format!("\n{}\n", crate::bindings::DECLARED);
            for effect in declared {
                text.push_str(&format!("effect {effect}() -> Unit\n"));
            }
            edits.push((source.len(), source.len(), text));
        }
        Ok(Some(Self {
            masked: Masked::new(source, &edits),
            declares,
            name,
            keywords,
            applied,
        }))
    }

    pub fn restore(&self, formatted: &str) -> Fallible<String> {
        let mut out = String::with_capacity(formatted.len());
        let mut end = 0;
        let mut keywords = self.keywords.iter();
        for t in lex(formatted)? {
            if t.kind != Kind::Ident || t.span.start < end {
                continue;
            }
            let word = t.text(formatted);
            let text = if matches!(word, "trait" | "type") {
                if !*keywords.next().ok_or_else(changed)? {
                    continue;
                }
                "effect"
            } else if word == self.name {
                let before = &formatted[end..t.span.start];
                let after = &formatted[t.span.end..];
                // The space before the clauses goes too.
                let (before, rest) = match before.strip_suffix(ROW.0) {
                    Some(before) => (before, after.strip_prefix(ROW.1)),
                    None => (before, after.strip_prefix(' ')),
                };
                let rest = rest.filter(|rest| rest.starts_with('{'));
                end = formatted.len() - rest.ok_or_else(changed)?.len();
                out.push_str(before);
                continue;
            } else if let Some(n) = word.strip_prefix(&self.name) {
                let n = n.strip_prefix('x').and_then(|n| n.parse::<usize>().ok());
                n.and_then(|n| self.applied.get(n)).ok_or_else(changed)?
            } else {
                continue;
            };
            out.push_str(&formatted[end..t.span.start]);
            out.push_str(text);
            end = t.span.end;
        }
        if keywords.next().is_some() {
            return Err(changed());
        }
        out.push_str(&formatted[end..]);
        Ok(out)
    }
}
