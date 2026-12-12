//! Portable byte adapters. Only host.rs can ask the operating system for entropy.
use super::{BYTE_LIMIT, Data, array, bytes, string, text};
use crate::value::Value as V;
use base64::prelude::*;
use sha2::{Digest, Sha256, Sha512};
use shiki_syntax::{Fallible, Span};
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

fn run(name: &str, a: &[V]) -> Data<V> {
    let input = |limit| {
        let s = text(&a[0]);
        if s.len() > limit {
            Err("byte limit exceeded")
        } else {
            Ok(s)
        }
    };
    let s = match name {
        "Bytes.utf8" => return array(input(BYTE_LIMIT)?.as_bytes().to_vec()),
        "Bytes.from_utf8" => String::from_utf8(bytes(&a[0])?).map_err(|_| "invalid UTF-8")?,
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
        "Hash.sha256" => hex::encode(Sha256::digest(bytes(&a[0])?)),
        "Hash.sha512" => hex::encode(Sha512::digest(bytes(&a[0])?)),
        "Uuid.parse" => parse_uuid(text(&a[0]))?.to_string(),
        "Uuid.bytes" => return array(parse_uuid(text(&a[0]))?.as_bytes().to_vec()),
        "Uuid.from_bytes" => Uuid::from_slice(&bytes(&a[0])?)
            .map_err(|_| "expected 16 UUID bytes")?
            .to_string(),
        "Uuid.v7" => {
            let ms = a[0].integer();
            if !(0..1 << 48).contains(&ms) {
                return Err("expected unsigned 48-bit Unix milliseconds".into());
            }
            let random = bytes(&a[1])?
                .try_into()
                .map_err(|_| "expected 10 UUIDv7 random bytes")?;
            Builder::from_unix_timestamp_millis(ms as u64, &random)
                .into_uuid()
                .to_string()
        }
        _ => unreachable!(),
    };
    Ok(string(s))
}
