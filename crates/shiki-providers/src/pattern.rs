use super::abi::{Output, text};
use regex::{Match, Regex, RegexBuilder};
use std::cell::RefCell;

thread_local! {
    static LAST: RefCell<Option<Regex>> = const { RefCell::new(None) };
}

// Keep the last compilation per thread, without exposing Rust handles.
fn compile(pattern: &str) -> Option<Regex> {
    LAST.with(|cache| {
        if let Some(re) = cache.borrow().as_ref().filter(|re| re.as_str() == pattern) {
            return Some(re.clone());
        }
        let re = RegexBuilder::new(pattern)
            .size_limit(1 << 20)
            .dfa_size_limit(1 << 20)
            .nest_limit(64)
            .build()
            .ok()?;
        *cache.borrow_mut() = Some(re.clone());
        Some(re)
    })
}

const LIMIT: usize = 16 << 20;
fn span(m: Match<'_>) -> [usize; 2] {
    [m.start(), m.end()]
}

pub(super) fn run(op: &str, args: &[&[u8]]) -> Output {
    let [pattern, rest @ ..] = args else {
        return None;
    };
    if args.iter().any(|a| a.len() > LIMIT) {
        return None;
    }
    let re = compile(text(pattern)?)?;
    if op == "compile" && rest.is_empty() {
        return Some(pattern.to_vec());
    }
    let [subject, extra @ ..] = rest else {
        return None;
    };
    let s = text(subject)?;
    if let ("replace" | "replace_all", [replacement]) = (op, extra) {
        let replacement = text(replacement)?;
        let mut out = String::new();
        let mut last = 0;
        for m in re.find_iter(s) {
            if out.len() + m.start() - last + replacement.len() > LIMIT {
                return None;
            }
            out.push_str(&s[last..m.start()]);
            out.push_str(replacement);
            last = m.end();
            if op == "replace" {
                break;
            }
        }
        if out.len() + s.len() - last > LIMIT {
            return None;
        }
        out.push_str(&s[last..]);
        return Some(out.into_bytes());
    }
    if !extra.is_empty() {
        return None;
    }
    match op {
        "is_match" => Some(vec![re.is_match(s) as u8]),
        "find" => serde_json::to_vec(&re.find(s).map(span)).ok(),
        "find_all" => {
            let spans: Vec<_> = re.find_iter(s).take(65537).map(span).collect();
            if spans.len() > 65536 {
                return None;
            }
            serde_json::to_vec(&spans).ok()
        }
        "captures" => serde_json::to_vec(
            &re.captures(s)
                .map(|c| c.iter().map(|m| m.map(span)).collect::<Vec<_>>()),
        )
        .ok(),
        "split" => {
            let pieces: Vec<_> = re.split(s).take(65537).collect();
            if pieces.len() > 65536 {
                return None;
            }
            serde_json::to_vec(&pieces).ok()
        }
        _ => None,
    }
}
