//! UTF-8 and Latin-1 byte/text conversions of `Bytes`, which need no Cargo
//! dependency (ADR 0291): the Shiki standard modules call them, so a
//! program using `WebFormat`, `Ident` or `std.url` stays offline-buildable.
use super::{BYTE_LIMIT, Data, array_slice, bytes, string, text};
use crate::value::Value as V;
use shiki_syntax::{Fallible, Span};

/// The `Bytes` members implemented here.
pub(crate) fn member(name: &str) -> bool {
    matches!(name, "utf8" | "from_utf8" | "from_latin1" | "to_latin1")
}

pub fn call(name: &str, args: &[V], span: Span) -> Fallible<V> {
    super::result(run(name, args), span)
}

fn input(v: &V) -> Data<&str> {
    let s = text(v);
    if s.len() > BYTE_LIMIT {
        Err("byte limit exceeded".into())
    } else {
        Ok(s)
    }
}

/// Narrow packed Array[Int] words directly into the decoder input.
/// Short strings stay on the stack and can use Text's inline storage.
pub(crate) fn packed_utf8(words: &[u64]) -> Data<V> {
    if words.len() > BYTE_LIMIT {
        return Err("byte limit exceeded".into());
    }
    let narrow = |dst: &mut [u8]| -> Data<()> {
        for (byte, &word) in dst.iter_mut().zip(words) {
            *byte = u8::try_from(word).map_err(|_| "byte outside 0..255")?;
        }
        Ok(())
    };
    let mut short = [0u8; 32];
    if let Some(bytes) = short.get_mut(..words.len()) {
        narrow(bytes)?;
        let text = std::str::from_utf8(bytes).map_err(|_| "invalid UTF-8")?;
        Ok(V::Lit(shiki_syntax::Literal::String(text.into())))
    } else {
        let mut bytes = vec![0; words.len()];
        narrow(&mut bytes)?;
        Ok(string(
            String::from_utf8(bytes).map_err(|_| "invalid UTF-8")?,
        ))
    }
}

fn run(name: &str, a: &[V]) -> Data<V> {
    match name {
        "Bytes.utf8" => array_slice(input(&a[0])?.as_bytes()),
        "Bytes.from_utf8"
            if let V::Array(crate::array::Buffer::Packed(p), _) = &a[0]
                && p.kind == crate::array::Kind::Int =>
        {
            packed_utf8(&p.data)
        }
        "Bytes.from_utf8" => Ok(string(
            String::from_utf8(bytes(&a[0])?).map_err(|_| "invalid UTF-8")?,
        )),
        "Bytes.from_latin1" => Ok(string(latin1(bytes(&a[0])?))),
        "Bytes.to_latin1" => {
            let s = input(&a[0])?;
            if s.is_ascii() {
                return array_slice(s.as_bytes());
            }
            let mut out = Vec::with_capacity(s.len());
            for ch in s.chars() {
                let code = ch as u32;
                if code > 0xFF {
                    return Err("character outside Latin-1".into());
                }
                out.push(code as u8);
            }
            array_slice(&out)
        }
        _ => unreachable!(),
    }
}

/// ISO-8859-1 keeps the C1 controls, unlike the WHATWG label "latin1".
fn latin1(data: Vec<u8>) -> String {
    if data.is_ascii() {
        return String::from_utf8(data).unwrap();
    }
    let extra = data.iter().filter(|&&b| b >= 0x80).count();
    let mut out = String::with_capacity(data.len() + extra);
    for b in data {
        out.push(char::from(b));
    }
    out
}
