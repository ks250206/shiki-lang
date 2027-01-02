use super::abi::{Output, text};
use regex::{Match, Regex, RegexBuilder};
use std::sync::{Mutex, PoisonError};
use std::{cell::RefCell, collections::VecDeque, rc::Rc};

// Keys include inline flags and are limited to 1024 bytes by run_result.
// Each level keeps this many patterns, the most recently used first.
const CACHE_SIZE: usize = 64;
struct Lru<T>(VecDeque<(String, T)>);

impl<T: Clone> Lru<T> {
    const fn new() -> Self {
        Self(VecDeque::new())
    }

    fn get(&mut self, pattern: &str) -> Option<T> {
        let i = self.0.iter().position(|(key, _)| key == pattern)?;
        if i != 0 {
            let entry = self.0.remove(i)?;
            self.0.push_front(entry);
        }
        Some(self.0[0].1.clone())
    }

    fn insert(&mut self, pattern: &str, value: T) {
        // Two threads can compile the same pattern at once.
        if self.get(pattern).is_none() {
            self.0.truncate(CACHE_SIZE - 1);
            self.0.push_front((pattern.into(), value));
        }
    }
}

// A thread uses its matchers, with their scratch pools, without a lock. A
// clone of a Regex shares the compiled program but has a pool of its own, so
// a new worker takes the program from the process instead of compiling it.
// Only a pattern that compiled enters either level.
thread_local! {
    static PATTERNS: RefCell<Lru<Rc<Program>>> = const { RefCell::new(Lru::new()) };
}
static PROGRAMS: Mutex<Lru<Program>> = Mutex::new(Lru::new());

fn compile_result(pattern: &str) -> Result<Rc<Program>, String> {
    if let Some(re) = PATTERNS.with(|cache| cache.borrow_mut().get(pattern)) {
        return Ok(re);
    }
    let programs = || PROGRAMS.lock().unwrap_or_else(PoisonError::into_inner);
    let shared = programs().get(pattern);
    let re = match shared {
        Some(re) => re,
        None => {
            let re = compile(pattern)?;
            programs().insert(pattern, re.clone());
            re
        }
    };
    let re = Rc::new(re);
    PATTERNS.with(|cache| cache.borrow_mut().insert(pattern, Rc::clone(&re)));
    Ok(re)
}

/// A matcher, and a scan for its captures if the pattern has a simple form.
#[derive(Clone, Debug)]
struct Program {
    re: Regex,
    delimited: Option<Delimited>,
}

impl std::ops::Deref for Program {
    type Target = Regex;
    fn deref(&self) -> &Regex {
        &self.re
    }
}

/// `open(.*?)close` or `open(.+?)close` between two literals, also after
/// `(?s)` (#1265). The engine already finds `open` with a literal search, but
/// then it runs three automata for the groups of each match. Here the match
/// at an `open` ends at the next `close`, unless a line ends before it.
#[derive(Clone, Debug)]
struct Delimited {
    open: Regex,
    close: Regex,
    widths: [usize; 2],
    nonempty: bool,
    lines: bool,
}

impl Delimited {
    fn new(pattern: &str) -> Option<Self> {
        let (lines, rest) = match pattern.strip_prefix("(?s)") {
            Some(rest) => (false, rest),
            None => (true, pattern),
        };
        let (open, rest) = literal(rest)?;
        let (nonempty, rest) = match rest.strip_prefix("(.*?)") {
            Some(rest) => (false, rest),
            None => (true, rest.strip_prefix("(.+?)")?),
        };
        let (close, "") = literal(rest)? else {
            return None;
        };
        let search = |text: &str| Regex::new(&regex::escape(text)).ok();
        Some(Self {
            widths: [open.len(), close.len()],
            open: search(&open)?,
            close: search(&close)?,
            nonempty,
            lines,
        })
    }

    /// The groups of the first match at or after `from`. `next` holds the
    /// start of a `close` with no other between it and an earlier search, so
    /// that all calls for one text read it a bounded number of times.
    fn find_at(&self, s: &str, from: usize, next: &mut usize) -> Option<[(usize, usize); 2]> {
        let mut from = from;
        loop {
            let start = self.open.find_at(s, from)?.start();
            let body = start + self.widths[0];
            let mut first = body;
            if self.nonempty {
                first += s[body..].chars().next()?.len_utf8();
            }
            if *next < first {
                // Without a `close` here there is none for a later `open`.
                *next = self.close.find_at(s, first)?.start();
            }
            let end = *next;
            let line = |b: &u8| *b == b'\n';
            match s.as_bytes()[body..end].iter().position(line) {
                Some(k) if self.lines => {
                    // Every `open` that ends at or before this line feed has
                    // it in the way too.
                    from = body + k + 1 - self.widths[0];
                    while !s.is_char_boundary(from) {
                        from += 1;
                    }
                }
                _ => return Some([(start, end + self.widths[1]), (body, end)]),
            }
        }
    }
}

/// The nonempty literal at the start of `pattern`, and the rest. Only plain
/// characters and escaped punctuation count.
fn literal(pattern: &str) -> Option<(String, &str)> {
    let mut text = String::new();
    let mut rest = pattern.chars();
    loop {
        let after = rest.as_str();
        match rest.next() {
            Some('\\') => match rest.next() {
                Some(c) if r"\.+*?()|[]{}^$#&-~".contains(c) => text.push(c),
                _ => return None,
            },
            Some(c) if !r".+*?()|[]{^$".contains(c) => text.push(c),
            _ => return (!text.is_empty()).then_some((text, after)),
        }
    }
}

fn compile(pattern: &str) -> Result<Program, String> {
    let build = |p: &str| {
        RegexBuilder::new(p)
            .size_limit(1 << 20)
            .dfa_size_limit(1 << 20)
            .nest_limit(64)
            .build()
            .map_err(|error| {
                let reason = match &error {
                    regex::Error::Syntax(text) => text
                        .rsplit_once("\nerror: ")
                        .map_or(text.as_str(), |(_, reason)| reason)
                        .to_owned(),
                    regex::Error::CompiledTooBig(limit) => {
                        format!("compiled regex exceeds size limit of {limit} bytes")
                    }
                    other => other.to_string(),
                };
                format!("invalid or oversized regex: {reason}")
            })
    };
    let program = |p: &str| {
        let re = build(p)?;
        let delimited = Delimited::new(p);
        Ok(Program { re, delimited })
    };
    match program(pattern) {
        Ok(re) => Ok(re),
        Err(error) => match literal_braces(pattern).map(|p| program(&p)) {
            Some(Ok(re)) => Ok(re),
            _ => Err(error),
        },
    }
}

const LIMIT: usize = 16 << 20;
fn span(m: Match<'_>) -> [usize; 2] {
    [m.start(), m.end()]
}

fn write_offset(out: &mut Vec<u8>, mut x: usize) {
    let mut digits = [0; 20];
    let mut at = digits.len();
    loop {
        at -= 1;
        digits[at] = b'0' + (x % 10) as u8;
        x /= 10;
        if x == 0 {
            break;
        }
    }
    out.extend_from_slice(&digits[at..]);
}

/// `[start,end]` or `null`, as serde_json writes them.
fn write_span(out: &mut Vec<u8>, span: Option<(usize, usize)>) {
    let Some((start, end)) = span else {
        return out.extend_from_slice(b"null");
    };
    out.push(b'[');
    write_offset(out, start);
    out.push(b',');
    write_offset(out, end);
    out.push(b']');
}

/// `pattern` with every `{` that cannot start a counted repetition escaped,
/// or None when there is none. A counted repetition is `{n}`, `{n,}` or
/// `{n,m}` (the engine allows spaces around the numbers); the braces of
/// `\x{..}`, `\u{..}`, `\U{..}`, `\p{..}`, `\P{..}` and `\b{start}` belong to
/// their escape. `}` is already a literal outside a repetition.
fn literal_braces(pattern: &str) -> Option<String> {
    let chars: Vec<char> = pattern.chars().collect();
    let mut out = String::with_capacity(pattern.len() + 8);
    let mut changed = false;
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '\\' {
            let escape = chars.get(i + 1).copied();
            let mut end = (i + 2).min(chars.len());
            let braced = match escape {
                Some('x' | 'u' | 'U' | 'p' | 'P') => chars.get(i + 2) == Some(&'{'),
                Some('b') => {
                    chars.get(i + 2) == Some(&'{')
                        && chars
                            .get(i + 3)
                            .is_some_and(|c| c.is_ascii_alphabetic() || *c == '-')
                }
                _ => false,
            };
            if braced {
                end = chars[i + 2..]
                    .iter()
                    .position(|&c| c == '}')
                    .map_or(chars.len(), |k| i + 2 + k + 1);
            }
            out.extend(&chars[i..end]);
            i = end;
            continue;
        }
        if c == '{' && !counted_repetition(&chars[i + 1..]) {
            out.push_str("\\{");
            changed = true;
        } else {
            out.push(c);
        }
        i += 1;
    }
    changed.then_some(out)
}

/// Whether `rest`, the text after a `{`, closes a counted repetition:
/// spaces, digits, spaces, then `}`, `,}` or `,` spaces digits spaces `}`.
fn counted_repetition(rest: &[char]) -> bool {
    fn number(rest: &[char], mut i: usize) -> Option<usize> {
        while rest.get(i).is_some_and(|c| c.is_whitespace()) {
            i += 1;
        }
        let digits = i;
        while rest.get(i).is_some_and(char::is_ascii_digit) {
            i += 1;
        }
        if i == digits {
            return None;
        }
        while rest.get(i).is_some_and(|c| c.is_whitespace()) {
            i += 1;
        }
        Some(i)
    }
    let Some(mut i) = number(rest, 0) else {
        return false;
    };
    if rest.get(i) == Some(&',') {
        i += 1;
        if rest.get(i) != Some(&'}') {
            match number(rest, i) {
                Some(end) => i = end,
                None => return false,
            }
        }
    }
    rest.get(i) == Some(&'}')
}

/// Matches one call visits, as in the interpreter.
const MATCHES: usize = if cfg!(target_family = "wasm") {
    65_536
} else {
    1 << 20
};
/// Encoded match positions. The interpreter has no such limit, so leave room
/// for its largest match count.
const SPANS: usize = if cfg!(target_family = "wasm") {
    LIMIT
} else {
    256 << 20
};
fn push(out: &mut String, s: &str) -> Result<(), String> {
    if out.len() + s.len() > LIMIT {
        return Err("regex output limit exceeded".into());
    }
    out.push_str(s);
    Ok(())
}

/// Reject a replacement template that names a group the pattern lacks.
fn check_template(re: &Regex, template: &str) -> Result<(), String> {
    let bytes = template.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'$' {
            i += 1;
            continue;
        }
        if bytes.get(i + 1) == Some(&b'$') {
            i += 2;
            continue;
        }
        let (name, braced, next) = if bytes.get(i + 1) == Some(&b'{') {
            match template[i + 2..].find('}') {
                Some(end) => (&template[i + 2..i + 2 + end], true, i + 3 + end),
                None => ("", true, i + 1),
            }
        } else {
            let end = template[i + 1..]
                .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                .map_or(template.len(), |k| i + 1 + k);
            (&template[i + 1..end], false, end)
        };
        i = next.max(i + 1);
        if name.is_empty() {
            continue;
        }
        let exists = match name.parse::<usize>() {
            Ok(n) => n < re.captures_len(),
            Err(_) => re.capture_names().flatten().any(|n| n == name),
        };
        if exists {
            continue;
        }
        let digits = name.bytes().take_while(u8::is_ascii_digit).count();
        return Err(if !braced && digits > 0 && digits < name.len() {
            format!(
                "no group named {name} in the replacement; write ${{{}}}{} for group {} followed by text",
                &name[..digits],
                &name[digits..],
                &name[..digits]
            )
        } else if braced {
            format!("no group ${{{name}}} in the pattern")
        } else {
            format!("no group ${name} in the pattern")
        });
    }
    Ok(())
}

// Validate references even when there are no matches. Check each append
// separately so repeated $0 cannot allocate an oversized intermediate.
fn expand(
    re: &Regex,
    mut template: &str,
    caps: Option<&regex::Captures<'_>>,
    out: &mut String,
) -> Result<(), String> {
    while let Some((before, tail)) = template.split_once('$') {
        push(out, before)?;
        if let Some(rest) = tail.strip_prefix('$') {
            push(out, "$")?;
            template = rest;
            continue;
        }
        let (name, rest) =
            if let Some(braced) = tail.strip_prefix('{').and_then(|s| s.split_once('}')) {
                braced
            } else {
                let n = tail
                    .bytes()
                    .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_')
                    .count();
                if n == 0 {
                    push(out, "$")?;
                    template = tail;
                    continue;
                }
                tail.split_at(n)
            };
        template = rest;
        if name.is_empty() {
            continue;
        }
        let idx = match name.parse::<usize>() {
            Ok(i) if i < re.captures_len() => i,
            _ => re
                .capture_names()
                .position(|n| n == Some(name))
                .ok_or_else(|| format!("no group ${name} in the pattern"))?,
        };
        if let Some(m) = caps.and_then(|c| c.get(idx)) {
            push(out, m.as_str())?;
        }
    }
    push(out, template)
}

fn replace(
    re: &Regex,
    s: &str,
    replacement: &str,
    all: bool,
    expand_groups: bool,
) -> Result<Vec<u8>, String> {
    if expand_groups {
        check_template(re, replacement)?;
    }
    let mut out = String::with_capacity(s.len().min(4096));
    let mut last = 0;
    let mut append = |i, m: Match<'_>, caps: Option<&regex::Captures<'_>>| {
        if i >= MATCHES {
            return Err("regex match limit exceeded".to_string());
        }
        push(&mut out, &s[last..m.start()])?;
        if expand_groups {
            expand(re, replacement, caps, &mut out)?;
        } else {
            push(&mut out, replacement)?;
        }
        last = m.end();
        Ok(())
    };
    let limit = if all { MATCHES + 1 } else { 1 };
    if expand_groups {
        for (i, caps) in re.captures_iter(s).take(limit).enumerate() {
            let m = caps
                .get(0)
                .ok_or_else(|| "pattern.replace failed".to_string())?;
            append(i, m, Some(&caps))?;
        }
    } else {
        for (i, m) in re.find_iter(s).take(limit).enumerate() {
            append(i, m, None)?;
        }
    }
    push(&mut out, &s[last..])?;
    Ok(out.into_bytes())
}

/// The groups of the matches of one pattern, in one text.
enum Groups<'a> {
    Engine(&'a Regex, regex::CaptureLocations),
    Delimited(&'a Delimited, [(usize, usize); 2], usize),
}

impl Groups<'_> {
    /// The first match at or after `from`. Its groups replace the last ones.
    fn read_at(&mut self, s: &str, from: usize) -> Option<(usize, usize)> {
        match self {
            Self::Engine(re, caps) => {
                let m = re.captures_read_at(caps, s, from)?;
                Some((m.start(), m.end()))
            }
            Self::Delimited(d, groups, next) => {
                *groups = d.find_at(s, from, next)?;
                Some(groups[0])
            }
        }
    }

    fn get(&self, i: usize) -> Option<(usize, usize)> {
        match self {
            Self::Engine(_, caps) => caps.get(i),
            Self::Delimited(_, groups, _) => groups.get(i).copied(),
        }
    }
}

fn captures(re: &Program, s: &str, op: &str, extra: &[&[u8]]) -> Result<Vec<u8>, String> {
    let index = match (op, extra) {
        (_, []) => None,
        ("captures" | "captures_all", [name]) => {
            let name = text(name).ok_or_else(|| "invalid UTF-8".to_string())?;
            Some(
                re.capture_names()
                    .position(|n| n == Some(name))
                    .ok_or_else(|| "unknown capture group name".to_string())?,
            )
        }
        _ => return Err(format!("pattern.{op} failed")),
    };
    let mut out = match op {
        "captures" => vec![],
        "segments" => b"[[".to_vec(),
        _ => vec![b'['],
    };
    let mut last = 0;
    // The matches of `captures_iter`, with one set of locations for all.
    let mut caps = match &re.delimited {
        Some(d) => Groups::Delimited(d, [(0, 0); 2], 0),
        None => Groups::Engine(re, re.capture_locations()),
    };
    let len = re.captures_len();
    let mut from = 0;
    let mut previous = None;
    let mut count = 0;
    while let Some((start, end)) = caps.read_at(s, from) {
        if start == end && previous == Some(end) {
            // An empty match may not touch the match before it.
            let Some(c) = s[from..].chars().next() else {
                break;
            };
            from += c.len_utf8();
            previous = None;
            continue;
        }
        from = end;
        previous = Some(from);
        if count >= MATCHES {
            return Err("regex match limit exceeded".into());
        }
        if count > 0 {
            out.push(b',');
        }
        count += 1;
        if op == "segments" {
            out.push(b'[');
            serde_json::to_writer(&mut out, &s[last..start]).map_err(|e| e.to_string())?;
            out.push(b',');
            last = end;
        }
        if let Some(idx) = index {
            write_span(&mut out, caps.get(idx));
        } else {
            out.push(b'[');
            for i in 0..len {
                if i > 0 {
                    out.push(b',');
                }
                write_span(&mut out, caps.get(i));
            }
            out.push(b']');
        }
        if out.len() > SPANS {
            return Err("regex output limit exceeded".into());
        }
        if op == "captures" {
            return Ok(out);
        }
        if op == "segments" {
            out.push(b']');
        }
    }
    if op == "captures" {
        return Ok(b"null".to_vec());
    }
    if op == "segments" {
        out.extend_from_slice(b"],");
        serde_json::to_writer(&mut out, &s[last..]).map_err(|e| e.to_string())?;
    }
    out.push(b']');
    if out.len() > SPANS {
        return Err("regex output limit exceeded".into());
    }
    Ok(out)
}

fn run_result(op: &str, args: &[&[u8]]) -> Result<Vec<u8>, String> {
    execute(op, args, false)
}

pub(super) fn execute(op: &str, args: &[&[u8]], native: bool) -> Result<Vec<u8>, String> {
    let [pattern, rest @ ..] = args else {
        return Err(format!("pattern.{op} failed"));
    };
    if op == "escape" && rest.is_empty() {
        if pattern.len() > LIMIT {
            return Err("regex input limit exceeded".into());
        }
        let escaped = regex::escape(text(pattern).ok_or_else(|| "invalid UTF-8".to_string())?);
        if escaped.len() > LIMIT {
            return Err("regex output limit exceeded".into());
        }
        return Ok(escaped.into_bytes());
    }
    if pattern.len() > 1024 || rest.iter().any(|a| a.len() > LIMIT) {
        return Err("regex input limit exceeded".into());
    }
    let re = compile_result(text(pattern).ok_or_else(|| "invalid UTF-8".to_string())?)?;
    match (op, rest) {
        ("compile", []) => Ok(pattern.to_vec()),
        ("capture_names", []) => {
            serde_json::to_vec(&re.capture_names().collect::<Vec<_>>()).map_err(|e| e.to_string())
        }
        ("capture", [subject, group]) => {
            let index = text(group)
                .and_then(|g| g.parse::<usize>().ok())
                .filter(|&i| i < re.captures_len())
                .ok_or_else(|| "invalid capture group number".to_string())?;
            let matched = re
                .captures(text(subject).ok_or_else(|| "invalid UTF-8".to_string())?)
                .and_then(|caps| caps.get(index));
            serde_json::to_vec(&matched.map(span)).map_err(|e| e.to_string())
        }
        ("captures" | "captures_all" | "segments", [subject, extra @ ..]) => captures(
            &re,
            text(subject).ok_or_else(|| "invalid UTF-8".to_string())?,
            op,
            extra,
        ),
        (
            "replace" | "replace_all" | "replace_expand" | "replace_all_expand",
            [subject, replacement],
        ) => replace(
            &re,
            text(subject).ok_or_else(|| "invalid UTF-8".to_string())?,
            text(replacement).ok_or_else(|| "invalid UTF-8".to_string())?,
            op.starts_with("replace_all"),
            op.ends_with("_expand"),
        ),
        (_, [subject]) => {
            let s = text(subject).ok_or_else(|| "invalid UTF-8".to_string())?;
            match op {
                "is_match" => Ok(vec![re.is_match(s) as u8]),
                "find" | "find_all" if native => {
                    // The 16 MiB input limit bounds both offsets. No match
                    // returns zero pairs, distinct from one empty match.
                    let mut out = Vec::new();
                    let limit = if op == "find" { 1 } else { MATCHES + 1 };
                    for (i, m) in re.find_iter(s).take(limit).enumerate() {
                        if i >= MATCHES {
                            return Err("regex match limit exceeded".into());
                        }
                        for offset in span(m) {
                            out.extend_from_slice(&(offset as u32).to_ne_bytes());
                        }
                    }
                    Ok(out)
                }
                "find" => serde_json::to_vec(&re.find(s).map(span)).map_err(|e| e.to_string()),
                "find_all" => {
                    let mut out = vec![b'['];
                    for (i, m) in re.find_iter(s).enumerate() {
                        if i >= MATCHES {
                            return Err("regex match limit exceeded".into());
                        }
                        if i > 0 {
                            out.push(b',');
                        }
                        write_span(&mut out, Some((m.start(), m.end())));
                    }
                    out.push(b']');
                    Ok(out)
                }
                "split" => {
                    let parts: Vec<_> = re.split(s).take(MATCHES + 2).collect();
                    if parts.len() > MATCHES + 1 {
                        return Err("regex match limit exceeded".into());
                    }
                    serde_json::to_vec(&parts).map_err(|e| e.to_string())
                }
                _ => Err(format!("pattern.{op} failed")),
            }
        }
        _ => Err(format!("pattern.{op} failed")),
    }
}

pub(super) fn run(op: &str, args: &[&[u8]]) -> Output {
    if op == "error" {
        let [failed_op, orig @ ..] = args else {
            return None;
        };
        let failed_op = text(failed_op)?;
        if failed_op == "error" {
            return None;
        }
        return Some(match run_result(failed_op, orig) {
            Ok(_) => Vec::new(),
            Err(message) => message.into_bytes(),
        });
    }
    run_result(op, args).ok()
}

#[test]
fn braces_and_expansion() {
    assert_eq!(
        run(
            "replace_expand",
            &[br"{{(?P<x>\w{2})}}", b"{{ab}} {{cd}}", br"$$${x}:$1"]
        )
        .unwrap(),
        b"$ab:ab {{cd}}"
    );
    assert_eq!(
        run("replace_all", &[b"(a)", b"aa", b"$1"]).unwrap(),
        b"$1$1"
    );
    assert!(run("compile", &[b"a{3,2}"]).is_none());
    assert_eq!(
        run("captures_all", &[br"(?P<x>a)?b", b"ab b", b"x"]).unwrap(),
        b"[[0,1],null]"
    );
    assert!(run("captures", &[b"(a)", b"a", b"bad"]).is_none());
}

#[test]
fn escape_and_numbered_capture() {
    assert_eq!(run("escape", &[b"[a."]).unwrap(), br"\[a\.");
    assert_eq!(run("escape", &[&[b'a'; 1025]]).unwrap().len(), 1025);
    assert_eq!(
        run("capture", &[b"(.)", "式".as_bytes(), b"1"]).unwrap(),
        b"[0,3]"
    );
    assert_eq!(run("capture", &[b"(a)?b", b"b", b"1"]).unwrap(), b"null");
    assert!(run("capture", &[b"(a)", b"", b"2"]).is_none());
    assert!(run("capture", &[b"(a)", b"a", b"-1"]).is_none());
}

#[test]
fn error_messages_match_interpreter() {
    assert_eq!(
        run("error", &[b"is_match", b"a{3,2}", b"x"]).unwrap(),
        b"invalid or oversized regex: invalid repetition count range, the start must be <= the end"
    );
    assert_eq!(
        run("error", &[b"is_match", &[b'a'; 1025], b"x"]).unwrap(),
        b"regex input limit exceeded"
    );
    assert_eq!(
        run("error", &[b"capture", b"(a)", b"a", b"2"]).unwrap(),
        b"invalid capture group number"
    );
    assert_eq!(
        run("error", &[b"captures", b"(?P<x>a)", b"a", b"z"]).unwrap(),
        b"unknown capture group name"
    );
    assert_eq!(
        run(
            "error",
            &[b"replace_all_expand", br"(?<name>\w)(\d)?", b"a1", b"$1x"]
        )
        .unwrap(),
        b"no group named 1x in the replacement; write ${1}x for group 1 followed by text"
    );
    assert_eq!(
        run(
            "error",
            &[b"replace_all_expand", br"(?<name>\w)(\d)?", b"a1", b"$99"]
        )
        .unwrap(),
        b"no group $99 in the pattern"
    );
    assert_eq!(run("error", &[b"is_match", b"a", b"a"]).unwrap(), b"");
    assert!(run("error", &[b"error", b"a"]).is_none());
}

#[test]
fn match_limit_is_the_interpreters() {
    let subject = "a".repeat(MATCHES);
    for op in ["find_all", "captures_all", "segments", "split"] {
        assert!(run_result(op, &[b"a", subject.as_bytes()]).is_ok(), "{op}");
    }
    let replaced = run_result("replace_all", &[b"a", subject.as_bytes(), b"b"]).unwrap();
    assert_eq!(replaced, "b".repeat(MATCHES).as_bytes());
    let subject = subject + "a";
    for op in ["find_all", "captures_all", "segments", "split"] {
        assert_eq!(
            run_result(op, &[b"a", subject.as_bytes()]).unwrap_err(),
            "regex match limit exceeded",
            "{op}"
        );
    }
}

#[test]
fn alternating_patterns_are_reused_and_evicted_in_lru_order() {
    PATTERNS.with(|cache| cache.borrow_mut().0.clear());
    let hot = compile_result("[a-z]+_[0-9]+").unwrap();
    let cold = compile_result("[0-9]+").unwrap();
    for i in 2..CACHE_SIZE {
        compile_result(&i.to_string()).unwrap();
    }
    assert!(Rc::ptr_eq(&hot, &compile_result("[a-z]+_[0-9]+").unwrap()));
    let error = compile_result("[").unwrap_err();
    assert_eq!(compile_result("[").unwrap_err(), error);
    PATTERNS.with(|cache| assert_eq!(cache.borrow().0.back().unwrap().0, "[0-9]+"));
    compile_result("extra").unwrap();
    assert!(!Rc::ptr_eq(&cold, &compile_result("[0-9]+").unwrap()));
    assert!(Rc::ptr_eq(&hot, &compile_result("[a-z]+_[0-9]+").unwrap()));
    PATTERNS.with(|cache| assert_eq!(cache.borrow().0.len(), CACHE_SIZE));
    std::thread::spawn(|| {
        PATTERNS.with(|cache| assert!(cache.borrow().0.is_empty()));
        assert_eq!(
            run("find_all", &[b"[0-9]+", "式1-23".as_bytes()]).unwrap(),
            b"[[3,4],[5,7]]"
        );
    })
    .join()
    .unwrap();
}

#[test]
fn threads_share_bounded_programs_but_no_failures() {
    let known = |pattern: &str| {
        let programs = PROGRAMS.lock().unwrap_or_else(PoisonError::into_inner);
        assert!(programs.0.len() <= CACHE_SIZE);
        programs.0.iter().any(|(key, _)| key == pattern)
    };
    // More patterns than either level holds, from eight threads at once.
    std::thread::scope(|scope| {
        for t in 0..8 {
            scope.spawn(move || {
                for i in 0..3 * CACHE_SIZE {
                    let n = (i * 7 + t) % (2 * CACHE_SIZE);
                    let pattern = format!("(x{n})(é)?");
                    let subject = format!("-x{n}é x{n}");
                    let w = pattern.len() - "()(é)?".len();
                    let expected = format!(
                        "[[[1,{a}],[1,{b}],[{b},{a}]],[[{c},{d}],[{c},{d}],null]]",
                        a = w + 3,
                        b = w + 1,
                        c = w + 4,
                        d = 2 * w + 4
                    );
                    let got = run("captures_all", &[pattern.as_bytes(), subject.as_bytes()]);
                    assert_eq!(String::from_utf8(got.unwrap()).unwrap(), expected);
                    assert!(compile_result("(shared failure").is_err());
                }
                PATTERNS.with(|cache| assert_eq!(cache.borrow().0.len(), CACHE_SIZE));
            });
        }
    });
    assert!(!known("(shared failure"));
}

#[test]
fn captures_visit_the_matches_of_captures_iter() {
    let subjects = [
        "",
        "a",
        "ab ba",
        "aab",
        "é",
        "aéb𝄞b",
        "日本 a語",
        "\n\n",
        "b\u{301}a",
    ];
    for pattern in [
        "",
        "a*",
        "a|",
        "|a",
        "(a)|(b)",
        "(a*)(b)?",
        r"\b",
        r"(?m)^",
        "(?m)$",
        r"\B",
        "(é)?",
        ".?",
        r"(\w*)\s*",
        "b(a)?$",
        "(?:)(a)?",
    ] {
        let re = compile(pattern).unwrap();
        for subject in subjects {
            let want: Vec<Vec<_>> = re
                .captures_iter(subject)
                .map(|caps| caps.iter().map(|m| m.map(span)).collect())
                .collect();
            assert_eq!(
                captures(&re, subject, "captures_all", &[]).unwrap(),
                serde_json::to_vec(&want).unwrap(),
                "{pattern:?} in {subject:?}"
            );
        }
    }
}

#[test]
fn only_literal_delimiters_select_the_scan() {
    for pattern in [
        r"\{\{(.*?)}}",
        "{{(.*?)}}",
        "<b>(.+?)</b>",
        r"(?s)/\*(.*?)\*/",
        "é(.*?)日本",
        "a(.*?)a",
        "\n(.*?)\n",
    ] {
        assert!(compile(pattern).unwrap().delimited.is_some(), "{pattern:?}");
    }
    for pattern in [
        "(?i)a(.*?)b",
        "(?m)a(.*?)b",
        "(?x)a (.*?)b",
        "(?U)a(.*?)b",
        "^a(.*?)b",
        "a(.*?)b$",
        r"\ba(.*?)b",
        r"a(.*?)b\b",
        r"\d(.*?)b",
        r"a(.*?)\n",
        "a|c(.*?)b",
        "a(.*?)b|c",
        "a(.*?)b|",
        "a+(.*?)b",
        "a{2}(.*?)b",
        "a(.*?)b?",
        "a(.*?)b*",
        "a(.*?)b{0}",
        "a(.*?)[b]",
        "a(.*)b",
        "a(.+)b",
        "a(.??)b",
        "a(.*?)+b",
        "a(.*?){2}b",
        "a(?:.*?)b",
        "a(?P<x>.*?)b",
        "a(.*?)(b)",
        "(a)(.*?)b",
        "a([^b]*?)b",
        "a(.*?)",
        "(.*?)b",
        "a.*?b",
        "ab",
    ] {
        assert!(compile(pattern).unwrap().delimited.is_none(), "{pattern:?}");
    }
    for pattern in ["a(.*?)b)", "a(.*?)[b", "a(.*?)b**{", "a(.*?)b\\"] {
        let error = compile(pattern).err();
        assert_eq!(error, compile_result(pattern).err());
    }
}

/// The scan against the groups of the engine itself, on every text of up to
/// six pieces that can start, end, split or misalign a match.
#[test]
fn delimited_captures_agree_with_the_engine() {
    let check = |re: &Program, subject: &str| {
        let want: Vec<Vec<_>> = re
            .captures_iter(subject)
            .map(|caps| caps.iter().map(|m| m.map(span)).collect())
            .collect();
        let got = captures(re, subject, "captures_all", &[]).unwrap();
        assert_eq!(
            got,
            serde_json::to_vec(&want).unwrap(),
            "{:?} in {subject:?}",
            re.as_str()
        );
        // `null` without a match, like the packet.
        let first = serde_json::to_vec(&want.first()).unwrap();
        assert_eq!(captures(re, subject, "captures", &[]).unwrap(), first);
        let engine = Program {
            re: re.re.clone(),
            delimited: None,
        };
        assert_eq!(
            captures(re, subject, "segments", &[]).unwrap(),
            captures(&engine, subject, "segments", &[]).unwrap()
        );
    };
    for (open, close, pieces) in [
        (r"\{\{", "}}", ["{", "}", "\n", "é"]),
        ("a", "a", ["a", "b", "\n", "𝄞"]),
        ("aa", "ab", ["a", "b", "\n", "é"]),
        ("a\n", "\nb", ["a", "b", "\n", "é"]),
        ("éa", "é", ["é", "a", "\n", "\u{301}"]),
        ("éé", "a", ["é", "a", "\n", "\r"]),
    ] {
        for body in [".*?", ".+?"] {
            for flag in ["", "(?s)"] {
                let re = compile(&format!("{flag}{open}({body}){close}")).unwrap();
                assert!(re.delimited.is_some());
                for len in 0..7 {
                    for n in 0..4usize.pow(len) {
                        let subject: String =
                            (0..len).map(|k| pieces[n / 4usize.pow(k) % 4]).collect();
                        check(&re, &subject);
                    }
                }
            }
        }
    }
}

/// Starts without an end, and ends past many lines, do not rescan the text.
#[test]
fn delimited_scan_is_linear() {
    let n = 200_000;
    for (subject, matches) in [
        ("{{".repeat(n), 0),
        ("{{ \n".repeat(n), 0),
        ("{{ \n".repeat(n) + "}}", 0),
        ("{{\n".repeat(n) + "{{x}}", 1),
        ("}}".repeat(n) + "{{}}", 1),
        ("{{}}".repeat(n), n),
    ] {
        let out = run_result("captures_all", &[b"{{(.*?)}}", subject.as_bytes()]).unwrap();
        let out: Vec<serde_json::Value> = serde_json::from_slice(&out).unwrap();
        assert_eq!(out.len(), matches);
    }
}
