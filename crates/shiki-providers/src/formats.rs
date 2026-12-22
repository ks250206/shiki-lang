use super::abi::{Output, text};
use serde::de::{DeserializeSeed, MapAccess, SeqAccess, Visitor};
use serde_json::Value;
use std::collections::BTreeMap;

const LIMIT: usize = 4 * 1024 * 1024;
const WIRE_LIMIT: usize = 16 * 1024 * 1024;

fn ok_packet(payload: Vec<u8>) -> Vec<u8> {
    let mut out = Vec::with_capacity(payload.len() + 1);
    out.push(0);
    out.extend_from_slice(&payload);
    out
}

fn err_packet(msg: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(msg.len() + 1);
    out.push(1);
    out.extend_from_slice(msg.as_bytes());
    out
}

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

fn yaml_options() -> serde_saphyr::Options {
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
    options
}

fn yaml(raw: &str) -> Option<Value> {
    serde_saphyr::from_str_with_options(raw, yaml_options()).ok()
}

/// Compact compile-time schema hint for YAML plain scalar text preservation (ADR 0144).
#[derive(Clone, Debug)]
enum YamlHint {
    Any,
    Text,
    Option(Box<YamlHint>),
    Array(Box<YamlHint>),
    Tuple(Vec<YamlHint>),
    Map(Box<YamlHint>),
    Record {
        fields: BTreeMap<String, YamlHint>,
        catchall: Option<Box<YamlHint>>,
    },
    Ref(usize),
}

struct YamlHints {
    defs: Vec<YamlHint>,
    root: YamlHint,
}

impl YamlHints {
    fn parse_node(v: &Value, depth: usize) -> Option<YamlHint> {
        if depth > 64 {
            return None;
        }
        match v {
            Value::String(s) if s == "*" => Some(YamlHint::Any),
            Value::String(s) if s == "s" => Some(YamlHint::Text),
            Value::Array(xs) => {
                let tag = xs.first()?.as_str()?;
                match tag {
                    "?" if xs.len() == 2 => Some(YamlHint::Option(Box::new(Self::parse_node(
                        &xs[1],
                        depth + 1,
                    )?))),
                    "a" if xs.len() == 2 => Some(YamlHint::Array(Box::new(Self::parse_node(
                        &xs[1],
                        depth + 1,
                    )?))),
                    "m" if xs.len() == 2 => Some(YamlHint::Map(Box::new(Self::parse_node(
                        &xs[1],
                        depth + 1,
                    )?))),
                    "t" if xs.len() == 2 => {
                        let items = xs[1].as_array()?;
                        let mut out = Vec::with_capacity(items.len());
                        for item in items {
                            out.push(Self::parse_node(item, depth + 1)?);
                        }
                        Some(YamlHint::Tuple(out))
                    }
                    "r" if xs.len() == 2 || xs.len() == 3 => {
                        let obj = xs[1].as_object()?;
                        let mut fields = BTreeMap::new();
                        for (k, fv) in obj {
                            fields.insert(k.clone(), Self::parse_node(fv, depth + 1)?);
                        }
                        let catchall = if xs.len() == 3 {
                            Some(Box::new(Self::parse_node(&xs[2], depth + 1)?))
                        } else {
                            None
                        };
                        Some(YamlHint::Record { fields, catchall })
                    }
                    "#" if xs.len() == 2 => Some(YamlHint::Ref(xs[1].as_u64()? as usize)),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    fn parse(raw: &str) -> Option<Self> {
        let v: Value = serde_json::from_str(raw).ok()?;
        if let Value::Object(map) = &v
            && let Some(root_v) = map.get("r")
        {
            let mut defs = Vec::new();
            if let Some(Value::Array(ds)) = map.get("d") {
                for d in ds {
                    defs.push(Self::parse_node(d, 0)?);
                }
            }
            let root = Self::parse_node(root_v, 0)?;
            return Some(Self { defs, root });
        }
        let root = Self::parse_node(&v, 0)?;
        Some(Self {
            defs: Vec::new(),
            root,
        })
    }

    fn resolve<'a>(&'a self, mut hint: &'a YamlHint) -> &'a YamlHint {
        for _ in 0..64 {
            match hint {
                YamlHint::Ref(idx) => {
                    if let Some(target) = self.defs.get(*idx) {
                        hint = target;
                    } else {
                        return &YamlHint::Any;
                    }
                }
                _ => return hint,
            }
        }
        &YamlHint::Any
    }
}

#[derive(Clone, Copy)]
struct YamlSeed<'a> {
    hints: &'a YamlHints,
    hint: &'a YamlHint,
}

impl<'de> DeserializeSeed<'de> for YamlSeed<'_> {
    type Value = Value;
    fn deserialize<D: serde::Deserializer<'de>>(self, d: D) -> Result<Self::Value, D::Error> {
        let hint = self.hints.resolve(self.hint);
        match hint {
            YamlHint::Text | YamlHint::Option(_) => d.deserialize_option(YamlVisitor {
                hints: self.hints,
                hint,
            }),
            YamlHint::Array(_)
            | YamlHint::Tuple(_)
            | YamlHint::Map(_)
            | YamlHint::Record { .. } => d.deserialize_any(YamlVisitor {
                hints: self.hints,
                hint,
            }),
            _ => serde::Deserialize::deserialize(d),
        }
    }
}

struct YamlVisitor<'a> {
    hints: &'a YamlHints,
    hint: &'a YamlHint,
}

impl<'de> Visitor<'de> for YamlVisitor<'_> {
    type Value = Value;
    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("a YAML value")
    }
    fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Self::Value, E> {
        Ok(Value::String(v.to_owned()))
    }
    fn visit_string<E: serde::de::Error>(self, v: String) -> Result<Self::Value, E> {
        Ok(Value::String(v))
    }
    fn visit_bool<E: serde::de::Error>(self, v: bool) -> Result<Self::Value, E> {
        Ok(Value::Bool(v))
    }
    fn visit_i64<E: serde::de::Error>(self, v: i64) -> Result<Self::Value, E> {
        Ok(v.into())
    }
    fn visit_u64<E: serde::de::Error>(self, v: u64) -> Result<Self::Value, E> {
        Ok(v.into())
    }
    fn visit_f64<E: serde::de::Error>(self, v: f64) -> Result<Self::Value, E> {
        Ok(serde_json::Number::from_f64(v).map_or(Value::Null, Into::into))
    }
    fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
        Ok(Value::Null)
    }
    fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> {
        Ok(Value::Null)
    }
    fn visit_some<D: serde::Deserializer<'de>>(self, d: D) -> Result<Self::Value, D::Error> {
        match self.hint {
            YamlHint::Option(inner) => DeserializeSeed::deserialize(
                YamlSeed {
                    hints: self.hints,
                    hint: inner,
                },
                d,
            ),
            YamlHint::Text => d.deserialize_string(self),
            other => DeserializeSeed::deserialize(
                YamlSeed {
                    hints: self.hints,
                    hint: other,
                },
                d,
            ),
        }
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
        let mut out = Vec::new();
        loop {
            let item = match self.hint {
                YamlHint::Array(element) => seq.next_element_seed(YamlSeed {
                    hints: self.hints,
                    hint: element,
                })?,
                YamlHint::Tuple(items) if out.len() < items.len() => {
                    seq.next_element_seed(YamlSeed {
                        hints: self.hints,
                        hint: &items[out.len()],
                    })?
                }
                _ => seq.next_element::<Value>()?,
            };
            match item {
                Some(v) => out.push(v),
                None => return Ok(Value::Array(out)),
            }
        }
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut out = serde_json::Map::new();
        while let Some(key) = map.next_key::<String>()? {
            let field = match self.hint {
                YamlHint::Map(value) => Some(value.as_ref()),
                YamlHint::Record { fields, catchall } => fields.get(&key).or(catchall.as_deref()),
                _ => None,
            };
            let value = match field {
                Some(hint) => map.next_value_seed(YamlSeed {
                    hints: self.hints,
                    hint,
                })?,
                None => map.next_value::<Value>()?,
            };
            out.insert(key, value);
        }
        Ok(Value::Object(out))
    }
}

fn charge_add(total: &mut usize, add: usize) -> Result<(), &'static str> {
    *total = total.saturating_add(add);
    if *total > LIMIT {
        Err("output exceeds 4 MiB")
    } else {
        Ok(())
    }
}

fn charge_est(value: &Value, total: &mut usize) -> Result<(), &'static str> {
    match value {
        Value::Null => charge_add(total, 4),
        Value::Bool(b) => charge_add(total, if *b { 4 } else { 5 }),
        Value::Number(n) => charge_add(
            total,
            if n.as_i64().is_some_and(|i| i < 0) {
                2
            } else {
                1
            },
        ),
        Value::String(s) => charge_add(total, s.len()),
        Value::Array(xs) => {
            charge_add(total, xs.len().saturating_add(1).max(2))?;
            for x in xs {
                charge_est(x, total)?;
            }
            Ok(())
        }
        Value::Object(map) => {
            charge_add(total, 2)?;
            for (k, v) in map {
                charge_add(total, k.len() + 2)?;
                charge_est(v, total)?;
            }
            Ok(())
        }
    }
}

fn json_to_toml(value: Value) -> Result<toml::Value, String> {
    use toml::Value as T;
    Ok(match value {
        Value::Null => {
            return Err("TOML does not support null values; use @serde(skip_if_none)".into());
        }
        Value::Bool(b) => T::Boolean(b),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                T::Integer(i)
            } else if let Some(f) = n.as_f64().filter(|f| f.is_finite()) {
                T::Float(f)
            } else {
                return Err("TOML: expected signed 64-bit integer or finite float".into());
            }
        }
        Value::String(s) => T::String(s),
        Value::Array(xs) => {
            let mut out = Vec::with_capacity(xs.len());
            for x in xs {
                out.push(json_to_toml(x)?);
            }
            T::Array(out)
        }
        Value::Object(map) => {
            let mut table = toml::Table::new();
            for (k, v) in map {
                table.insert(k, json_to_toml(v)?);
            }
            T::Table(table)
        }
    })
}

fn decode_toml(data: &[u8]) -> Output {
    if data.len() > LIMIT {
        return Some(err_packet("input exceeds 4 MiB"));
    }
    let Ok(s) = std::str::from_utf8(data) else {
        return Some(err_packet("TOML: invalid UTF-8"));
    };
    let doc: toml::Table = match toml::from_str(s) {
        Ok(t) => t,
        Err(e) => return Some(err_packet(&format!("TOML: {}", e.message()))),
    };
    let mut pending: Vec<&toml::Value> = doc.values().collect();
    while let Some(item) = pending.pop() {
        match item {
            toml::Value::Float(n) if !n.is_finite() => {
                return Some(err_packet("TOML: non-finite number"));
            }
            toml::Value::Datetime(_) => {
                return Some(err_packet("TOML: quote dates and times"));
            }
            toml::Value::Array(xs) => pending.extend(xs),
            toml::Value::Table(row) => pending.extend(row.values()),
            _ => {}
        }
    }
    let Some(value) = from_toml(toml::Value::Table(doc)) else {
        return Some(err_packet("TOML: invalid value"));
    };
    let Ok(bytes) = serde_json::to_vec(&value) else {
        return Some(err_packet("TOML: serialization failed"));
    };
    Some(ok_packet(bytes))
}

fn decode_yaml(data: &[u8], hint_bytes: Option<&[u8]>) -> Output {
    if data.len() > LIMIT {
        return Some(err_packet("input exceeds 4 MiB"));
    }
    let Ok(s) = std::str::from_utf8(data) else {
        return Some(err_packet("YAML: invalid UTF-8"));
    };
    let hints = match hint_bytes {
        Some(raw) if !raw.is_empty() => {
            let Ok(h) = std::str::from_utf8(raw) else {
                return Some(err_packet("YAML: invalid schema hint"));
            };
            match YamlHints::parse(h) {
                Some(parsed) => parsed,
                None => return Some(err_packet("YAML: invalid schema hint")),
            }
        }
        _ => YamlHints {
            defs: Vec::new(),
            root: YamlHint::Any,
        },
    };
    let res = serde_saphyr::with_deserializer_from_str_with_options(s, yaml_options(), |d| {
        DeserializeSeed::deserialize(
            YamlSeed {
                hints: &hints,
                hint: &hints.root,
            },
            d,
        )
    });
    let value = match res {
        Ok(v) => v,
        Err(e) => {
            let msg = format!(
                "YAML: {}",
                e.to_string().chars().take(256).collect::<String>()
            );
            return Some(err_packet(&msg));
        }
    };
    let Ok(bytes) = serde_json::to_vec(&value) else {
        return Some(err_packet("YAML: serialization failed"));
    };
    Some(ok_packet(bytes))
}

fn encode_toml(data: &[u8]) -> Output {
    if data.len() > WIRE_LIMIT {
        return Some(err_packet("output exceeds 4 MiB"));
    }
    let Ok(s) = std::str::from_utf8(data) else {
        return Some(err_packet("TOML: invalid UTF-8"));
    };
    let value: Value = match serde_json::from_str(s) {
        Ok(v) => v,
        Err(e) => return Some(err_packet(&format!("TOML: {e}"))),
    };
    let mut est = 0usize;
    if let Err(msg) = charge_est(&value, &mut est) {
        return Some(err_packet(msg));
    }
    let toml_val = match json_to_toml(value) {
        Ok(v) => v,
        Err(msg) => return Some(err_packet(&msg)),
    };
    let out = match toml::to_string(&toml_val) {
        Ok(text) => text,
        Err(e) => return Some(err_packet(&e.to_string())),
    };
    if out.len() > LIMIT {
        return Some(err_packet("encoded document exceeds 4 MiB"));
    }
    Some(ok_packet(out.into_bytes()))
}

fn encode_yaml(data: &[u8]) -> Output {
    if data.len() > WIRE_LIMIT {
        return Some(err_packet("output exceeds 4 MiB"));
    }
    let Ok(s) = std::str::from_utf8(data) else {
        return Some(err_packet("YAML: invalid UTF-8"));
    };
    let value: Value = match serde_json::from_str(s) {
        Ok(v) => v,
        Err(e) => return Some(err_packet(&format!("YAML: {e}"))),
    };
    let mut est = 0usize;
    if let Err(msg) = charge_est(&value, &mut est) {
        return Some(err_packet(msg));
    }
    let out = match serde_saphyr::to_string(&value) {
        Ok(text) => text,
        Err(e) => return Some(err_packet(&e.to_string())),
    };
    if out.len() > LIMIT {
        return Some(err_packet("encoded document exceeds 4 MiB"));
    }
    Some(ok_packet(out.into_bytes()))
}

pub(super) fn run(op: &str, args: &[&[u8]]) -> Output {
    match op {
        "decode_toml" => {
            let [data] = args else { return None };
            return decode_toml(data);
        }
        "encode_toml" => {
            let [data] = args else { return None };
            return encode_toml(data);
        }
        "decode_yaml" => {
            return match args {
                [data] => decode_yaml(data, None),
                [data, hint] => decode_yaml(data, Some(hint)),
                _ => None,
            };
        }
        "encode_yaml" => {
            let [data] = args else { return None };
            return encode_yaml(data);
        }
        _ => {}
    }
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

#[test]
fn typed_toml_and_yaml_bridge() {
    let ok = |out: Output| -> String {
        let b = out.expect("packet");
        assert_eq!(
            b[0],
            0,
            "unexpected error: {:?}",
            std::str::from_utf8(&b[1..])
        );
        String::from_utf8(b[1..].to_vec()).unwrap()
    };
    let err = |out: Output| -> String {
        let b = out.expect("packet");
        assert_eq!(
            b[0],
            1,
            "expected error, got: {:?}",
            std::str::from_utf8(&b[1..])
        );
        String::from_utf8(b[1..].to_vec()).unwrap()
    };
    // TOML decode/encode and exact error diagnostics
    assert_eq!(
        ok(run("decode_toml", &[b"a = 1\nb = 1.5\n"])),
        r#"{"a":1,"b":1.5}"#
    );
    assert_eq!(
        err(run("decode_toml", &[b"a = nan\n"])),
        "TOML: non-finite number"
    );
    assert_eq!(
        err(run("decode_toml", &[b"a = 2000-01-01\n"])),
        "TOML: quote dates and times"
    );
    assert_eq!(
        err(run("encode_toml", &[br#"{"a":null}"#])),
        "TOML does not support null values; use @serde(skip_if_none)"
    );
    assert_eq!(ok(run("encode_toml", &[br#"{"a":1}"#])), "a = 1\n");

    // YAML plain scalar text preservation via compile-time schema hint
    let hint = br#"["r",{"name":"s","code":"s","count":"*","tags":["a","s"],"note":["?","s"]}]"#;
    let yaml_doc = b"name: yes\ncode: 0123\ncount: 7\ntags: [on, 1.0]\nnote: ~\n";
    let decoded: Value = serde_json::from_str(&ok(run("decode_yaml", &[yaml_doc, hint]))).unwrap();
    assert_eq!(decoded["name"], "yes");
    assert_eq!(decoded["code"], "0123");
    assert_eq!(decoded["count"], 7);
    assert_eq!(decoded["tags"], serde_json::json!(["on", "1.0"]));
    assert_eq!(decoded["note"], Value::Null);

    // YAML recursive hint & boundary limits
    let rec_hint = br##"{"d":[["r",{"text":"s","replies":["a",["#",0]]}]],"r":["#",0]}"##;
    let rec_doc = b"text: 0123\nreplies:\n  - text: no\n    replies: []\n";
    let rec_val: Value =
        serde_json::from_str(&ok(run("decode_yaml", &[rec_doc, rec_hint]))).unwrap();
    assert_eq!(rec_val["text"], "0123");
    assert_eq!(rec_val["replies"][0]["text"], "no");

    let big = vec![b'x'; LIMIT];
    assert_eq!(ok(run("decode_yaml", &[&big, br#""s""#])).len(), LIMIT + 2);
    let mut too_big = big.clone();
    too_big.push(b'x');
    assert_eq!(
        err(run("decode_yaml", &[&too_big, br#""s""#])),
        "input exceeds 4 MiB"
    );
    let big_json = format!("\"{}\"", "x".repeat(LIMIT));
    assert_eq!(
        err(run("encode_yaml", &[big_json.as_bytes()])),
        "encoded document exceeds 4 MiB"
    );
    let big_map_json = format!(r#"{{"k":"{}"}}"#, "x".repeat(LIMIT));
    assert_eq!(
        err(run("encode_toml", &[big_map_json.as_bytes()])),
        "output exceeds 4 MiB"
    );
    // Invalid UTF-8 rejection across TOML and YAML bridge operations
    let bad_utf8: &[u8] = &[0xff, 0xfe];
    assert_eq!(err(run("decode_toml", &[bad_utf8])), "TOML: invalid UTF-8");
    assert_eq!(err(run("encode_toml", &[bad_utf8])), "TOML: invalid UTF-8");
    assert_eq!(err(run("decode_yaml", &[bad_utf8])), "YAML: invalid UTF-8");
    assert_eq!(err(run("encode_yaml", &[bad_utf8])), "YAML: invalid UTF-8");
    assert_eq!(
        err(run("decode_yaml", &[b"a: 1\n", bad_utf8])),
        "YAML: invalid schema hint"
    );
}
