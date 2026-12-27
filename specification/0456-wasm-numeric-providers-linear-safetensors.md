# ADR 0456 — Wasm numerical providers and Safetensors

2026-12-27 · #828 · #818 (14.8b)

## Decision

Stage 2 emits the following operations directly for `wasm` (WASI Preview 1),
`wasip2` (Preview 2 CLI) and `wasm-gc`. The list is shared by the compiler
table, the Rust science provider manifest and the Wasm-GC computation host.

| Family | Operations |
| --- | --- |
| Dense systems and decompositions | `Linear.solve`, `Linear.least_squares`, `Linear.svd`, `Linear.eig` |
| Structured systems | `Linear.tridiagonal`, `Linear.banded` |
| Sparse assembly and iteration | `Linear.coo`, `Linear.csr`, `Linear.spmv`, `Linear.cg`, `Linear.mean_zero_cg`, `Linear.bicgstab` |
| Grid and time stepping | `Linear.laplacian`, `Linear.evolve` |
| In-memory weights | `Safetensors.load`, `Safetensors.save_cnn`, `Safetensors.load_cnn` |

WASI links the existing Rust science reactor. Wasm-GC sends both direct
calls and the packed `std.science` requests from `std.pde` and `std.sparse`
through `shiki:science`. The `dense.exchange` helper reuses the octet
transport of `dense.formats` with a separate import. Lowering restricts the
GC wire path to listed Linear wrappers. The same check applies to direct
calls and function values before closure conversion. An unlisted operation
fails at build time with `SHK-B001`. The host checks the domain, operation,
granted capability and argument encoding. No new ABI is needed.
Provider v1, Host v2 and Runtime/Slot v4 are unchanged.

The GC host shares the JavaScript linear algebra kernels. Its cell-centred
negative Laplacian supports Dirichlet, Neumann and paired periodic faces.
Explicit diffusion checks the stability bound. Crank–Nicolson reuses the
preconditioner and the previous iterate with one work budget across steps.
GC sparse direct factorization and `Linear.mean_zero_direct` remain outside
the list. CNN training and `Eis.fit` still fail at build time with
`SHK-B001` on all three targets.

## Numerical contract

For the well-conditioned F64 regression cases, both values must be finite
and `abs(actual - expected) <= 1e-10 * (1 + abs(expected))` (absolute and
relative tolerances of 1e-10). Ill-conditioned problems can have larger
forward errors. Solver convergence parameters remain independent.

- Check the known solutions of a square system and a rectangular least
  squares problem. Invalid shapes, singular solves and rank-deficient
  least squares return errors. A zero matrix has zero singular values.
- For compact SVD with `k = min(m, n)`, check row-major `U[m,k]`,
  `s[k]`, `Vt[k,n]`, the spectrum and every entry of `U diag(s) Vt`.
  At the 262,144 × 1 input limit, check the singular value and both
  endpoints of the reconstructed column on the default Node main-thread
  stack. The host copies elements in loops to avoid argument-count limits.
- For general eigendecomposition check real and imaginary parts of the
  spectrum, unit norm and `A v = λ v` componentwise on a conjugate pair.
  Real and imaginary eigenvector arrays each store one vector at a time.
  Requesting values alone omits the vectors. Vector signs, complex phases,
  bases in repeated subspaces and last-bit equality are not contracts.
- Compare each scalar printed by the diffusion, main and Poisson examples
  to the interpreter with the same threshold. Check invalid grids, field
  sizes, solver parameters and unstable explicit steps separately.

## Weight format and boundaries

Validate the entire input before returning any tensor, including unselected
weights. The limits are 16 MiB of input, 2–65,536 bytes of UTF-8 JSON after
the little-endian u64 length, rank at most 16, dimensions at most 65,536
and at most 65,536 elements per tensor. Require unique decoded names,
string metadata, unsigned integer shapes and offsets, contiguous payload
coverage and finite little-endian F32 or F64 values. Corrupt headers,
truncation, gaps, overlaps, extra bytes and out-of-range offsets return
`Err`. `std.safetensors.load_as` also checks the expected dtype and shape.
The `load_transformer` fixture reads six named matrices and checks that
the number of attention heads is compatible with the embedding width.
The raw CNN checkpoint operations round-trip one flat F64 `parameters`
tensor and the `shiki.cnn` metadata string.

The [inference example](../examples/inference/main.shiki) prints
`式言語。` under its file policy on both WASI targets. On GC the original
source requires the unsupported `FileSystem` effect. Supplying the same
bytes in memory preserves the hash check, both weight loads and generation
on all three targets. The separate [model checkpoint test](../tests/native-std/safetensors.shiki)
still encounters `Json.encode` in `std.safetensors.save_cnn` on all three.
Typed model serialization and CNN execution are separate from the raw
checkpoint codec.

## Error contract

All three targets must agree on acceptance or rejection. A well-formed
call with invalid data returns `Err` in the following cases.

- Linear algebra rejects invalid dimensions, malformed CSR or non-finite
  input, singular or rank-deficient solves, invalid iterative solver options,
  non-convergence and work-limit violations. Iterative solvers check the
  matrix and solver options before the right-hand side.
- PDE rejects invalid grids, boundary combinations, field sizes and
  unstable or excessive steps.
- Safetensors rejects invalid headers, duplicate decoded keys, non-string
  metadata, invalid descriptors, unsupported dtypes, invalid shapes or
  payload ranges, non-finite weights and missing tensors. Typed loads also
  reject a mismatch with the requested dtype or shape.

Exact diagnostic text is non-normative. For example, a size beyond the
32-bit WASI descriptor range can fail during decoding there and during a
dimension or offset check on a wider host. Selected diagnostics are still
compared verbatim in the regression fixtures. Unsupported operations are
compile-time failures. Malformed transport packets and denied capabilities
are host errors outside this `Result` contract.

## Verification and integration

The [direct-route suite](../crates/shiki-cli/tests/wasm_compute.rs) runs
the [numeric fixtures](../crates/shiki-cli/tests/fixtures/wasm_compute/linear.shiki),
[PDE](../crates/shiki-cli/tests/fixtures/wasm_compute/pde.shiki) and
[weights](../crates/shiki-cli/tests/fixtures/wasm_compute/safetensors.shiki)
with the external Stage 2 compiler and Core pipeline. Require zero automatic
fallbacks and reject host code generation in the trace. The single Stage 2
capture of `compiler/main.shiki` measured **6,584 Core instances**, delta
**+0** from the [v0.13.0 baseline](0446-v013-final-gate-and-measurements.md)
at `4035eef4` (budget +0 to +10, quiet ceiling 7,000). No Stage 3 build.

Wave 3 integration owns the following shared updates after the branches join.

1. In `docs/src/target-support.mjs`, update the per-target overrides and
   Core classifications for `linalg`, `numpy`, `sparse`, `pde` and
   `safetensors`. Remove the blanket Core exclusions for PDE and weights.
   Identify the GC science capability, iterative subset and partial weight
   support. Retain the file, typed checkpoint, training and EIS restrictions.
   Do not infer standalone JS support from the GC host.
2. Regenerate `tests/wasm-matrix/baseline/` with the integrated compiler.
   Check `tests/wasm-matrix/gaps/provider-linear.shiki` and
   `tests/conformance/std-linalg-dense.shiki` on all three targets.
   Recheck `tests/science-core/svd.shiki` and
   `examples/pde/{diffusion,main,poisson}.shiki` especially on GC.
   Use the residual tests above for numerical acceptance across platforms.
3. Run `examples/inference/main.shiki` from its directory with
   `--policy policy.json` for `wasm` and `wasip2:cli`. Keep the original GC
   file case and the typed CNN checkpoint case as gaps. Coordinate changes
   to `tests/wasm-matrix/required-entries.json` and `tests/conformance/`
   with the integration owner.
