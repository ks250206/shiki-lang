//! Pure provider operations available to the Core VM (ADRs 0385 and 0410).
//! Share Native implementations, including their limits and error messages.
mod abi {
    pub(super) type Output = Option<Vec<u8>>;
    pub(super) fn text(input: &[u8]) -> Option<&str> {
        std::str::from_utf8(input).ok()
    }
}

#[cfg(not(target_family = "wasm"))]
use super::interval_math;
#[cfg(not(target_family = "wasm"))]
#[path = "../../../shiki-providers/src/exact.rs"]
mod exact;
#[path = "../../../shiki-providers/src/formats.rs"]
mod formats;
#[path = "../../../shiki-providers/src/pattern.rs"]
mod pattern;

#[path = "../../../shiki-providers/src/binary.rs"]
mod binary;
#[cfg(not(target_family = "wasm"))]
#[path = "../../../shiki-providers/src/compress.rs"]
mod compress;
#[cfg(not(target_family = "wasm"))]
use crate::{array, bytes, value::Value};
#[cfg(not(target_family = "wasm"))]
#[path = "../../../shiki-providers/src/science/codec.rs"]
mod codec;

// An error packet prefixes the original operands with the failed operation.
const PATTERN_ARGS: usize = 4;

/// The JIT slot runtime adds the status byte itself. Only pure codecs
/// are available here, with the same envelope and limits as Native.
#[cfg(not(target_family = "wasm"))]
pub(crate) fn jit_packet(mut input: &[u8]) -> Option<Vec<u8>> {
    let domain = field(&mut input)?;
    let op = abi::text(field(&mut input)?)?;
    let mut args = Vec::new();
    while !input.is_empty() {
        if args.len() == 7 {
            return None;
        }
        args.push(field(&mut input)?);
    }
    match domain {
        b"binary" => binary::run(op, &args),
        b"pattern" if args.len() <= PATTERN_ARGS => pattern::run(op, &args),
        b"exact" => exact::run(op, &args),
        b"compress" => compress::run(op, &args),
        b"raster" => codec::answer(op, codec::raster_types(op)?, &args, super::raster::call),
        b"science" => {
            let call = match op.split_once('.')?.0 {
                "Digest" => digest,
                "Random" => super::random::call,
                "Linear" => super::discrete::call,
                "Eis" => super::eis::call,
                "Cnn" => super::cnn::call,
                "Safetensors" => super::safetensors::call,
                "SciFormat" => super::sciformat::call,
                _ => return None,
            };
            codec::answer(op, codec::arguments(op)?, &args, call)
        }
        _ => None,
    }
}

/// The packet codec tells octets from an `Array[Int]` by their storage. Every
/// array of a digest holds octets, which the interpreter keeps as words.
#[cfg(not(target_family = "wasm"))]
fn digest(op: &str, args: &[Value], span: shiki_syntax::Span) -> shiki_syntax::Fallible<Value> {
    let result = super::digest::call(op, args, span)?;
    if let Value::Variant(_, fields, _) = &result
        && let [field @ Value::Array(..)] = &fields[..]
        && let Ok(data) = super::bytes(field)
    {
        return Value::wrap("Ok", bytes::dense(data), span);
    }
    Ok(result)
}

fn field<'a>(rest: &mut &'a [u8]) -> Option<&'a [u8]> {
    let (len, tail) = rest.split_first_chunk::<4>()?;
    let (value, tail) = tail.split_at_checked(u32::from_le_bytes(*len) as usize)?;
    *rest = tail;
    Some(value)
}

fn exchange(input: &[u8]) -> Option<Vec<u8>> {
    let mut rest = input;
    // WebFormat.form uses the binary provider for strict Latin-1.
    let run: fn(&str, &[&[u8]]) -> abi::Output;
    let limit;
    match field(&mut rest)? {
        b"unicode" => return Some(super::unicode::packet(input)),
        b"formats" => (run, limit) = (formats::run, 2),
        b"binary" => (run, limit) = (binary::run, 2),
        b"pattern" => (run, limit) = (pattern::run, PATTERN_ARGS),
        _ => return None,
    }
    let op = abi::text(field(&mut rest)?)?;
    let mut args = Vec::new();
    while !rest.is_empty() {
        if args.len() == limit {
            return None;
        }
        args.push(field(&mut rest)?);
    }
    let mut reply = vec![0];
    reply.extend(std::panic::catch_unwind(|| run(op, &args)).ok()??);
    Some(reply)
}

pub(crate) fn packet(input: &[u8]) -> Vec<u8> {
    exchange(input).unwrap_or_else(|| vec![1])
}

#[cfg(all(test, not(target_family = "wasm")))]
#[test]
fn pattern_packets_share_the_vm_payload_without_the_status_byte() {
    let mut input = Vec::new();
    for field in [
        b"pattern".as_slice(),
        b"error",
        b"replace_all",
        b"[",
        b"abc",
        b"x",
    ] {
        input.extend_from_slice(&(field.len() as u32).to_le_bytes());
        input.extend_from_slice(field);
    }
    let reply = packet(&input);
    assert_eq!(reply[0], 0);
    assert!(reply[1..].starts_with(b"invalid or oversized regex"));
    assert_eq!(jit_packet(&input).unwrap(), reply[1..]);
    input.extend_from_slice(&0u32.to_le_bytes());
    assert_eq!(packet(&input), [1]);
    assert_eq!(jit_packet(&input), None);
}

#[test]
fn malformed_or_unknown_packets_fail_closed() {
    for invalid in [
        &b""[..],
        b"\xff\xff\xff\xff",
        b"\x07\0\0\0formats",
        b"\x01\0\0\0x",
    ] {
        assert_eq!(packet(invalid), [1]);
    }
}

#[cfg(not(target_family = "wasm"))]
pub(crate) fn jit_format_bigint(input: &[u8]) -> Option<Vec<u8>> {
    exact::run("format", &[b"bigint-le", input])
}
