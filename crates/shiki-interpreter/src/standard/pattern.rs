//! Bound compilation, repeated searches and expansion independently. Replacement
//! is literal, so untrusted text cannot be interpreted as capture references.
use super::{Data, int, string, text};
use crate::value::Value as V;
use regex::{Regex, RegexBuilder};
use shiki_syntax::{Fallible, Literal, Span, TUPLE};
use std::cell::RefCell;

const LIMIT: usize = 65536;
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
    let regex = RegexBuilder::new(pattern)
        .size_limit(1 << 20)
        .dfa_size_limit(1 << 20)
        .nest_limit(64)
        .build()
        .map_err(|_| "invalid or oversized regex")?;
    REGEX_CACHE.with(|cache| {
        let mut entries = cache.borrow_mut();
        if entries.len() >= CACHE_CAPACITY {
            entries.remove(0);
        }
        entries.push((pattern.to_owned(), regex.clone()));
    });
    Ok(regex)
}

pub(crate) fn call(name: &str, args: &[V], span: Span) -> Fallible<V> {
    super::result(run(name, args, span), span)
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
    let replacement = if matches!(name, "Regex.replace_all" | "Regex.replace") {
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
    match name {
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
                    let t = tuple(vec![
                        string(m.as_str().into()),
                        int(m.start() as i64),
                        int(m.end() as i64),
                    ])?;
                    V::variant("Some", vec![t], span).map_err(|d| d.message)
                }
                None => V::variant("None", vec![], span).map_err(|d| d.message),
            };
        }
        "Regex.find_all_spans" => {
            let mut items = vec![];
            for (i, m) in regex.find_iter(subject).enumerate() {
                if i >= 1024 {
                    return Err("regex match limit exceeded".into());
                }
                items.push(tuple(vec![
                    string(m.as_str().into()),
                    int(m.start() as i64),
                    int(m.end() as i64),
                ])?);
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
                if i >= 1024 {
                    return Err("regex match limit exceeded".into());
                }
                items.push(capture_group(caps)?);
            }
            return V::array(items, span).map_err(|d| d.message);
        }
        "Regex.split" => {
            let parts: Vec<_> = regex
                .split(subject)
                .take(1026)
                .map(|s| string(s.into()))
                .collect();
            if parts.len() > 1025 {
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
        if i >= 1024 {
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
