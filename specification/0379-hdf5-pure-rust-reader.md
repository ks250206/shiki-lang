# ADR 0379 — Read HDF5 in pure Rust, without Python

- **Status:** Accepted
- **Date:** 2026-12-24
- **Tracks:** [#688](https://github.com/ks250206/shiki-lang/issues/688) (Epic [#682](https://github.com/ks250206/shiki-lang/issues/682))
- **Related:** [ADR 0054](0054-timeseries.md), [ADR 0100](0100-scientific-and-binary-formats.md), [ADR 0221](0221-larger-standard-library-limits.md), [ADR 0313](0313-prebuilt-stdlib-provider-archives.md)

## Decision

`std.hdf5` reads HDF5 files with a parser of our own. It lists groups,
datasets, links and attributes, and reads one numeric or text dataset at a
time. The parser is
[standard/hdf5.rs](../crates/shiki-interpreter/src/standard/hdf5.rs). As with
the other formats of ADR 0100, the interpreter and the `science` compute
provider compile the same file, so that values, limits and messages agree. It
uses the Rust standard library and the `flate2` crate that the provider
already contains. `Cargo.lock`, Runtime ABI 3, Slot ABI 3 and Provider ABI 1
do not change.

`Bridge`, `read` and `write` of ADR 0054 stay as they are. They remain the way
to write a signal, and a later ADR sets the end of the transition.

## Pure Rust or libhdf5

| | Own reader | Link libhdf5 |
| --- | --- | --- |
| Size | About 2,000 lines, no new crate | Several MB of C code, a build with CMake, and a binding crate |
| License | That of Shiki | BSD-style HDF5 license, with its notice in every distribution |
| Targets | Interpreter, Native and WASI from one source | A C library for each target. WASI needs a port |
| Damaged files | Checked reads and a fixed budget per call | A history of memory errors on crafted files, inside our process |
| Thread safety | No shared state | One global lock |
| Coverage | The table below | Everything, including writing, plugins and parallel I/O |

The existing pure Rust crates would be a new dependency, which this change
excludes. Reading covers the use of the issue: trajectories and measurements
that other programs wrote. If Phase 2 needs more than simple files, the
comparison should be repeated for writing, where the work of keeping a file
valid is much larger.

## API

| Function | Result |
| --- | --- |
| `inspect(data)`, `inspect_file(file)` | `File` with `groups`, `datasets`, `links` and all attributes, without values of datasets |
| `decode(data, path)`, `read_dataset(file, path)` | `Dataset` with `kind`, `shape`, `attributes` and the values |

`inspect` and `decode` are pure functions of bytes. The other two declare the
`FileSystem` effect and follow the file policy. As in `std.netcdf`, `values`
is an `Array[F64]` in row-major order, and `at` and `to_ndarray` read it. An
F64 cannot hold every 64-bit integer, so an integer dataset also has the exact
`integers`. Text is in `texts`.

A path names hard links from the root group. Groups, datasets and attributes
are sorted by name, whatever order the file stores.

## Supported

| Part | Read | Not read |
| --- | --- | --- |
| Superblock | Versions 0 to 3, 2, 4 and 8-byte offsets, a user block | Split, family and multi-file drivers |
| Object headers | Versions 1 and 2 with continuations, checksums | Messages shared through the SOHM table |
| Groups | Symbol tables (B-tree version 1, local heap), link messages, dense links (fractal heap, B-tree version 2) | Heaps with filters |
| Links | Hard links | Soft and external links are listed with their target. User-defined links are listed without their data, which only their own library can interpret |
| Data layout | Versions 1 to 5: compact, contiguous, chunked | Virtual datasets, external data files |
| Chunk index | B-tree versions 1 and 2, single chunk, implicit, fixed array, extensible array | |
| Filters | deflate (gzip), shuffle, fletcher32 | szip, nbit, scaleoffset, lzf, Blosc, Zstandard, LZ4 and other plugins |
| Numbers | Signed and unsigned integers of 8, 16, 32 and 64 bits, IEEE binary16, 32 and 64, both byte orders, enumerations as their integers | Other widths and precisions, bfloat16, x87 extended, VAX |
| Text | Fixed length with each padding, variable length, UTF-8 | Bytes that are not UTF-8 |
| Other types | Committed datatypes of the types above | Compound, array, opaque, bit field, reference, complex, time, variable-length sequence |
| Attributes | Compact and dense, of the types above, also huge heap objects | |
| Dataspace | Scalar, null and simple, up to 32 dimensions, unlimited dimensions | |

A chunk that was never written has the fill value of the dataset. A null
dataspace has the shape `[0]`.

An object that is valid but not supported does not hide the rest of the file.
`inspect` lists it, with the reason in `unsupported`, and `decode` returns the
same reason as `Err`. An unknown filter makes the whole dataset unsupported,
even if the file marks the filter as optional and every chunk skipped it. This
is stricter than libhdf5, but the answer then depends on the header alone. A
`uint64` above 2^63 − 1 does not fit `Int`, so the dataset is an `Err` and
never a rounded value.

## Damaged and hostile files

Addresses, counts and sizes come from the file, and none is trusted.

- Every read is bounds checked against the end of file address. Dimensions,
  chunk indexes and the sizes of index pages are 64-bit values with checked
  arithmetic on every target, so a 32-bit target lists the same shapes and
  does not wrap.
- Metadata checksums (lookup3) and fletcher32 checksums are compared.
- The input is at most 16 MiB (ADR 0221). One dataset has at most 1,048,576
  elements and 8 MiB. The attributes together have the same allowance. These
  are the limits of ADR 0100, with its smaller values on Wasm.
- Metadata visited in one call is limited to 64 MiB, counting repeated visits,
  and chunk bytes before and after decompression to 32 MiB. A cyclic header
  therefore ends in `Err`.
- A B-tree may use each node once, and its chunks must be in order. Otherwise
  a repeated node would hide the chunks of another one, which would read as
  the fill value. Levels of a version 1 B-tree fall by exactly one. A version
  2 B-tree has at most 64 levels and must hold the number of records in its
  header. A group cannot have two links with one name.
- Text with a length must name an object of a global heap. An undefined
  address or an index above 16 bits is an `Err`.
- A path has at most 64 parts, a listing has at most 16,384 objects, and an
  object header 65,536 messages. A group that links back to a parent is an
  `Err` that names the path.
- The element count is checked before anything is allocated. A chunk must
  decompress to exactly its declared size, and decompression stops there. Only
  the 4 bytes of each fletcher32 checksum inside the compressed data come on
  top, so a chunk of 8 MiB may have one.

## Other targets

WASI uses the same code. `wasip2` reads files under the policy. `wasm` runs
`inspect` and `decode` on bytes in memory. The file operations of
[ADR 0358](0358-wasi-host-operations.md) also exist on `wasm`, but its
direct output does not have the `SciFormat` codecs yet, and the bundled
runtime has no files. One program can therefore not use both there. WasmGC and
JavaScript have no `SciFormat` operations and refuse the program with
`SHK-B001`, as for NetCDF.

## Phase 2 and later

- Writing datasets, groups and attributes.
- Appending along an unlimited dimension.
- Reading a part of a dataset, which files above the limits need.
- Following soft links, and other filters when a real file needs one.

Parallel HDF5 and virtual datasets are outside the scope of the issue.

## Verification

[hdf5_fixtures.py](../scripts/hdf5_fixtures.py) wrote the files under
`crates/shiki-interpreter/tests/fixtures/hdf5` with h5py 3.16.0 and HDF5
2.0.0. They cover the oldest and the newest file format, every chunk index
with and without filters, paged indexes, dense and huge heap objects, all
number types, a user block, a chunk at the size limit and a path at the depth
limit. `expected.json` is what h5py reads back. No
test runs Python.

- [The reader test](../crates/shiki-providers/tests/hdf5.rs) compares every
  value, bit for bit, and every attribute with `expected.json`. It also
  checks the messages for unsupported and malformed files, and reads copies
  damaged at thousands of positions. The same tests pass on `wasm32-wasip1`,
  where addresses have 32 bits.
- [The Native test](../crates/shiki-cli/tests/selfhost_hdf5.rs) builds one
  program with Stage 2 Native Core and compares its output with the
  interpreter, on the fixtures and on about a hundred damaged copies.

Two checks were run once while writing the reader. With checksum comparison
turned off, 26,220 randomly changed files gave no panic, and none took longer
than 0.17 s in a debug build. In the 51 HDF5 files of the PyTables 3.11.1 and
h5py 3.16.0 packages, all 104 datasets that both read had equal values. Those
include files of HDF5 1.3 to 1.6 with layout versions 1 and 2.
