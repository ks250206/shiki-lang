//! A counterexample as the programmer wrote it: source positions in lines
//! and columns, and input values as Shiki values instead of SMT terms
//! (ADR 0165). The raw model stays in the report for tools.
use super::{Sexp, model_value, vc::Query};
use serde_json::{Value, json};
use shiki_syntax::TUPLE;

/// Elements of an array parameter that a counterexample shows.
const SHOWN: usize = 16;

/// Terms to read from the model besides the inputs: the first elements of
/// each array parameter.
pub(super) fn terms(q: &Query) -> Vec<String> {
    (q.arrays.iter())
        .flat_map(|(_, _, storage)| (0..SHOWN).map(move |i| format!("(select {storage} {i})")))
        .collect()
}

/// Each input of the counterexample as a Shiki value, in parameter order.
pub(super) fn values(q: &Query, model: &str) -> Vec<Value> {
    let mut out = vec![];
    for input in &q.inputs {
        let Some((name, term)) = input.split_once('=') else {
            continue;
        };
        let Some(value) = model_value(model, term) else {
            continue;
        };
        let Some(array) = name.strip_suffix(".len") else {
            let shown = match q.widths.get(name) {
                Some(width) => fixed(&value, width.starts_with('I')),
                None => None,
            };
            let shown = shown.unwrap_or_else(|| render(q, &value));
            out.push(json!({"name": name, "value": shown}));
            continue;
        };
        let Some((_, _, storage)) = q.arrays.iter().find(|(n, ..)| n == array) else {
            continue;
        };
        let Ok(len) = value.parse::<usize>() else {
            continue;
        };
        let mut items = vec![];
        for i in 0..len.min(SHOWN) {
            match model_value(model, &format!("(select {storage} {i})")) {
                Some(item) => items.push(render(q, &item)),
                None => break,
            }
        }
        if items.len() < len {
            items.push(format!("... ({len} elements)"));
        }
        let value = format!("[{}]", items.join(", "));
        out.push(json!({"name": array, "value": value}));
    }
    out
}

/// A model value in Shiki syntax, or the SMT term when it has none.
fn render(q: &Query, value: &str) -> String {
    match Sexp::parse(value).first() {
        Some(sexp) => shiki(q, sexp),
        None => value.to_string(),
    }
}

fn shiki(q: &Query, sexp: &Sexp) -> String {
    match sexp {
        Sexp::Atom(atom) => {
            if let Some(text) = atom.strip_prefix('"').and_then(|a| a.strip_suffix('"')) {
                return format!("{:?}", text.replace("\"\"", "\""));
            }
            match q.constructors.get(atom) {
                Some(tag) if tag == TUPLE => "()".into(),
                Some(tag) => tag.clone(),
                None => atom.clone(),
            }
        }
        Sexp::List(items) => {
            let atom = |i: usize| match items.get(i) {
                Some(Sexp::Atom(a)) => Some(a.as_str()),
                _ => None,
            };
            match (atom(0), items.len()) {
                (Some("-"), 2) => format!("-{}", shiki(q, &items[1])),
                (Some("fp"), 4) => float(&items[1..]).unwrap_or_else(|| sexp.render()),
                (Some("_"), 4) => match atom(1) {
                    Some("+zero") => "0.0".into(),
                    Some("-zero") => "-0.0".into(),
                    Some("+oo") => "inf".into(),
                    Some("-oo") => "-inf".into(),
                    Some("NaN") => "NaN".into(),
                    _ => sexp.render(),
                },
                (Some(ctor), _) if q.constructors.contains_key(ctor) => {
                    let tag = &q.constructors[ctor];
                    let args = items[1..].iter().map(|a| shiki(q, a));
                    if tag == TUPLE {
                        return format!("({})", args.collect::<Vec<_>>().join(", "));
                    }
                    match q.fields.get(ctor) {
                        Some(names) if names.len() + 1 == items.len() => {
                            let fields = (names.iter().zip(args))
                                .map(|(n, v)| format!("{n}: {v}"))
                                .collect::<Vec<_>>();
                            format!("{tag} {{ {} }}", fields.join(", "))
                        }
                        _ => format!("{tag}({})", args.collect::<Vec<_>>().join(", ")),
                    }
                }
                _ => sexp.render(),
            }
        }
    }
}

/// A fixed-width integer from its bit vector `#x7fffffff` or `#b1010`.
fn fixed(value: &str, signed: bool) -> Option<String> {
    let (bits, width) = if let Some(x) = value.strip_prefix("#x") {
        (u128::from_str_radix(x, 16).ok()?, x.len() * 4)
    } else if let Some(b) = value.strip_prefix("#b") {
        (u128::from_str_radix(b, 2).ok()?, b.len())
    } else {
        return None;
    };
    if !(1..=128).contains(&width) {
        return None;
    }
    if signed && bits >> (width - 1) & 1 == 1 {
        // Two's complement: subtract 2^width, which fits in i128 below 128 bits.
        let magnitude = if width == 128 {
            (!bits).wrapping_add(1)
        } else {
            (1u128 << width) - bits
        };
        return Some(format!("-{magnitude}"));
    }
    Some(bits.to_string())
}

/// An IEEE 754 binary64 or binary32 value `(fp sign exponent significand)`.
fn float(parts: &[Sexp]) -> Option<String> {
    let mut bits = 0u64;
    let mut widths = vec![];
    for part in parts {
        let Sexp::Atom(atom) = part else {
            return None;
        };
        let (value, width) = if let Some(b) = atom.strip_prefix("#b") {
            (u64::from_str_radix(b, 2).ok()?, b.len())
        } else if let Some(x) = atom.strip_prefix("#x") {
            (u64::from_str_radix(x, 16).ok()?, x.len() * 4)
        } else {
            return None;
        };
        bits = bits.checked_shl(width as u32)? | value;
        widths.push(width);
    }
    let x = match widths.iter().sum::<usize>() {
        64 => f64::from_bits(bits),
        32 => f64::from(f32::from_bits(u32::try_from(bits).ok()?)),
        _ => return None,
    };
    Some(if x.is_nan() {
        "NaN".into()
    } else if x.is_infinite() {
        if x > 0.0 { "inf" } else { "-inf" }.into()
    } else if x.fract() == 0.0 && x.abs() < 1e16 {
        format!("{x:.1}")
    } else {
        format!("{x}")
    })
}

/// 1-based line and column (in characters) of a byte offset.
fn line_column(source: &str, byte: usize) -> Option<(usize, usize)> {
    let before = source.get(..byte)?;
    let line = before.matches('\n').count() + 1;
    let start = before.rfind('\n').map_or(0, |i| i + 1);
    Some((line, before[start..].chars().count() + 1))
}

/// Add `line` and `column` next to every `startByte` of a report row.
pub(super) fn locate(row: &mut Value, sources: &[(String, String)]) {
    let put = |place: &mut Value| {
        let (Some(file), Some(start)) = (place["file"].as_u64(), place["startByte"].as_u64())
        else {
            return;
        };
        let Some((_, source)) = usize::try_from(file).ok().and_then(|f| sources.get(f)) else {
            return;
        };
        if let Some((line, column)) = line_column(source, start as usize) {
            place["line"] = json!(line);
            place["column"] = json!(column);
        }
    };
    if let Some(span) = row.get_mut("span") {
        put(span);
    }
    for list in ["/violations", "/counterexample/calls"] {
        if let Some(places) = row.pointer_mut(list).and_then(Value::as_array_mut) {
            places.iter_mut().for_each(&put);
        }
    }
}

/// The lines a text report prints under a disproven function.
pub(super) fn describe(row: &Value, sources: &[(String, String)]) -> Vec<String> {
    let at = |place: &Value| {
        let file = place["file"].as_u64().and_then(|f| usize::try_from(f).ok());
        let path = file
            .and_then(|f| sources.get(f))
            .map_or("?", |(p, _)| p.as_str());
        match (place["line"].as_u64(), place["column"].as_u64()) {
            (Some(line), Some(column)) => format!("{path}:{line}:{column}"),
            _ => format!("{path} byte {}", place["startByte"]),
        }
    };
    let mut lines = vec![];
    for violation in row["violations"].as_array().into_iter().flatten() {
        let kind = violation["kind"].as_str().unwrap_or("obligation");
        lines.push(format!("{kind} may fail at {}", at(violation)));
    }
    let counterexample = &row["counterexample"];
    if let Some(values) = counterexample["values"].as_array()
        && !values.is_empty()
    {
        let values = (values.iter())
            .map(|v| {
                let name = v["name"].as_str().unwrap_or_default();
                format!("{name} = {}", v["value"].as_str().unwrap_or_default())
            })
            .collect::<Vec<_>>();
        lines.push(format!("counterexample: {}", values.join(", ")));
    }
    for call in counterexample["calls"].as_array().into_iter().flatten() {
        lines.push(format!(
            "ghost call {} at {} = {}",
            call["function"].as_str().unwrap_or_default(),
            at(call),
            call["value"].as_str().unwrap_or("?")
        ));
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::{line_column, render};
    use crate::prove::vc::Query;

    #[test]
    fn model_values_render_as_shiki_values() {
        let mut q = Query::default();
        q.constructors.insert("c0_0".into(), "Range".into());
        q.fields
            .insert("c0_0".into(), vec!["lo".into(), "hi".into()]);
        q.constructors.insert("c1_0".into(), "None".into());
        q.constructors.insert("c1_1".into(), "Some".into());
        assert_eq!(render(&q, "(c0_0 (- 3) 4)"), "Range { lo: -3, hi: 4 }");
        assert_eq!(render(&q, "(c1_1 7)"), "Some(7)");
        assert_eq!(render(&q, "c1_0"), "None");
        assert_eq!(render(&q, r#""say ""hi""""#), r#""say \"hi\"""#);
        assert_eq!(render(&q, "(fp #b0 #b01111111111 #x8000000000000)"), "1.5");
        assert_eq!(render(&q, "(fp #b1 #b10000000000 #x0000000000000)"), "-2.0");
        assert_eq!(render(&q, "(_ NaN 11 53)"), "NaN");
    }

    #[test]
    fn fixed_width_integers_read_their_sign() {
        assert_eq!(
            super::fixed("#x7fffffff", true).as_deref(),
            Some("2147483647")
        );
        assert_eq!(super::fixed("#xffffffff", true).as_deref(), Some("-1"));
        assert_eq!(
            super::fixed("#xffffffff", false).as_deref(),
            Some("4294967295")
        );
        assert_eq!(super::fixed("#b10000000", true).as_deref(), Some("-128"));
        assert_eq!(
            super::fixed(&format!("#x8{}", "0".repeat(31)), true).as_deref(),
            Some("-170141183460469231731687303715884105728")
        );
    }

    #[test]
    fn positions_count_characters_from_one() {
        assert_eq!(line_column("ab\nあいx", 9), Some((2, 3)));
        assert_eq!(line_column("x", 0), Some((1, 1)));
    }
}
