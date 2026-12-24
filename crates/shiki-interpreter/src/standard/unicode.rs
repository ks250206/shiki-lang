//! Unicode normalization of `std.text` (ADR 0385).
use super::{Data, string, text};
use crate::value::Value as V;
use shiki_syntax::suggest::normalization::{Form, TOO_LONG, is_normalized, normalize};
use shiki_syntax::{Fallible, Literal, Span};

/// The `Bytes` members implemented here.
pub(crate) fn member(name: &str) -> bool {
    matches!(name, "normalize" | "is_normalized")
}

pub fn call(name: &str, args: &[V], span: Span) -> Fallible<V> {
    super::result(run(name, args), span)
}

fn run(name: &str, a: &[V]) -> Data<V> {
    let form = Form::parse(text(&a[1])).ok_or("unknown normalization form")?;
    if name == "Bytes.is_normalized" {
        return Ok(V::Lit(Literal::Bool(is_normalized(text(&a[0]), form))));
    }
    normalize(text(&a[0]), form)
        .map(|s| string(s.into_owned()))
        .ok_or_else(|| TOO_LONG.into())
}

/// The provider call of `std.wire` for the Core VM, which reads the same
/// `std.text` as Native Core: length-prefixed fields, then a reply with a
/// status byte. Every failure has the status 1, as in `shiki-providers`.
pub(crate) fn packet(input: &[u8]) -> Vec<u8> {
    let run = || {
        let mut rest = input;
        let mut field = || {
            let (size, tail) = rest.split_first_chunk::<4>()?;
            let (field, tail) = tail.split_at_checked(u32::from_le_bytes(*size) as usize)?;
            rest = tail;
            std::str::from_utf8(field).ok()
        };
        let (domain, op) = (field()?, field()?);
        let (form, text) = (Form::parse(field()?)?, field()?);
        if domain != "unicode" || !rest.is_empty() {
            return None;
        }
        let mut reply = vec![0];
        match op {
            "normalize" => reply.extend_from_slice(normalize(text, form)?.as_bytes()),
            "is_normalized" => reply.push(is_normalized(text, form).into()),
            _ => return None,
        }
        Some(reply)
    };
    run().unwrap_or_else(|| vec![1])
}
