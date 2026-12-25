//! ADR 0385. A domain of its own, so that only a program that normalizes
//! text links the tables. Inputs are the form and the text. `normalize`
//! fails when the text or the result exceeds 1 MiB.
use super::abi::{Output, text};
use shiki_syntax::suggest::normalization::{Form, is_normalized, normalize};

pub(super) fn run(op: &str, args: &[&[u8]]) -> Output {
    let &[form, data] = args else { return None };
    let (form, data) = (Form::parse(text(form)?)?, text(data)?);
    match op {
        "normalize" => Some(normalize(data, form)?.into_owned().into_bytes()),
        "is_normalized" => Some(vec![u8::from(is_normalized(data, form))]),
        _ => None,
    }
}
