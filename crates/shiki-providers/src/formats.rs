use super::abi::{Output, text};
use serde_json::Value;

const LIMIT: usize = 4 * 1024 * 1024;

fn from_toml(value: toml::Value) -> Option<Value> {
    use toml::Value as T;
    Some(match value {
        T::Datetime(_) => return None,
        T::Float(n) => Value::Number(serde_json::Number::from_f64(n)?),
        T::Boolean(b) => b.into(),
        T::String(s) => s.into(),
        T::Integer(i) => i.into(),
        T::Array(a) => Value::Array(a.into_iter().map(from_toml).collect::<Option<_>>()?),
        T::Table(t) => Value::Object(
            t.into_iter()
                .map(|(k, v)| Some((k, from_toml(v)?)))
                .collect::<Option<_>>()?,
        ),
    })
}

fn yaml(raw: &str) -> Option<Value> {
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
    serde_saphyr::from_str_with_options(raw, options).ok()
}

pub(super) fn run(op: &str, args: &[&[u8]]) -> Output {
    let [format, data] = args else { return None };
    if args.iter().any(|a| a.len() > LIMIT) {
        return None;
    }
    let s = text(data)?;
    let format = text(format)?;
    let mut value: Value = match (op, format) {
        ("parse", "toml") => from_toml(toml::from_str(s).ok()?)?,
        ("parse", "yaml") => yaml(s)?,
        ("parse", "json") | ("serialize", _) => serde_json::from_str(s).ok()?,
        _ => return None,
    };
    value.sort_all_objects();
    let bytes = match (op, format) {
        ("serialize", "toml") => Some(toml::to_string(&value).ok()?.into_bytes()),
        ("serialize", "yaml") => Some(serde_saphyr::to_string(&value).ok()?.into_bytes()),
        ("parse", _) | ("serialize", "json") => serde_json::to_vec(&value).ok(),
        _ => None,
    }?;
    (bytes.len() <= LIMIT).then_some(bytes)
}

#[test]
fn strict_profile() {
    for s in [
        "a: &a 1",
        "a: *a",
        "<<: {a: 1}",
        "a: .inf",
        "a: .nan",
        "---\na\n---\nb",
        &format!("{}1{}", "[".repeat(50), "]".repeat(50)),
    ] {
        assert!(run("parse", &[b"yaml", s.as_bytes()]).is_none(), "{s}");
    }
    for s in ["v = nan", "v = { when = 2000-01-01 }"] {
        assert!(run("parse", &[b"toml", s.as_bytes()]).is_none());
    }
}

#[test]
fn size_limits() {
    let mut input = vec![b' '; LIMIT];
    input.push(b'1');
    assert!(run("parse", &[b"json", &input]).is_none());
    let json = format!(r#"{{"x":[0,0,0,0,"{}"]}}"#, "a".repeat(LIMIT - 18));
    assert_eq!(json.len(), LIMIT);
    assert!(run("serialize", &[b"toml", json.as_bytes()]).is_none());
}
