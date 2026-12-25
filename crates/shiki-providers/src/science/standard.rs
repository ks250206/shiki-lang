// The interpreter files of the same name. The legacy generated crate embeds
// them in the same way.
#[cfg(any(feature = "calendar", target_family = "wasm", test))]
#[path = "../../../shiki-interpreter/src/standard/calendar.rs"]
pub(super) mod calendar;
#[path = "../../../shiki-interpreter/src/standard/cnn.rs"]
pub(super) mod cnn;
#[path = "../../../shiki-interpreter/src/standard/common.rs"]
pub(super) mod common;
#[path = "../../../shiki-interpreter/src/standard/digest.rs"]
pub(super) mod digest;
#[path = "../../../shiki-interpreter/src/standard/discrete.rs"]
pub(super) mod discrete;
#[path = "../../../shiki-interpreter/src/standard/eis.rs"]
pub(super) mod eis;
#[path = "../../../shiki-interpreter/src/standard/evolution.rs"]
mod evolution;
#[path = "../../../shiki-interpreter/src/standard/hdf5.rs"]
pub(super) mod hdf5;
#[path = "../../../shiki-interpreter/src/standard/netcdf.rs"]
pub(super) mod netcdf;
#[path = "../../../shiki-interpreter/src/standard/onnx.rs"]
mod onnx;
#[path = "../../../shiki-interpreter/src/standard/parquet.rs"]
pub(super) mod parquet;
#[path = "../../../shiki-interpreter/src/standard/random.rs"]
pub(super) mod random;
#[cfg(any(feature = "raster", target_family = "wasm", test))]
#[path = "../../../shiki-interpreter/src/standard/raster.rs"]
pub(super) mod raster;
#[path = "../../../shiki-interpreter/src/standard/safetensors.rs"]
pub(super) mod safetensors;
#[path = "../../../shiki-interpreter/src/standard/sciformat.rs"]
pub(super) mod sciformat;
#[path = "../../../shiki-interpreter/src/standard/sparse.rs"]
mod sparse;
#[path = "../../../shiki-interpreter/src/standard/tiff.rs"]
pub(super) mod tiff;
/// The other computing builtins, which only the Wasm targets call (#643).
/// Native archives keep one provider per domain (ADR 0313).
macro_rules! wasm_only {
    ($($path:literal $name:ident)*) => {$(
        #[cfg(any(target_family = "wasm", test))]
        #[path = $path]
        pub(super) mod $name;
    )*};
}
wasm_only! {
    "../../../shiki-interpreter/src/standard/binary.rs" binary
    "../../../shiki-interpreter/src/standard/compress.rs" compress
    "../../../shiki-interpreter/src/standard/crypto_portable.rs" crypto
    "../../../shiki-interpreter/src/standard/exact.rs" exact
    "../../../shiki-interpreter/src/standard/pattern.rs" pattern
}
#[cfg(any(target_family = "wasm", test))]
use crate::interval_math;
#[cfg(any(target_family = "wasm", test))]
use common::fixed_bytes;
use common::{BYTE_LIMIT, Data, array, array_slice, bytes, int, result, string, text};
const PLAYGROUND: bool = false;
