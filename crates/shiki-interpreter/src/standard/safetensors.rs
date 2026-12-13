//! Bounded in-memory Safetensors reader. Validate the whole file, including
//! tensors the caller did not select, before returning any weights.
use super::{Data, bytes, result, string, text};
use crate::value::Value as V;
use serde::{
    Deserialize, Deserializer,
    de::{Error, MapAccess, Visitor},
};
use serde_json::value::RawValue;
use shiki_syntax::{Fallible, Literal as L, Span, TUPLE};
use std::{collections::BTreeMap, fmt, marker::PhantomData};

// JSON object parsers typically discard duplicate keys. Here that could hide
// overlapping tensor descriptions. Check uniqueness after unescaping names.
struct Unique<T>(BTreeMap<String, T>);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Unique<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Object<T>(PhantomData<T>);
        impl<'de, T: Deserialize<'de>> Visitor<'de> for Object<T> {
            type Value = Unique<T>;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("object with unique keys")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut fields = BTreeMap::new();
                while let Some(key) = map.next_key::<String>()? {
                    if fields.insert(key, map.next_value()?).is_some() {
                        return Err(A::Error::custom("duplicate key"));
                    }
                }
                Ok(Unique(fields))
            }
        }
        deserializer.deserialize_map(Object(PhantomData))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Tensor {
    dtype: String,
    shape: Vec<usize>,
    data_offsets: [usize; 2],
}

fn load(input: &[u8], wanted: &str, cnn: bool) -> Data<V> {
    let mut architecture = None;
    let prefix = input.get(..8).ok_or("truncated Safetensors prefix")?;
    let len = u64::from_le_bytes(prefix.try_into().unwrap());
    if !(2..=65_536).contains(&len) || input.len() < 8 + len as usize {
        return Err("invalid Safetensors header length".into());
    }
    let (header, data) = input[8..].split_at(len as usize);
    let header = std::str::from_utf8(header)
        .map_err(|_| "invalid header encoding")?
        .trim_end_matches(' ');
    if !header.starts_with('{') || !header.ends_with('}') {
        return Err("expected Safetensors header object".into());
    }
    let Unique(fields) = serde_json::from_str::<Unique<&RawValue>>(header)
        .map_err(|_| "invalid or duplicate header field")?;
    let mut tensors = Vec::new();
    for (name, entry) in fields {
        if name == "__metadata__" {
            let Unique(mut metadata) = serde_json::from_str::<Unique<String>>(entry.get())
                .map_err(|_| "invalid Safetensors metadata")?;
            architecture = metadata.remove("shiki.cnn");
            continue;
        }
        if !entry.get().starts_with('{') {
            return Err("expected tensor descriptor object".into());
        }
        let tensor =
            serde_json::from_str::<Tensor>(entry.get()).map_err(|_| "invalid tensor descriptor")?;
        tensors.push((name, tensor));
    }
    if cnn && tensors.len() != 1 {
        return Err("expected one CNN parameter tensor".into());
    }
    tensors.sort_unstable_by_key(|(_, t)| t.data_offsets);
    let mut cursor = 0;
    let mut found = None;
    for (name, tensor) in tensors {
        let width = match tensor.dtype.as_str() {
            "F32" => 4,
            "F64" => 8,
            _ => return Err("expected F32 or F64 weights".into()),
        };
        if tensor.shape.len() > 16 || tensor.shape.iter().any(|d| *d > 65_536) {
            return Err("invalid tensor dimensions".into());
        }
        let count = if tensor.shape.contains(&0) {
            0
        } else {
            tensor.shape.iter().try_fold(1_usize, |n, &d| {
                n.checked_mul(d)
                    .filter(|&v| v <= 65_536)
                    .ok_or("tensor exceeds element limit")
            })?
        };
        let [start, end] = tensor.data_offsets;
        if start != cursor || end > data.len() || end != start + count * width {
            return Err("tensor offset or byte count mismatch".into());
        }
        cursor = end;
        let collect_wanted = name == wanted;
        let mut values = if collect_wanted {
            Vec::with_capacity((end - start) / width)
        } else {
            Vec::new()
        };
        for chunk in data[start..end].chunks_exact(width) {
            let v = match width {
                4 => f32::from_le_bytes(chunk.try_into().unwrap()) as f64,
                _ => f64::from_le_bytes(chunk.try_into().unwrap()),
            };
            if !v.is_finite() {
                return Err("non-finite weight".into());
            }
            if collect_wanted {
                values.push(v);
            }
        }
        if collect_wanted {
            found = Some((tensor, values));
        }
    }
    if cursor != data.len() {
        return Err("unreferenced Safetensors data".into());
    }
    let (tensor, values) = found.ok_or("tensor name not found")?;
    if cnn {
        if tensor.shape != [values.len()] || tensor.dtype != "F64" {
            return Err("expected a flat F64 parameter tensor".into());
        }
        let spec = architecture.ok_or("missing shiki.cnn metadata")?;
        return V::variant(
            TUPLE,
            vec![string(spec), V::packed_floats(values)],
            Span::default(),
        )
        .map_err(|e| e.message);
    }
    let shape = tensor.shape.into_iter().map(|d| d as i64).collect();
    V::variant(
        TUPLE,
        vec![
            string(tensor.dtype),
            V::packed_ints(shape),
            V::packed_floats(values),
        ],
        Span::default(),
    )
    .map_err(|e| e.message)
}

fn save_cnn(architecture: &str, values: &V) -> Data<V> {
    let V::Array(values, _) = values else {
        unreachable!("checked weights")
    };
    if values.len() > 65_536 || architecture.len() > 65_536 {
        return Err("CNN checkpoint too large".into());
    }
    let n = values.len();
    let mut header = serde_json::json!({
        "__metadata__":{"shiki.cnn":architecture},
        "parameters":{"dtype":"F64","shape":[n],"data_offsets":[0,n*8]},
    })
    .to_string();
    while !header.len().is_multiple_of(8) {
        header.push(' ');
    }
    if header.len() > 65_536 || 8 + header.len() + n * 8 > super::BYTE_LIMIT {
        return Err("CNN checkpoint exceeds Safetensors limit".into());
    }
    let mut data = Vec::with_capacity(8 + header.len() + n * 8);
    data.extend_from_slice(&(header.len() as u64).to_le_bytes());
    data.extend_from_slice(header.as_bytes());
    match values {
        crate::array::Buffer::Packed(p) if p.kind == crate::array::Kind::Float => {
            for &w in &p.data {
                let x = f64::from_bits(w);
                if !x.is_finite() {
                    return Err("non-finite weight".into());
                }
                data.extend_from_slice(&x.to_le_bytes());
            }
        }
        _ => {
            for v in values.iter() {
                let V::Lit(L::Float(x)) = v else {
                    return Err("expected untracked model weights".into());
                };
                if !x.is_finite() {
                    return Err("non-finite weight".into());
                }
                data.extend_from_slice(&x.to_le_bytes());
            }
        }
    }
    super::array(data)
}

pub(crate) fn call(name: &str, args: &[V], span: Span) -> Fallible<V> {
    let value = match name {
        "Safetensors.save_cnn" => save_cnn(text(&args[0]), &args[1]),
        "Safetensors.load_cnn" => bytes(&args[0]).and_then(|v| load(&v, "parameters", true)),
        _ => bytes(&args[0]).and_then(|v| load(&v, text(&args[1]), false)),
    };
    result(value, span)
}
