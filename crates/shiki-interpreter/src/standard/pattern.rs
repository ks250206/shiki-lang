//! Bound compilation, repeated searches and expansion independently. Replacement
//! is literal, so untrusted text cannot be interpreted as capture references.
use super::{Data, string, text};
use crate::value::Value as V;
use regex::RegexBuilder;
use shiki_syntax::{Fallible, Literal, Span};

const LIMIT: usize = 65536;

pub(crate) fn call(name: &str, args: &[V], span: Span) -> Fallible<V> {
    super::result(run(name, args, span), span)
}

fn run(name: &str, args: &[V], span: Span) -> Data<V> {
    let pattern = text(&args[0]);
    let subject = text(&args[1]);
    let replacement = args.get(2).map(text).unwrap_or("");
    if pattern.len() > 1024 || subject.len() > LIMIT || replacement.len() > LIMIT {
        return Err("regex input limit exceeded".into());
    }
    let regex = RegexBuilder::new(pattern)
        .size_limit(1 << 20)
        .dfa_size_limit(1 << 20)
        .nest_limit(64)
        .build()
        .map_err(|_| "invalid or oversized regex")?;
    match name {
        "Regex.is_match" => return Ok(V::Lit(Literal::Bool(regex.is_match(subject)))),
        "Regex.find" => {
            let found = match regex.find(subject) {
                Some(m) => V::variant("Some", vec![string(m.as_str().into())], span),
                None => V::variant("None", vec![], span),
            };
            return found.map_err(|d| d.message);
        }
        _ => (),
    }
    let mut matches = vec![];
    let mut output = String::new();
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
