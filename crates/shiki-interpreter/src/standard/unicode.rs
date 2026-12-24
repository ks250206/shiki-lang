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
