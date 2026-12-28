// The interpreter files of the same name. The legacy generated crate embeds
// them in the same way.
/// The other computing builtins, which only the Wasm targets call (#643).
/// Native archives keep one provider per domain (ADR 0313).
#[cfg(any(
    all(feature = "wasm-binary", target_family = "wasm"),
    all(feature = "binary", feature = "crypto", test)
))]
#[path = "../../../shiki-interpreter/src/standard/binary.rs"]
pub(super) mod binary;
#[cfg(all(
    feature = "calendar",
    any(feature = "science", target_family = "wasm", test)
))]
#[path = "../../../shiki-interpreter/src/standard/calendar.rs"]
pub(super) mod calendar;
#[cfg(feature = "science")]
#[path = "../../../shiki-interpreter/src/standard/cnn.rs"]
pub(super) mod cnn;
#[path = "../../../shiki-interpreter/src/standard/common.rs"]
pub(super) mod common;
#[cfg(all(feature = "compress", any(target_family = "wasm", test)))]
#[path = "../../../shiki-interpreter/src/standard/compress.rs"]
pub(super) mod compress;
#[cfg(all(feature = "crypto", any(target_family = "wasm", test)))]
#[path = "../../../shiki-interpreter/src/standard/crypto_portable.rs"]
pub(super) mod crypto;
#[cfg(feature = "science")]
#[path = "../../../shiki-interpreter/src/standard/digest.rs"]
pub(super) mod digest;
#[cfg(feature = "science")]
#[path = "../../../shiki-interpreter/src/standard/discrete.rs"]
pub(super) mod discrete;
#[cfg(feature = "science")]
#[path = "../../../shiki-interpreter/src/standard/eis.rs"]
pub(super) mod eis;
#[cfg(feature = "science")]
#[path = "../../../shiki-interpreter/src/standard/evolution.rs"]
mod evolution;
#[cfg(all(feature = "exact", any(target_family = "wasm", test)))]
#[path = "../../../shiki-interpreter/src/standard/exact.rs"]
pub(super) mod exact;
#[cfg(feature = "science")]
#[path = "../../../shiki-interpreter/src/standard/hdf5.rs"]
pub(super) mod hdf5;
#[cfg(feature = "science")]
#[path = "../../../shiki-interpreter/src/standard/netcdf.rs"]
pub(super) mod netcdf;
#[cfg(feature = "science")]
#[path = "../../../shiki-interpreter/src/standard/onnx.rs"]
mod onnx;
#[cfg(feature = "science")]
#[path = "../../../shiki-interpreter/src/standard/parquet.rs"]
pub(super) mod parquet;
#[cfg(all(feature = "pattern", any(target_family = "wasm", test)))]
#[path = "../../../shiki-interpreter/src/standard/pattern.rs"]
pub(super) mod pattern;
#[cfg(feature = "science")]
#[path = "../../../shiki-interpreter/src/standard/random.rs"]
pub(super) mod random;
#[cfg(all(
    feature = "raster",
    any(feature = "science", target_family = "wasm", test)
))]
#[path = "../../../shiki-interpreter/src/standard/raster.rs"]
pub(super) mod raster;
#[cfg(feature = "science")]
#[path = "../../../shiki-interpreter/src/standard/safetensors.rs"]
pub(super) mod safetensors;
#[cfg(feature = "science")]
#[path = "../../../shiki-interpreter/src/standard/sciformat.rs"]
pub(super) mod sciformat;
#[cfg(feature = "science")]
#[path = "../../../shiki-interpreter/src/standard/sparse.rs"]
mod sparse;
#[cfg(feature = "science")]
#[path = "../../../shiki-interpreter/src/standard/tiff.rs"]
pub(super) mod tiff;
#[cfg(all(feature = "exact", any(target_family = "wasm", test)))]
use crate::interval_math;
#[cfg(any(
    all(feature = "wasm-binary", target_family = "wasm"),
    all(feature = "binary", feature = "crypto", test)
))]
use common::fixed_bytes;
#[allow(unused_imports)]
use common::{BYTE_LIMIT, Data, array, array_slice, bytes, int, result, string, text};
const PLAYGROUND: bool = false;

/// Minimal `Hash.sha256*`/`Hash.sha512*` dispatch for the standalone `crypto`
/// WASI reactor so `std.hash` SHA-2 programs do not need `encoding_rs`/`binary`.
#[cfg(all(
    feature = "crypto",
    any(
        all(target_family = "wasm", not(feature = "wasm-binary")),
        all(test, not(feature = "binary"))
    )
))]
pub(super) fn hash_call(
    name: &str,
    args: &[crate::value::Value],
    span: shiki_syntax::Span,
) -> shiki_syntax::Fallible<crate::value::Value> {
    use sha2::{Digest, Sha256, Sha512};
    fn hex_lower(digest: &[u8]) -> String {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let mut out = String::with_capacity(digest.len() * 2);
        for &b in digest {
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0x0f) as usize] as char);
        }
        out
    }
    let out = match name {
        "Hash.sha256" => bytes(&args[0]).map(|b| string(hex_lower(&Sha256::digest(b)))),
        "Hash.sha512" => bytes(&args[0]).map(|b| string(hex_lower(&Sha512::digest(b)))),
        "Hash.sha256_bytes" => bytes(&args[0]).and_then(|b| array_slice(&Sha256::digest(b))),
        "Hash.sha512_bytes" => bytes(&args[0]).and_then(|b| array_slice(&Sha512::digest(b))),
        _ => Err("unsupported hash operation".into()),
    };
    result(out, span)
}
