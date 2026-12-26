//! Pure provider operations available to the Core VM (ADRs 0385 and 0410).
//! Share the Native format implementation, including its limits and YAML hints.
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

#[cfg(not(target_family = "wasm"))]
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
        b"exact" => exact::run(op, &args),
        b"compress" => compress::run(op, &args),
        b"raster" => codec::answer(op, codec::raster_types(op)?, &args, super::raster::call),
        b"science" => {
            let call = match op.split_once('.')?.0 {
                "Digest" => super::digest::call,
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

fn field<'a>(rest: &mut &'a [u8]) -> Option<&'a [u8]> {
    let (len, tail) = rest.split_first_chunk::<4>()?;
    let (value, tail) = tail.split_at_checked(u32::from_le_bytes(*len) as usize)?;
    *rest = tail;
    Some(value)
}

fn exchange(input: &[u8]) -> Option<Vec<u8>> {
    let mut rest = input;
    match field(&mut rest)? {
        b"unicode" => Some(super::unicode::packet(input)),
        b"formats" => {
            let op = abi::text(field(&mut rest)?)?;
            let mut args = Vec::new();
            while !rest.is_empty() {
                if args.len() == 2 {
                    return None;
                }
                args.push(field(&mut rest)?);
            }
            let mut reply = vec![0];
            reply.extend(std::panic::catch_unwind(|| formats::run(op, &args)).ok()??);
            Some(reply)
        }
        _ => None,
    }
}

pub(crate) fn packet(input: &[u8]) -> Vec<u8> {
    exchange(input).unwrap_or_else(|| vec![1])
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
