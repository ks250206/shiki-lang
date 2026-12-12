use super::{Data, result, string, text};
use crate::{codec::Shape, value::Value as V};
use shiki_syntax::{Fallible, Span};
const MAX_BYTES: usize = 4 * 1024 * 1024;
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
