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
    V::Lit(L::String(s.into()))
}
pub(super) fn int(n: i64) -> V {
    V::Lit(L::Int(n))
}

pub(super) fn result(value: Data<V>, span: Span) -> Fallible<V> {
    match value {
        Ok(v) => V::wrap("Ok", v, span),
        Err(e) => V::wrap("Err", string(e), span),
    }
}

/// Bytes of one byte array that a standard operation reads or returns
/// (ADR 0221): the subject limit of std.regex, 16 MiB, and 1 MiB on wasm.
pub(crate) const BYTE_LIMIT: usize = if cfg!(target_family = "wasm") {
    1 << 20
} else {
    16 << 20
};

pub(crate) fn byte_view(v: &V) -> Data<std::borrow::Cow<'_, [u8]>> {
    if let V::Array(crate::array::Buffer::Dense(d), _) = v {
        if d.bytes().len() > BYTE_LIMIT {
            return Err("byte limit exceeded".into());
        }
        return Ok(std::borrow::Cow::Borrowed(d.bytes()));
    }
    bytes(v).map(std::borrow::Cow::Owned)
}

pub(crate) fn bytes(v: &V) -> Data<Vec<u8>> {
    let V::Array(xs, _) = v else { unreachable!() };
    if xs.len() > BYTE_LIMIT {
        return Err("byte limit exceeded".into());
    }
    if let crate::array::Buffer::Dense(d) = xs {
        return Ok(d.bytes().to_vec());
    }
    let mut out = Vec::with_capacity(xs.len());
    match xs {
        crate::array::Buffer::Packed(p) if p.kind == crate::array::Kind::Int => {
            for &w in &p.data {
                if w > 255 {
                    return Err("byte outside 0..255".into());
                }
                out.push(w as u8);
            }
        }
        _ => {
            for v in xs.iter() {
                out.push(v.integer().try_into().map_err(|_| "byte outside 0..255")?);
            }
        }
    }
    Ok(out)
}

pub(crate) fn fixed_bytes<const N: usize>(v: &V, len_err: &str) -> Data<[u8; N]> {
    let V::Array(xs, _) = v else { unreachable!() };
    if xs.len() != N {
        // Preserve exact error precedence (byte limit / byte range before length).
        let _ = bytes(v)?;
        return Err(len_err.into());
    }
    if let crate::array::Buffer::Dense(d) = xs {
        return Ok(d.bytes().try_into().expect("length checked above"));
    }
    let mut out = [0u8; N];
    match xs {
        crate::array::Buffer::Packed(p) if p.kind == crate::array::Kind::Int => {
            for (dst, &w) in out.iter_mut().zip(&p.data) {
                if w > 255 {
                    return Err("byte outside 0..255".into());
                }
                *dst = w as u8;
            }
        }
        _ => {
            for (dst, v) in out.iter_mut().zip(xs.iter()) {
                *dst = v.integer().try_into().map_err(|_| "byte outside 0..255")?;
            }
        }
    }
    Ok(out)
}

pub(crate) fn array(bytes: Vec<u8>) -> Data<V> {
    if bytes.len() > BYTE_LIMIT {
        return Err("byte limit exceeded".into());
    }
    Ok(crate::bytes::dense(bytes))
}

// Let callers retain ownership of buffers that must be wiped on return.
pub(crate) fn array_slice(bytes: &[u8]) -> Data<V> {
    if bytes.len() > BYTE_LIMIT {
        return Err("byte limit exceeded".into());
    }
    Ok(V::packed_bytes(bytes))
}
