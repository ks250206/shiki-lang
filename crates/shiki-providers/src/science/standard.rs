// The interpreter files of the same name. The legacy generated crate embeds
// them in the same way.
#[cfg(feature = "calendar")]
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
#[path = "../../../shiki-interpreter/src/standard/netcdf.rs"]
pub(super) mod netcdf;
#[path = "../../../shiki-interpreter/src/standard/onnx.rs"]
mod onnx;
#[path = "../../../shiki-interpreter/src/standard/parquet.rs"]
pub(super) mod parquet;
#[path = "../../../shiki-interpreter/src/standard/random.rs"]
pub(super) mod random;
#[cfg(feature = "raster")]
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
use common::{BYTE_LIMIT, Data, array, array_slice, bytes, int, result, string, text};
