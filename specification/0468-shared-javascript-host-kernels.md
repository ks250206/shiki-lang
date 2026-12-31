# ADR 0468 — Shared JavaScript kernels for formats, HDF5 and sparse solvers

2026-12-30 · #1077 · #1082 · #1083 · #1084

## Context

The JavaScript target refused zstd, `std.pde`, `std.zarr`, `std.netcdf`,
`std.tiff`, `std.safetensors` and `std.image`, although the host modules of
`wasm-gc` implement them in plain JavaScript. Both targets refused `std.hdf5`
and the sparse direct solvers.

## Decision

### One implementation for both targets

`backend/wasmgc/{zstd,science,safetensors,raster,hdf5}.mjs` and
`backend/javascript/{linalg,sparse}.mjs` serve `js` and `wasm-gc`. The modules
under `wasmgc/` take and return plain arrays, byte arrays and numbers. On `js`,
`shared.mjs` converts the arguments, and converts the reply by its type in
`COMPUTE_TABLE` of `compute.mjs`, because a plain number can stand for an `Int`
there.

`lower.rs` appends a module only to a program that calls it. It records the
runtime functions while it emits their calls, because the finished output can
hold the same text in a string of the program. All appended files
share one scope with the runtime. `json.mjs` and `serde.mjs` both define
`JsonValueError`, so the JSON reader stays inside a function with
`safetensors.mjs`.

The five pixel operations of `std.image` (`rgb`, `crop`, `resize`, `gray`,
`convolve`) have no host operation on `wasm-gc`, where Stage 2 generates them.
`pixels.mjs` implements them for `js`.

### New operations on Wasm-GC

`compiler/compute_std.shiki`, the science provider manifest and `compute.mjs`
list `SciFormat.hdf5_inspect`, `SciFormat.hdf5_decode`,
`Linear.sparse_ordering`, `Linear.sparse_cholesky`,
`Linear.sparse_cholesky_solve`, `Linear.sparse_lu`, `Linear.sparse_lu_solve`
and `Linear.mean_zero_direct`. They go through `shiki:science`. No ABI changes.
The Wasm-GC emitter of Stage 0 has no compute built-ins and still refuses all
of them.

The manifest `builtins.txt` stays one table. A single-domain WASI provider
(ADR 0414) refuses `Digest`, `Linear`, `Random`, `Safetensors` and `SciFormat`,
so it leaves their rows out at compile time. Otherwise the new rows would grow
every program that embeds, for example, the `exact` provider.

### Core JS of Stage 2 (v0.14.3, #1152)

Stage 2 compiles `std.numpy`, `std.linalg`, `std.sparse` and `std.pde` for `js`
with the provider form of wasm-gc, so `Linear.*` becomes a packet of
`std.science`. The runtime answers it with the packet handler and the kernels
of wasm-gc. Only a program with such a call carries them, and only one with a
direct sparse solver carries `sparse.mjs`. Any other function
of `std.science` stays `SHK-B001` there, and `--pipeline auto` still hands the
program to the older backend unless it needs Stage 2.

### Limits

The HDF5 reader has the limits of `standard/hdf5.rs`: 16 MiB of input, 8 MiB of
decoded data, 1,048,576 elements, and its bounds on objects, nesting, metadata
and B-tree nodes. File addresses and dimensions are unsigned 64-bit values.
They are numbers while exact, and `BigInt` above 2^53, so overflow gives the
same error as in Rust. The sparse solvers have the size, fill-in and work
limits of `standard/sparse.rs`.

### Error messages

A message shows a name as `{:?}` of Rust does. `science.mjs` holds the table of
the escaped characters, because Node has its own version of Unicode, and
`SHIKI_BLESS=1` writes it again after a toolchain update. A Safetensors header
is read in the order of its names, and its sizes have 64 bits, as on a native
host. WASI has 32-bit sizes and refuses a larger one as an invalid descriptor.

## Consequences

Values and error messages are those of the interpreter, and the tests compare
them byte for byte. `Cnn.*` and `Eis.*` are still `SHK-B001` on `js`.
