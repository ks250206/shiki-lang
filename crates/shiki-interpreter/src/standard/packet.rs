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

// JIT links only the pure exact domain. Display passes the encoded field
// directly. Other non-binary operations retain the v1 packet convention.
#[cfg(not(target_family = "wasm"))]
mod jit {
    use super::{abi, field};
    use std::{ptr, slice};

    #[repr(C)]
    struct Buffer {
        data: *mut u8,
        len: usize,
    }

    fn invoke(mut bytes: &[u8], display: bool) -> abi::Output {
        if display {
            return super::exact::run("format", &[b"bigint-le", bytes]);
        }
        if field(&mut bytes)? != b"exact" {
            return None;
        }
        let op = abi::text(field(&mut bytes)?)?;
        let mut args: [&[u8]; 7] = [&[]; 7];
        let mut count = 0;
        while !bytes.is_empty() {
            *args.get_mut(count)? = field(&mut bytes)?;
            count += 1;
        }
        super::exact::run(op, &args[..count])
    }

    // SAFETY: the JIT holds the byte slot live and supplies a fresh descriptor.
    #[unsafe(no_mangle)]
    unsafe extern "C" fn shiki_jit_exact(
        data: *const u8,
        len: usize,
        display: i32,
        out: &mut Buffer,
    ) -> u32 {
        let input = if len == 0 {
            &[]
        } else {
            unsafe { slice::from_raw_parts(data, len) }
        };
        match std::panic::catch_unwind(|| invoke(input, display != 0)) {
            Ok(Some(bytes)) => {
                out.len = bytes.len();
                out.data = Box::into_raw(bytes.into_boxed_slice()).cast();
                0
            }
            Ok(None) => 1,
            Err(payload) => {
                std::mem::forget(payload);
                2
            }
        }
    }

    // SAFETY: a successful call hands one boxed slice to the JIT, which
    // returns that descriptor exactly once. Failure leaves it zeroed.
    #[unsafe(no_mangle)]
    unsafe extern "C" fn shiki_jit_exact_free(out: &mut Buffer) {
        if !out.data.is_null() {
            unsafe {
                drop(Box::from_raw(ptr::slice_from_raw_parts_mut(
                    out.data, out.len,
                )))
            }
        }
    }
}
