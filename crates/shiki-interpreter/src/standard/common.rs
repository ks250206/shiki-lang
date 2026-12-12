use crate::value::Value as V;
use shiki_syntax::{Fallible, Literal as L, Span};

pub(super) type Data<T> = Result<T, String>;

pub(super) fn text(v: &V) -> &str {
    let V::Lit(L::String(s)) = v else {
        unreachable!()
    };
    s
}
pub(super) fn string(s: String) -> V {
    V::Lit(L::String(s))
}
pub(super) fn int(n: i64) -> V {
    V::Lit(L::Int(n))
}

pub(super) fn result(value: Data<V>, span: Span) -> Fallible<V> {
    match value {
        Ok(v) => V::variant("Ok", vec![v], span),
        Err(e) => V::variant("Err", vec![string(e)], span),
    }
}

pub(crate) const BYTE_LIMIT: usize = if cfg!(target_family = "wasm") {
    65_536
} else {
    524_288
};

pub(crate) fn bytes(v: &V) -> Data<Vec<u8>> {
    let V::Array(xs, _) = v else { unreachable!() };
    if xs.len() > BYTE_LIMIT {
        return Err("byte limit exceeded".into());
    }
    xs.iter()
        .map(|v| {
            v.integer()
                .try_into()
                .map_err(|_| "byte outside 0..255".into())
        })
        .collect()
}

pub(crate) fn array(bytes: Vec<u8>) -> Data<V> {
    array_slice(&bytes)
}

// Let callers retain ownership of buffers that must be wiped on return.
pub(crate) fn array_slice(bytes: &[u8]) -> Data<V> {
    if bytes.len() > BYTE_LIMIT {
        return Err("byte limit exceeded".into());
    }
    V::array(
        bytes.iter().map(|&v| int(v.into())).collect(),
        Span::default(),
    )
    .map_err(|e| e.message)
}
