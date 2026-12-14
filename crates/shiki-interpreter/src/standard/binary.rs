//! Portable byte adapters. Only host.rs can ask the operating system for entropy.
use super::{BYTE_LIMIT, Data, array, array_slice, bytes, fixed_bytes, int, string, text};
use crate::value::Value as V;
use base64::prelude::*;
use sha2::{Digest, Sha256, Sha512};
use shiki_syntax::{Fallible, Literal, Span};
use uuid::{Builder, Uuid};

pub(crate) fn call(name: &str, args: &[V], span: Span) -> Fallible<V> {
    super::result(run(name, args), span)
}

fn parse_uuid(s: &str) -> Data<Uuid> {
    // RFC 9562 text, including Nil and Max. Do not silently accept a URN
    // prefix, braces or UUIDs missing the four hyphens.
    if s.len() == 36 {
        Uuid::parse_str(s).map_err(|_| "invalid UUID".into())
    } else {
        Err("expected UUID in 8-4-4-4-12 notation".into())
    }
}

// Both std.bytes and Fs.lines decode strictly. In particular, ISO-8859-1
// must retain the C1 controls, unlike the WHATWG label "latin1".
#[derive(Clone, Copy)]
pub(crate) enum TextEncoding {
    Utf8,
    Latin1,
    Windows1252,
    ShiftJis,
}

impl TextEncoding {
    pub(crate) fn decode(self, data: Vec<u8>) -> Data<String> {
        let (encoding, label) = match self {
            Self::Utf8 => return String::from_utf8(data).map_err(|_| "invalid UTF-8".into()),
            Self::Latin1 => {
                if data.is_ascii() {
                    return Ok(String::from_utf8(data).unwrap());
                }
                let extra = data.iter().filter(|&&b| b >= 0x80).count();
                let mut out = String::with_capacity(data.len() + extra);
                for b in data {
                    out.push(char::from(b));
                }
                return Ok(out);
            }
            Self::Windows1252 => (encoding_rs::WINDOWS_1252, "Windows-1252"),
            Self::ShiftJis => (encoding_rs::SHIFT_JIS, "Shift_JIS"),
        };
        encoding
            .decode_without_bom_handling_and_without_replacement(&data)
            .map(|text| text.into_owned())
            .ok_or_else(|| format!("invalid {label}"))
    }
}

fn run(name: &str, a: &[V]) -> Data<V> {
    let input = |limit| {
        let s = text(&a[0]);
        if s.len() > limit {
            Err("byte limit exceeded")
        } else {
            Ok(s)
        }
    };
    // IEEE 754 values, including NaN and the infinities, round-trip through
    // the float encodings; NaN is written as the canonical quiet NaN so every
    // target produces the same bytes (ADR 0134).
    let float_arg = |v: &V| -> Data<f64> {
        let x = v.float().ok_or_else(|| "expected F64".to_string())?;
        Ok(if x.is_nan() { f64::NAN } else { x })
    };
    let narrow = |x: f64| -> Data<f32> {
        let y = x as f32;
        if x.is_finite() && !y.is_finite() {
            return Err("float overflows F32".into());
        }
        Ok(if y.is_nan() { f32::NAN } else { y })
    };
    let s = match name {
        "Bytes.utf8" => return array_slice(input(BYTE_LIMIT)?.as_bytes()),
        "Bytes.from_utf8" => TextEncoding::Utf8.decode(bytes(&a[0])?)?,
        "Bytes.from_latin1" => TextEncoding::Latin1.decode(bytes(&a[0])?)?,
        "Bytes.from_windows1252" => TextEncoding::Windows1252.decode(bytes(&a[0])?)?,
        "Bytes.from_shift_jis" => TextEncoding::ShiftJis.decode(bytes(&a[0])?)?,
        "Bytes.to_latin1" => {
            let s = input(BYTE_LIMIT)?;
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
            return array_slice(&out);
        }
        "Bytes.to_windows1252" => {
            let s = input(BYTE_LIMIT)?;
            let (out, _, unmappable) = encoding_rs::WINDOWS_1252.encode(s);
            if unmappable {
                return Err("character outside Windows-1252".into());
            }
            return array_slice(&out);
        }
        "Bytes.to_shift_jis" => {
            let s = input(BYTE_LIMIT)?;
            let (out, _, unmappable) = encoding_rs::SHIFT_JIS.encode(s);
            if unmappable {
                return Err("character outside Shift_JIS".into());
            }
            return array_slice(&out);
        }
        "Bytes.hex" => hex::encode(bytes(&a[0])?),
        "Bytes.from_hex" => {
            return array(hex::decode(input(2 * BYTE_LIMIT)?).map_err(|_| "invalid hex")?);
        }
        "Bytes.base64" => BASE64_STANDARD.encode(bytes(&a[0])?),
        "Bytes.from_base64" => {
            let encoded = input(BYTE_LIMIT.div_ceil(3) * 4)?;
            return array(
                BASE64_STANDARD
                    .decode(encoded)
                    .map_err(|_| "invalid base64")?,
            );
        }
        "Bytes.base64url" => BASE64_URL_SAFE_NO_PAD.encode(bytes(&a[0])?),
        "Bytes.from_base64url" => {
            let encoded = input(BYTE_LIMIT.div_ceil(3) * 4)?;
            return array(
                BASE64_URL_SAFE_NO_PAD
                    .decode(encoded)
                    .map_err(|_| "invalid base64url")?,
            );
        }
        "Bytes.f32_to_be" => return array_slice(&narrow(float_arg(&a[0])?)?.to_be_bytes()),
        "Bytes.f32_to_le" => return array_slice(&narrow(float_arg(&a[0])?)?.to_le_bytes()),
        "Bytes.f32_from_be" => {
            let raw = fixed_bytes::<4>(&a[0], "expected 4 bytes for F32")?;
            let x = f32::from_be_bytes(raw) as f64;
            return Ok(V::Lit(Literal::Float(if x.is_nan() {
                f64::NAN
            } else {
                x
            })));
        }
        "Bytes.f32_from_le" => {
            let raw = fixed_bytes::<4>(&a[0], "expected 4 bytes for F32")?;
            let x = f32::from_le_bytes(raw) as f64;
            return Ok(V::Lit(Literal::Float(if x.is_nan() {
                f64::NAN
            } else {
                x
            })));
        }
        "Bytes.f64_to_be" => return array_slice(&float_arg(&a[0])?.to_be_bytes()),
        "Bytes.f64_to_le" => return array_slice(&float_arg(&a[0])?.to_le_bytes()),
        "Bytes.f64_from_be" => {
            let raw = fixed_bytes::<8>(&a[0], "expected 8 bytes for F64")?;
            let x = f64::from_be_bytes(raw);
            return Ok(V::Lit(Literal::Float(if x.is_nan() {
                f64::NAN
            } else {
                x
            })));
        }
        "Bytes.f64_from_le" => {
            let raw = fixed_bytes::<8>(&a[0], "expected 8 bytes for F64")?;
            let x = f64::from_le_bytes(raw);
            return Ok(V::Lit(Literal::Float(if x.is_nan() {
                f64::NAN
            } else {
                x
            })));
        }
        "Hash.sha256" => hex::encode(Sha256::digest(bytes(&a[0])?)),
        "Hash.sha512" => hex::encode(Sha512::digest(bytes(&a[0])?)),
        "Hash.sha256_bytes" => return array_slice(&Sha256::digest(bytes(&a[0])?)),
        "Hash.sha512_bytes" => return array_slice(&Sha512::digest(bytes(&a[0])?)),
        "Hash.crc32" => return Ok(int(crc32fast::hash(&bytes(&a[0])?) as i64)),
        "Uuid.parse" => parse_uuid(text(&a[0]))?.to_string(),
        "Uuid.bytes" => return array_slice(parse_uuid(text(&a[0]))?.as_bytes()),
        "Uuid.from_bytes" => {
            let raw = fixed_bytes::<16>(&a[0], "expected 16 UUID bytes")?;
            Uuid::from_bytes(raw).to_string()
        }
        "Uuid.v7" => {
            let ms = a[0].integer();
            if !(0..1 << 48).contains(&ms) {
                return Err("expected unsigned 48-bit Unix milliseconds".into());
            }
            let random = fixed_bytes::<10>(&a[1], "expected 10 UUIDv7 random bytes")?;
            Builder::from_unix_timestamp_millis(ms as u64, &random)
                .into_uuid()
                .to_string()
        }
        _ => unreachable!(),
    };
    Ok(string(s))
}
