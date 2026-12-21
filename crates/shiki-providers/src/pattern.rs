use super::abi::{Output, text};
use regex::{Match, Regex, RegexBuilder};
use std::cell::RefCell;

thread_local! {
    static LAST: RefCell<Option<(String, Regex)>> = const { RefCell::new(None) };
}

// Keep the last compilation per thread, without exposing Rust handles.
fn compile(pattern: &str) -> Option<Regex> {
    LAST.with(|cache| {
        if let Some((_, re)) = cache.borrow().as_ref().filter(|(key, _)| key == pattern) {
            return Some(re.clone());
        }
        let build = |p: &str| {
            RegexBuilder::new(p)
                .size_limit(1 << 20)
                .dfa_size_limit(1 << 20)
                .nest_limit(64)
                .build()
                .ok()
        };
        let re = build(pattern).or_else(|| build(&literal_braces(pattern)?))?;
        *cache.borrow_mut() = Some((pattern.into(), re.clone()));
        Some(re)
    })
}

const LIMIT: usize = 16 << 20;
fn span(m: Match<'_>) -> [usize; 2] {
    [m.start(), m.end()]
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

const MATCHES: usize = 65_536;
fn push(out: &mut String, s: &str) -> Option<()> {
    if out.len() + s.len() > LIMIT {
        return None;
    }
    out.push_str(s);
    Some(())
}

// Validate references even when there are no matches. Check each append
// separately so repeated $0 cannot allocate an oversized intermediate.
fn expand(
    re: &Regex,
    mut template: &str,
    caps: Option<&regex::Captures<'_>>,
    out: &mut String,
) -> Option<()> {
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
            _ => re.capture_names().position(|n| n == Some(name))?,
        };
        if let Some(m) = caps.and_then(|c| c.get(idx)) {
            push(out, m.as_str())?;
        }
    }
    push(out, template)
}

fn replace(re: &Regex, s: &str, replacement: &str, all: bool, expand_groups: bool) -> Output {
    if expand_groups {
        expand(re, replacement, None, &mut String::new())?;
    }
    let mut out = String::new();
    let mut last = 0;
    for (i, caps) in re.captures_iter(s).enumerate() {
        if i >= MATCHES {
            return None;
        }
        let m = caps.get(0)?;
        push(&mut out, &s[last..m.start()])?;
        if expand_groups {
            expand(re, replacement, Some(&caps), &mut out)?;
        } else {
            push(&mut out, replacement)?;
        }
        last = m.end();
        if !all {
            break;
        }
    }
    push(&mut out, &s[last..])?;
    Some(out.into_bytes())
}

fn captures(re: &Regex, s: &str, op: &str, extra: &[&[u8]]) -> Output {
    let index = match (op, extra) {
        (_, []) => None,
        ("captures" | "captures_all", [name]) => {
            let name = text(name)?;
            Some(re.capture_names().position(|n| n == Some(name))?)
        }
        _ => return None,
    };
    let mut out = match op {
        "captures" => vec![],
        "segments" => b"[[".to_vec(),
        _ => vec![b'['],
    };
    let mut last = 0;
    for (i, caps) in re.captures_iter(s).enumerate() {
        if i >= MATCHES {
            return None;
        }
        if i > 0 {
            out.push(b',');
        }
        if op == "segments" {
            let m = caps.get(0)?;
            out.push(b'[');
            serde_json::to_writer(&mut out, &s[last..m.start()]).ok()?;
            out.push(b',');
            last = m.end();
        }
        if let Some(idx) = index {
            serde_json::to_writer(&mut out, &caps.get(idx).map(span)).ok()?;
        } else {
            let groups = caps.iter().map(|m| m.map(span)).collect::<Vec<_>>();
            serde_json::to_writer(&mut out, &groups).ok()?;
        }
        if out.len() > LIMIT {
            return None;
        }
        if op == "captures" {
            return Some(out);
        }
        if op == "segments" {
            out.push(b']');
        }
    }
    if op == "captures" {
        return Some(b"null".to_vec());
    }
    if op == "segments" {
        out.extend_from_slice(b"],");
        serde_json::to_writer(&mut out, &s[last..]).ok()?;
    }
    out.push(b']');
    (out.len() <= LIMIT).then_some(out)
}

pub(super) fn run(op: &str, args: &[&[u8]]) -> Output {
    let [pattern, rest @ ..] = args else {
        return None;
    };
    if op == "escape" && rest.is_empty() && pattern.len() <= LIMIT {
        let escaped = regex::escape(text(pattern)?);
        return (escaped.len() <= LIMIT).then(|| escaped.into_bytes());
    }
    if pattern.len() > 1024 || rest.iter().any(|a| a.len() > LIMIT) {
        return None;
    }
    let re = compile(text(pattern)?)?;
    match (op, rest) {
        ("compile", []) => Some(pattern.to_vec()),
        ("capture_names", []) => serde_json::to_vec(&re.capture_names().collect::<Vec<_>>()).ok(),
        ("capture", [subject, group]) => {
            let index = text(group)?.parse::<usize>().ok()?;
            if index >= re.captures_len() {
                return None;
            }
            let matched = re.captures(text(subject)?).and_then(|caps| caps.get(index));
            serde_json::to_vec(&matched.map(span)).ok()
        }
        ("captures" | "captures_all" | "segments", [subject, extra @ ..]) => {
            captures(&re, text(subject)?, op, extra)
        }
        (
            "replace" | "replace_all" | "replace_expand" | "replace_all_expand",
            [subject, replacement],
        ) => replace(
            &re,
            text(subject)?,
            text(replacement)?,
            op.starts_with("replace_all"),
            op.ends_with("_expand"),
        ),
        (_, [subject]) => {
            let s = text(subject)?;
            match op {
                "is_match" => Some(vec![re.is_match(s) as u8]),
                "find" => serde_json::to_vec(&re.find(s).map(span)).ok(),
                "find_all" => {
                    let spans: Vec<_> = re.find_iter(s).take(MATCHES + 1).map(span).collect();
                    if spans.len() > MATCHES {
                        return None;
                    }
                    serde_json::to_vec(&spans).ok()
                }
                "split" => {
                    let parts: Vec<_> = re.split(s).take(MATCHES + 1).collect();
                    if parts.len() > MATCHES {
                        return None;
                    }
                    serde_json::to_vec(&parts).ok()
                }
                _ => None,
            }
        }
        _ => None,
    }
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
