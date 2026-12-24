//! ADR 0385. Unicode normalization of `std.text`, shared by the evaluator and
//! the native and WASI provider. The crate and its Unicode version are those
//! the lexer uses for identifiers.
use std::borrow::Cow;
use unicode_normalization::{UnicodeNormalization, is_nfc, is_nfd, is_nfkc, is_nfkd};

/// The Unicode version of the tables.
pub use unicode_normalization::UNICODE_VERSION;

/// Bytes of UTF-8 in the input and in the result: the output limit of
/// `String.replace`.
pub const LIMIT: usize = 1 << 20;
pub const TOO_LONG: &str = "normalization input or output exceeds 1 MiB";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Form {
    Nfc,
    Nfd,
    Nfkc,
    Nfkd,
}

impl Form {
    pub const ALL: [Form; 4] = [Form::Nfc, Form::Nfd, Form::Nfkc, Form::Nfkd];

    pub fn parse(name: &str) -> Option<Form> {
        Self::ALL.into_iter().find(|f| f.name() == name)
    }

    pub fn name(self) -> &'static str {
        match self {
            Form::Nfc => "NFC",
            Form::Nfd => "NFD",
            Form::Nfkc => "NFKC",
            Form::Nfkd => "NFKD",
        }
    }
}

pub fn is_normalized(text: &str, form: Form) -> bool {
    // ASCII is unchanged by every form.
    text.is_ascii()
        || match form {
            Form::Nfc => is_nfc(text),
            Form::Nfd => is_nfd(text),
            Form::Nfkc => is_nfkc(text),
            Form::Nfkd => is_nfkd(text),
        }
}

/// `None` when the input or the result exceeds [`LIMIT`]. The result stops
/// growing at the limit, however far the input would expand.
pub fn normalize(text: &str, form: Form) -> Option<Cow<'_, str>> {
    if text.len() > LIMIT {
        return None;
    }
    if is_normalized(text, form) {
        return Some(Cow::Borrowed(text));
    }
    match form {
        Form::Nfc => collect(text.nfc(), text.len()),
        Form::Nfd => collect(text.nfd(), text.len()),
        Form::Nfkc => collect(text.nfkc(), text.len()),
        Form::Nfkd => collect(text.nfkd(), text.len()),
    }
    .map(Cow::Owned)
}

fn collect(chars: impl Iterator<Item = char>, capacity: usize) -> Option<String> {
    let mut out = String::with_capacity(capacity);
    for c in chars {
        if out.len() + c.len_utf8() > LIMIT {
            return None;
        }
        out.push(c);
    }
    Some(out)
}
