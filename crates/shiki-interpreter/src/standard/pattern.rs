//! Bound compilation, repeated searches and expansion independently. `replace`
//! and `replace_all` insert the replacement literally, so untrusted text cannot
//! be interpreted as capture references; only the `*_expand` forms read `$1`
//! and `${name}` (ADR 0134). Positions are Unicode scalar values, like the
//! String API; byte offsets are reported separately.
use super::{Data, int, string, text};
use crate::value::Value as V;
use regex::{Regex, RegexBuilder};
use shiki_syntax::{Fallible, Literal, Span, TUPLE};
use std::cell::RefCell;

/// Subject, replacement and output size in bytes (16 MiB; 1 MiB on wasm).
const LIMIT: usize = if cfg!(target_family = "wasm") {
    1 << 20
} else {
    16 << 20
};
/// Matches, captures or split pieces one call returns.
const MATCHES: usize = if cfg!(target_family = "wasm") {
    65_536
} else {
    1 << 20
};
const CACHE_CAPACITY: usize = 64;

thread_local! {
    static REGEX_CACHE: RefCell<Vec<(String, Regex)>> = const { RefCell::new(Vec::new()) };
}

fn compile_cached(pattern: &str) -> Data<Regex> {
    if let Some(found) = REGEX_CACHE.with(|cache| {
        let mut entries = cache.borrow_mut();
        let pos = entries.iter().position(|(p, _)| p == pattern)?;
        let entry = entries.remove(pos);
        let regex = entry.1.clone();
        entries.push(entry);
        Some(regex)
    }) {
        return Ok(found);
    }
    // A `{` that cannot start a counted repetition is a literal, as in RE2
    // and PCRE (ADR 0212): `{{(.*?)}}` matches `{{name}}`. The pattern is
    // read as written first, so a pattern the engine accepts keeps its
    // meaning, and a pattern that fails either way reports its own error.
    let regex = match build(pattern) {
        Ok(regex) => regex,
        Err(error) => match literal_braces(pattern).map(|p| build(&p)) {
            Some(Ok(regex)) => regex,
            _ => return Err(error),
        },
    };
    REGEX_CACHE.with(|cache| {
        let mut entries = cache.borrow_mut();
        if entries.len() >= CACHE_CAPACITY {
            entries.remove(0);
        }
        entries.push((pattern.to_owned(), regex.clone()));
    });
    Ok(regex)
}

/// The engine's limits: 1 MiB of compiled program and 64 levels of nested
/// groups and classes. An error names the reason the parser gave.
fn build(pattern: &str) -> Result<Regex, String> {
    RegexBuilder::new(pattern)
        .size_limit(1 << 20)
        .dfa_size_limit(1 << 20)
        .nest_limit(64)
        .build()
        .map_err(|error| {
            let reason = match &error {
                // The syntax error ends with `error: <reason>` after a
                // picture of the pattern.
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

pub(crate) fn call(name: &str, args: &[V], span: Span) -> Fallible<V> {
    super::result(run(name, args, span), span)
}

/// Reject a replacement template that names a group the pattern lacks.
/// `$name` takes the longest run of letters, digits and `_`, so `$1x`
/// means a group named `1x`, not group 1 followed by `x`; without this
/// check it would silently expand to "".
fn check_template(regex: &Regex, template: &str) -> Result<(), String> {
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
            Ok(n) => n < regex.captures_len(),
            Err(_) => regex.capture_names().flatten().any(|n| n == name),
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

fn run(name: &str, args: &[V], span: Span) -> Data<V> {
    if name == "Regex.escape" {
        let raw = text(&args[0]);
        if raw.len() > LIMIT {
            return Err("regex input limit exceeded".into());
        }
        let escaped = regex::escape(raw);
        if escaped.len() > LIMIT {
            return Err("regex output limit exceeded".into());
        }
        return Ok(string(escaped));
    }
    let pattern = text(&args[0]);
    let subject = text(&args[1]);
    let replacement = if matches!(
        name,
        "Regex.replace_all" | "Regex.replace" | "Regex.replace_expand" | "Regex.replace_all_expand"
    ) {
        text(&args[2])
    } else {
        ""
    };
    if pattern.len() > 1024 || subject.len() > LIMIT || replacement.len() > LIMIT {
        return Err("regex input limit exceeded".into());
    }
    let regex = compile_cached(pattern)?;
    let tuple = |fields: Vec<V>| V::variant(TUPLE, fields, span).map_err(|d| d.message);
    let capture_group = |caps: regex::Captures<'_>| -> Data<V> {
        let mut items = Vec::with_capacity(caps.len());
        for i in 0..caps.len() {
            let item = match caps.get(i) {
                Some(m) => V::variant("Some", vec![string(m.as_str().into())], span),
                None => V::variant("None", vec![], span),
            }
            .map_err(|d| d.message)?;
            items.push(item);
        }
        V::array(items, span).map_err(|d| d.message)
    };
    // Scalar positions of successive (non-decreasing) byte offsets.
    let mut cursor = (0usize, 0usize);
    let mut scalar = |byte: usize| -> usize {
        let (from_byte, from_char) = cursor;
        let n = from_char + subject[from_byte..byte].chars().count();
        cursor = (byte, n);
        n
    };
    let mut span_tuple = |m: regex::Match<'_>| -> Data<V> {
        let start = scalar(m.start());
        let end = scalar(m.end());
        tuple(vec![
            string(m.as_str().into()),
            int(start as i64),
            int(end as i64),
            int(m.start() as i64),
            int(m.end() as i64),
        ])
    };
    match name {
        "Regex.replace_expand" | "Regex.replace_all_expand" => {
            check_template(&regex, replacement)?;
            let all = name == "Regex.replace_all_expand";
            let mut output = String::new();
            let mut start = 0;
            for (i, caps) in regex.captures_iter(subject).enumerate() {
                if !all && i == 1 {
                    break;
                }
                if i >= MATCHES {
                    return Err("regex match limit exceeded".into());
                }
                let m = caps.get(0).expect("group 0 always participates");
                output.push_str(&subject[start..m.start()]);
                caps.expand(replacement, &mut output);
                if output.len() > LIMIT {
                    return Err("regex output limit exceeded".into());
                }
                start = m.end();
            }
            if output.len() + subject.len() - start > LIMIT {
                return Err("regex output limit exceeded".into());
            }
            output.push_str(&subject[start..]);
            return Ok(string(output));
        }
        "Regex.segments" => {
            // The text before each match with that match's groups, then the tail.
            let mut items = vec![];
            let mut start = 0;
            for (i, caps) in regex.captures_iter(subject).enumerate() {
                if i >= MATCHES {
                    return Err("regex match limit exceeded".into());
                }
                let m = caps.get(0).expect("group 0 always participates");
                let gap = string(subject[start..m.start()].into());
                items.push(tuple(vec![gap, capture_group(caps)?])?);
                start = m.end();
            }
            let items = V::array(items, span).map_err(|d| d.message)?;
            return tuple(vec![items, string(subject[start..].into())]);
        }
        "Regex.is_match" => return Ok(V::Lit(Literal::Bool(regex.is_match(subject)))),
        "Regex.replace" => {
            return match regex.find(subject) {
                None => Ok(string(subject.into())),
                Some(m) => {
                    let out_len = subject.len() - (m.end() - m.start()) + replacement.len();
                    if out_len > LIMIT {
                        return Err("regex output limit exceeded".into());
                    }
                    let mut out = String::with_capacity(out_len);
                    out.push_str(&subject[..m.start()]);
                    out.push_str(replacement);
                    out.push_str(&subject[m.end()..]);
                    Ok(string(out))
                }
            };
        }
        "Regex.find_span" => {
            return match regex.find(subject) {
                Some(m) => {
                    let t = span_tuple(m)?;
                    V::variant("Some", vec![t], span).map_err(|d| d.message)
                }
                None => V::variant("None", vec![], span).map_err(|d| d.message),
            };
        }
        "Regex.find_all_spans" => {
            let mut items = vec![];
            for (i, m) in regex.find_iter(subject).enumerate() {
                if i >= MATCHES {
                    return Err("regex match limit exceeded".into());
                }
                items.push(span_tuple(m)?);
            }
            return V::array(items, span).map_err(|d| d.message);
        }
        "Regex.captures" => {
            return match regex.captures(subject) {
                Some(caps) => {
                    let arr = capture_group(caps)?;
                    V::variant("Some", vec![arr], span).map_err(|d| d.message)
                }
                None => V::variant("None", vec![], span).map_err(|d| d.message),
            };
        }
        "Regex.captures_all" => {
            let mut items = vec![];
            for (i, caps) in regex.captures_iter(subject).enumerate() {
                if i >= MATCHES {
                    return Err("regex match limit exceeded".into());
                }
                items.push(capture_group(caps)?);
            }
            return V::array(items, span).map_err(|d| d.message);
        }
        "Regex.split" => {
            let parts: Vec<_> = regex
                .split(subject)
                .take(MATCHES + 2)
                .map(|s| string(s.into()))
                .collect();
            if parts.len() > MATCHES + 1 {
                return Err("regex match limit exceeded".into());
            }
            return V::array(parts, span).map_err(|d| d.message);
        }
        "Regex.find" | "Regex.capture" | "Regex.capture_named" => {
            let index = match name {
                "Regex.capture" => usize::try_from(args[2].integer())
                    .ok()
                    .filter(|i| *i < regex.captures_len())
                    .ok_or("invalid capture group number")?,
                "Regex.capture_named" => regex
                    .capture_names()
                    .position(|n| n == Some(text(&args[2])))
                    .ok_or("unknown capture group name")?,
                _ => 0,
            };
            let matched = if index == 0 {
                regex.find(subject)
            } else {
                regex.captures(subject).and_then(|c| c.get(index))
            };
            let found = match matched {
                Some(m) => V::variant("Some", vec![string(m.as_str().into())], span),
                None => V::variant("None", vec![], span),
            };
            return found.map_err(|d| d.message);
        }
        _ => (),
    }
    let mut matches = vec![];
    let mut output = if name == "Regex.find_all" {
        String::new()
    } else {
        String::with_capacity(subject.len().min(LIMIT))
    };
    let mut start = 0;
    for (i, m) in regex.find_iter(subject).enumerate() {
        if i >= MATCHES {
            return Err("regex match limit exceeded".into());
        }
        if name == "Regex.find_all" {
            matches.push(string(m.as_str().into()));
        } else {
            if output.len() + (m.start() - start) + replacement.len() > LIMIT {
                return Err("regex output limit exceeded".into());
            }
            output.push_str(&subject[start..m.start()]);
            output.push_str(replacement);
            start = m.end();
        }
    }
    if name == "Regex.find_all" {
        V::array(matches, span).map_err(|d| d.message)
    } else if output.len() + subject.len() - start > LIMIT {
        Err("regex output limit exceeded".into())
    } else {
        output.push_str(&subject[start..]);
        Ok(string(output))
    }
}
