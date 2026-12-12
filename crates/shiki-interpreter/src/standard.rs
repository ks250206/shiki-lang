//! Pure library operations backed by dependencies in the interpreter (including WASI).
//! A standalone program cannot silently rely on imports from the developer machine.
pub(crate) mod raster;
use crate::{codec::Shape, types::Ty, value::Value as V};
use jiff::{
    Timestamp,
    civil::{Date, DateTime},
    tz::{AmbiguousOffset, TimeZone},
};
use shiki_syntax::{Fallible, Literal as L, Span};

const MAX_BYTES: usize = 4 * 1024 * 1024;
type Data<T> = Result<T, String>;

fn text(v: &V) -> &str {
    let V::Lit(L::String(s)) = v else {
        unreachable!()
    };
    s
}
fn string(s: String) -> V {
    V::Lit(L::String(s))
}
fn int(n: i64) -> V {
    V::Lit(L::Int(n))
}

fn result(value: Data<V>, span: Span) -> Fallible<V> {
    match value {
        Ok(v) => V::variant("Ok", vec![v], span),
        Err(e) => V::variant("Err", vec![string(e)], span),
    }
}

pub fn is_format(name: &str) -> bool {
    matches!(
        name,
        "Toml.encode" | "Toml.decode" | "Yaml.encode" | "Yaml.decode"
    )
}

// The format parser is responsible for syntax, duplicate keys and resource
// limits. Only the checked Shape constructs Shiki records, options and enums.
fn decode(text: &str, yaml: bool) -> Data<String> {
    if text.len() > MAX_BYTES {
        return Err("input exceeds 4 MiB".into());
    }
    let value: serde_json::Value = if yaml {
        use serde_saphyr::{Budget, MergeKeyPolicy, NonFiniteFloatPolicy, Options};
        let mut options = Options::default();
        let mut budget = Budget::default();
        budget.max_anchors = 0;
        budget.max_aliases = 0;
        budget.max_depth = 48;
        budget.max_nodes = 262144;
        budget.flow_nesting_limit = 48;
        budget.max_documents = 1;
        options.budget = Some(budget);
        options.merge_keys = MergeKeyPolicy::Error;
        options.non_finite_float_policy = NonFiniteFloatPolicy::Reject;
        serde_saphyr::from_str_with_options(text, options).map_err(|e| {
            format!(
                "YAML: {}",
                e.to_string().chars().take(256).collect::<String>()
            )
        })?
    } else {
        let doc: toml::Table =
            toml::from_str(text).map_err(|e| format!("TOML: {}", e.message()))?;
        // JSON represents non-finite numbers as null. Reject them first so
        // they cannot turn into an absent Option, including in nested tables.
        let mut pending = doc.values().collect::<Vec<_>>();
        while let Some(item) = pending.pop() {
            match item {
                toml::Value::Float(n) if !n.is_finite() => {
                    return Err("TOML: non-finite number".into());
                }
                toml::Value::Datetime(_) => return Err("TOML: quote dates and times".into()),
                toml::Value::Array(xs) => pending.extend(xs),
                toml::Value::Table(row) => pending.extend(row.values()),
                _ => {}
            }
        }
        serde_json::to_value(doc).map_err(|e| e.to_string())?
    };
    serde_json::to_string(&value).map_err(|e| e.to_string())
}

fn encode(json: &str, yaml: bool) -> Data<V> {
    let value: serde_json::Value = serde_json::from_str(json).map_err(|e| e.to_string())?;
    let out = if yaml {
        serde_saphyr::to_string(&value).map_err(|e| e.to_string())?
    } else {
        toml::to_string(&value).map_err(|e| e.to_string())?
    };
    if out.len() > MAX_BYTES {
        return Err("encoded document exceeds 4 MiB".into());
    }
    Ok(string(out))
}

pub fn convert(shape: &Shape, name: &str, input: &V, span: Span) -> Fallible<V> {
    let yaml = name.starts_with("Yaml.");
    if name.ends_with(".decode") {
        return match decode(text(input), yaml) {
            Ok(s) => shape.run("Json.decode", &string(s), span),
            Err(e) => result(Err(e), span),
        };
    }
    let json = shape.run("Json.encode", input, span)?;
    let V::Variant(tag, fields, _) = &json else {
        unreachable!()
    };
    if tag == "Err" {
        return Ok(json);
    }
    result(encode(text(&fields[0]), yaml), span)
}

pub fn signature(name: &str) -> Option<(Vec<Ty>, Ty)> {
    use Ty::{Int, String as Str};
    Some(match name {
        "Calendar.date" => (vec![Str], Str),
        "Calendar.parse" => (vec![Str], Int),
        "Calendar.format" => (vec![Int, Str], Str),
        "Calendar.resolve" => (vec![Str, Str], Ty::Array(Box::new(Int))),
        _ => return raster::signature(name),
    })
}

// Restrict the Temporal parser to the documented millisecond RFC 3339
// profile. Never discard an offset, zone annotation or fractional digit.
fn datetime(s: &str, instant: bool) -> Data<()> {
    let bad = || {
        "expected YYYY-MM-DDTHH:MM:SS with optional milliseconds and appropriate offset".to_string()
    };
    if !s.is_ascii() || !(19..=29).contains(&s.len()) || s.as_bytes()[10] != b'T' {
        return Err(bad());
    }
    for (i, b) in s.bytes().take(19).enumerate() {
        let valid = match i {
            4 | 7 => b == b'-',
            10 => b == b'T',
            13 | 16 => b == b':',
            _ => b.is_ascii_digit(),
        };
        if !valid {
            return Err(bad());
        }
    }
    if &s[17..19] >= "60" {
        return Err(bad());
    }
    let mut tail = &s[19..];
    if let Some(frac) = tail.strip_prefix('.') {
        let digits = frac.bytes().take_while(u8::is_ascii_digit).count();
        if !(1..=3).contains(&digits) {
            return Err(bad());
        }
        tail = &frac[digits..];
    }
    if !instant && tail.is_empty() {
        return Ok(());
    }
    if instant
        && (tail == "Z"
            || (tail.len() == 6
                && tail.starts_with(['+', '-'])
                && &tail[3..4] == ":"
                && &tail[1..3] < "24"
                && &tail[4..6] < "60"
                && tail != "-00:00"))
    {
        return Ok(());
    }
    Err(bad())
}

fn calendar(name: &str, a: &[V], span: Span) -> Data<V> {
    let err = |e: jiff::Error| e.to_string();
    match name {
        "Calendar.date" => {
            let s = text(&a[0]);
            if s.len() != 10 {
                return Err("expected YYYY-MM-DD".into());
            }
            let d = s.parse::<Date>().map_err(err)?;
            if d.to_string() != s {
                return Err("expected YYYY-MM-DD".into());
            }
            Ok(string(d.to_string()))
        }
        "Calendar.parse" => {
            let s = text(&a[0]);
            datetime(s, true)?;
            let ts = s.parse::<Timestamp>().map_err(err)?;
            if !(0..=9999).contains(&ts.to_zoned_datetime(TimeZone::UTC).year()) {
                return Err("outside RFC 3339 year range".into());
            }
            Ok(int(ts.as_millisecond()))
        }
        "Calendar.format" => {
            let timestamp = Timestamp::from_millisecond(a[0].integer()).map_err(err)?;
            let zone = text(&a[1]);
            if !(0..=9999).contains(&timestamp.to_zoned_datetime(TimeZone::UTC).year()) {
                return Err("outside RFC 3339 year range".into());
            }
            if zone == "UTC" {
                return Ok(string(timestamp.to_string()));
            }
            let z = timestamp.in_tz(zone).map_err(err)?;
            if !(0..=9999).contains(&z.year()) || z.offset().seconds() % 60 != 0 {
                return Err("local date or offset outside RFC 3339 profile".into());
            }
            Ok(string(format!("{}{}", z.datetime(), z.strftime("%:z"))))
        }
        "Calendar.resolve" => {
            let s = text(&a[0]);
            datetime(s, false)?;
            let dt = s.parse::<DateTime>().map_err(err)?;
            let zone = TimeZone::get(text(&a[1])).map_err(err)?;
            let t = zone.to_ambiguous_timestamp(dt);
            let instants = match t.offset() {
                AmbiguousOffset::Gap { .. } => vec![],
                AmbiguousOffset::Fold { .. } => {
                    vec![t.earlier().map_err(err)?, t.later().map_err(err)?]
                }
                AmbiguousOffset::Unambiguous { .. } => vec![t.unambiguous().map_err(err)?],
            };
            V::array(
                instants
                    .into_iter()
                    .map(|v| int(v.as_millisecond()))
                    .collect(),
                span,
            )
            .map_err(|e| e.message)
        }
        _ => unreachable!(),
    }
}

pub fn call(name: &str, args: &[V], span: Span) -> Option<Fallible<V>> {
    if name.starts_with("Raster.") {
        return Some(result(raster::run(name, args), span));
    }
    if name.starts_with("Calendar.") {
        return Some(result(calendar(name, args, span), span));
    }
    None
}
