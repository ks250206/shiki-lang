// The interpreter files of the same name. The legacy generated crate embeds
// them in the same way.
#[path = "../../../shiki-interpreter/src/standard/common.rs"]
pub(super) mod common;
#[path = "../../../shiki-interpreter/src/standard/digest.rs"]
pub(super) mod digest;
#[path = "../../../shiki-interpreter/src/standard/hdf5.rs"]
pub(super) mod hdf5;
#[path = "../../../shiki-interpreter/src/standard/netcdf.rs"]
pub(super) mod netcdf;
#[path = "../../../shiki-interpreter/src/standard/parquet.rs"]
pub(super) mod parquet;
#[path = "../../../shiki-interpreter/src/standard/random.rs"]
pub(super) mod random;
#[path = "../../../shiki-interpreter/src/standard/sciformat.rs"]
pub(super) mod sciformat;
#[path = "../../../shiki-interpreter/src/standard/tiff.rs"]
pub(super) mod tiff;
use common::{BYTE_LIMIT, Data, array, array_slice, bytes, int, result, string, text};
