use super::abi::{Output, text};
use base64::prelude::*;
use encoding_rs::{Encoding, UTF_16BE, UTF_16LE};

pub(super) fn run(op: &str, args: &[&[u8]]) -> Output {
    let &[label, data] = args else { return None };
    // As with character sets, decode returns UTF-8 and encode consumes it.
    // Keep ISO-8859-1 distinct from the WHATWG alias for Windows-1252.
    match (op, label) {
        ("decode", b"latin1-strict") => {
            return Some(
                data.iter()
                    .copied()
                    .map(char::from)
                    .collect::<String>()
                    .into_bytes(),
            );
        }
        ("encode", b"latin1-strict") => {
            return text(data)?.chars().map(|c| u8::try_from(c).ok()).collect();
        }
        ("decode", b"base64") => return Some(BASE64_STANDARD.encode(data).into_bytes()),
        ("encode", b"base64") => return BASE64_STANDARD.decode(data).ok(),
        ("decode", b"base64url") => return Some(BASE64_URL_SAFE_NO_PAD.encode(data).into_bytes()),
        ("encode", b"base64url") => return BASE64_URL_SAFE_NO_PAD.decode(data).ok(),
        ("encode", b"f32be" | b"f32le" | b"f64be" | b"f64le") => {
            let value = text(data)?.parse::<f64>().ok()?;
            let value = if value.is_nan() { f64::NAN } else { value };
            let mut bytes = if label.starts_with(b"f32") {
                let narrow = value as f32;
                if value.is_finite() && !narrow.is_finite() {
                    return None;
                }
                (if narrow.is_nan() { f32::NAN } else { narrow })
                    .to_be_bytes()
                    .to_vec()
            } else {
                value.to_be_bytes().to_vec()
            };
            if label.ends_with(b"le") {
                bytes.reverse();
            }
            return Some(bytes);
        }
        ("decode", b"f32be" | b"f32le" | b"f64be" | b"f64le") => {
            let value = match label {
                b"f32be" => f32::from_be_bytes(data.try_into().ok()?) as f64,
                b"f32le" => f32::from_le_bytes(data.try_into().ok()?) as f64,
                b"f64be" => f64::from_be_bytes(data.try_into().ok()?),
                _ => f64::from_le_bytes(data.try_into().ok()?),
            };
            return Some(value.to_string().into_bytes());
        }
        _ => {}
    }
    let enc = Encoding::for_label_no_replacement(label)?;
    match op {
        "decode" => Some(
            enc.decode_without_bom_handling_and_without_replacement(data)?
                .into_owned()
                .into_bytes(),
        ),
        "encode" if enc == UTF_16LE || enc == UTF_16BE => {
            // encoding_rs uses UTF-8 as the output encoding for UTF-16 labels.
            Some(
                text(data)?
                    .encode_utf16()
                    .flat_map(if enc == UTF_16LE {
                        u16::to_le_bytes
                    } else {
                        u16::to_be_bytes
                    })
                    .collect(),
            )
        }
        "encode" => {
            let (bytes, _, errors) = enc.encode(text(data)?);
            (!errors).then(|| bytes.into_owned())
        }
        _ => None,
    }
}
