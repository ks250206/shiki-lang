# Shiki（式）

**English** · [日本語](README.ja.md)

**Express. Compose. Compute. Prove.**

Shiki is an experimental, statically typed, expression-oriented programming language for science, engineering, and verified computing—compiling from one codebase to **Native AOT**, **WASI 0.1/0.2**, **WasmGC**, and **JavaScript / TypeScript**.

[Official Guide](https://ks250206.github.io/shiki-lang/) · [Playground](https://ks250206.github.io/shiki-lang/playground/) · [Standard Library](https://ks250206.github.io/shiki-lang/reference/std/) · [Specification (JA)](SPECIFICATION.md) · [GitHub Releases](https://github.com/ks250206/shiki-lang/releases)

## Highlights

- **Type & Effect Safety** — algebraic data types, traits, immutable-by-default values, explicit effects, and `@no_alloc` verification.
- **Built-in Verification** — runtime contracts, refinement types, Z3-backed `shiki prove`, and a standalone proof kernel (`shiki kernel`).
- **Science & AI Ready** — SI units, tensors, reverse-mode autodiff, numerical solvers, `std.learn`, plotting, and optional WebGPU acceleration.
- **Portable Targets** — self-hosted Stage 2 compiler targeting Native AOT (Cranelift + C99 Runtime ABI v4), WASI, WasmGC, and JS/TS.

## Install

[Download **0.15.3** and verify checksums & provenance](https://ks250206.github.io/shiki-lang/guide/rc/) for Linux (`x86_64` / `arm64`, glibc 2.39+), macOS (Apple Silicon), or Windows (`x64`). No Rust toolchain is required for the prebuilt Stage 2 CLI (Native linking needs a C toolchain; WASI needs Wasmtime 51+; JS/WasmGC need Node.js 24.2+).

~~~sh
# Linux (x86-64 / arm64) / macOS (Apple Silicon)
curl -fsSL https://raw.githubusercontent.com/ks250206/shiki-lang/main/install.sh | sh

# Homebrew (once ks250206/homebrew-tap is published)
brew install ks250206/tap/shiki
~~~

~~~powershell
# Windows (x64, PowerShell)
irm https://raw.githubusercontent.com/ks250206/shiki-lang/main/install.ps1 | iex
~~~

GitHub Actions:

~~~yaml
- uses: ks250206/shiki-lang/.github/actions/setup-shiki@v0.15.3
  with:
    version: v0.15.3
    verify-attestation: 'true'
~~~

### Build from Source

**Prerequisites:** Rust stable (`rustup target add wasm32-wasip1` and `rustup component add rust-docs` for full packaging), Python 3.11+, and a C toolchain (`cc` on Linux/macOS; MSVC and `clang` on Windows).

**Full Stage 2 embedded CLI (release-equivalent, with WASI/Native providers and GPU):**

~~~sh
# Linux / macOS
git clone https://github.com/ks250206/shiki-lang.git
cd shiki-lang
rustup target add wasm32-wasip1
rustup component add rust-docs
ulimit -s 65536 || true
HOST=$(rustc -vV | sed -n 's/^host: //p')
python3 scripts/candidate.py --target "$HOST"
./target/release/shiki --version --verbose
~~~

~~~powershell
# Windows (PowerShell)
git clone https://github.com/ks250206/shiki-lang.git
cd shiki-lang
rustup target add wasm32-wasip1
rustup component add rust-docs
$hostTriple = (rustc -vV | Select-String '^host: ').ToString().Split(' ')[1]
python scripts/candidate.py --target $hostTriple
.\target\release\shiki.exe --version --verbose
~~~

`scripts/candidate.py` also writes the packaged release ZIP (including `lib/shiki/`, license notices, and checksums) to `target/candidate/shiki-<version>-<host>.zip`.

**Quick development CLI (Stage 0, without WASI packaging):**

~~~sh
cargo build --release --locked -p shiki-cli --bin shiki
~~~

Pass `--features gpu` for GPU acceleration in the Stage 0 dev build (`--webgpu` requires a Stage 2 CLI), or `--features http3,webrtc` for optional networking features.

**Stage 2 == Stage 3 fixed-point bootstrap verification (requires Node.js 24.2+ for WasmGC conformance):**

~~~sh
ulimit -s 65536 || true
python3 scripts/selfhost_bootstrap.py --release --keep-stage2 target/stage2 --keep-stage2-standalone target/stage2-standalone && \
  SHIKI_STAGE2_DIR="$PWD/target/stage2" cargo build --release --locked -p shiki-cli --bin shiki
~~~

## Quick Start

~~~shiki
fn main() effects { Console } {
  println("Hello, Shiki!")
}
~~~

~~~sh
shiki doctor
shiki run hello.shiki
shiki build hello.shiki --target native -o hello
shiki test hello.shiki
~~~

## Documentation

- [Getting Started & Toolchain](https://ks250206.github.io/shiki-lang/guide/tools/) — CLI, LSP, VS Code extension, and package workflow
- [Building & Targets](https://ks250206.github.io/shiki-lang/guide/build/) — Native AOT, WASI, WasmGC, JS/TS, and GPU
- [Verification Guide](https://ks250206.github.io/shiki-lang/guide/proof/) — contracts, `shiki prove`, and `shiki kernel`
- [Science & AI](https://ks250206.github.io/shiki-lang/guide/science/) — units, tensors, autodiff, plotting, and ML
- [Compatibility & Roadmap](https://ks250206.github.io/shiki-lang/reference/compatibility/) · [Target Support](https://ks250206.github.io/shiki-lang/reference/targets/) · [Security](SECURITY.md)

## Status

See the [feature status page](https://ks250206.github.io/shiki-lang/reference/status/) or run `shiki doctor --format json`.

<details>
<summary>Detailed feature support matrix</summary>

<!-- capabilities:start -->
| Feature | Status | Scope | Evidence or remaining work |
| --- | --- | --- | --- |
| [Frontend](crates/shiki-syntax/tests/parser.rs) | `supported` | Lossless UTF-8 CST, Unicode names, byte spans and diagnostic recovery | Preserve source and spans across multiple errors |
| [Types](crates/shiki-interpreter/tests/precision.rs) | `supported` | Local inference, Int (I64), signed and unsigned widths from 8 to 128 bits, F16, BF16, F32 and F64 | Check integer limits, rounding and explicit conversions |
| [Edition 2026](scripts/edition_review.py) | `supported` | Core grammar, prelude signatures, CLI and ABI 4 compatibility, lock and artifact migration from v0.9 and v1.0 dev | Independent AI reviewer ran 122 Linux and WASI compatibility cases |
| [Text and checked arithmetic](scripts/conformance.py) | `supported` | Unicode search and padding, string and numeric formatting, checked Int math, finite F64 conversion, trigonometric functions and powers | Check Unicode and overflow results against independent values |
| [Expressions](crates/shiki-interpreter/tests/semantics.rs) | `supported` | Blocks, if let, while let, for, loop with break values, assignment, return, pipes, recursion and Option/Result combinators | Check evaluation order, early exits and traps |
| [Data](crates/shiki-interpreter/tests/semantics.rs) | `supported` | Structs with default field values, field assignment, update and omitted-field (..) syntax, positional enums, guarded and nested match, Option, Result, ? | Exercise nested matches, reject missing cases and keep aliases unchanged by field writes |
| [Runtime](crates/shiki-interpreter/src/graph.rs) | `supported` | Immutable sharing, checked arithmetic, declared effects and scoped cyclic graphs | Observe node and payload reclamation with weak pointers and stress a 65,536-node ring |
| [Value updates](crates/shiki-interpreter/tests/uniqueness.rs) | `supported` | Inferred last-use moves update uniquely owned arrays, maps, sets, queues and structs in place on every target; build --explain reports each copy and its reason | Keep aliases, closures, loops and task arguments unchanged, apply 100,000 updates through calls and fields in linear time and name each copy reason |
| [Typestate](crates/shiki-interpreter/tests/affine.rs) | `supported` | Nominal types and branch-aware moves through affine generic structs, enums and built-in sum types | Reject duplicate moves through nested containers |
| [Contracts](crates/shiki-interpreter/tests/generics.rs) | `supported` | Runtime assertions, requires, ensures, loop invariants, decreases, refinements and checked generic records | Check specialized constructors and reject invariant bypasses |
| [Allocation-free functions](crates/shiki-interpreter/tests/no_alloc.rs) | `supported` | @no_alloc functions, methods and trait methods, checked transitively through inferred callees, bounds and trait objects with located reasons on every command | Run allocation-free kernels and reject strings, arrays, closures, variants, dyn dispatch and allocating callees with their spans |
| [Verification](crates/shiki-cli/tests/proof.rs) | `supported` | Z3 verifies contracts, mutual recursion, bounds, algebraic data, structural induction and lemmas over recursive enums, code that builds, updates and permutes arrays, strings, maps, sets, fixed-width and bitwise integers and records with invariants, with conservative interval reasoning for IEEE 754 quotients | Check guarded matches and recursion, structural induction, counterexamples, Unicode string lengths, map lengths, shift and overflow traps, try_from invariants, unsupported types and timeouts |
| [Tooling](crates/shiki-cli/tests/tooling.rs) | `supported` | CLI, typed arguments and completions, streaming stdin, exit codes, JSON diagnostics, fmt, REPL, LSP and VS Code | Report independent diagnostics while retaining fail-fast defaults |
| [Generics](crates/shiki-interpreter/tests/generics.rs) | `supported` | Inferred and explicit arguments on direct calls, pure function types and immutable closures | Check arity, scope, indexing and pipeline calls |
| [Array](crates/shiki-interpreter/tests/semantics.rs) | `supported` | Packed Int/F64 arrays, struct-of-arrays Soa[T] columns and copy-on-write updates, search, deduplication, windows, chunks, stable key or comparator sorting, elementwise operators with scalar broadcast and fixed-size Vector[T, N] and Matrix[T, M, N] | Preserve snapshots and reject invalid indexing |
| [Iterator](crates/shiki-interpreter/tests/iterators.rs) | `supported` | Lazy zip, chain, flat_map, rev and step_by, short-circuit search, numeric reductions, extrema by key, fold and try_fold | Check short circuits, empty inputs and callback types |
| [Modules](crates/shiki-interpreter/tests/packages.rs) | `supported` | Local dotted imports and aliases, pub declarations, fields and methods | Check imports and reject visibility violations |
| [Traits](crates/shiki-interpreter/tests/generics.rs) | `supported` | Struct and enum methods, generic impls and multiple trait bounds per parameter | Enforce all bounds and diagnose ambiguous methods |
| [Trait objects](crates/shiki-interpreter/tests/dyn_trait.rs) | `supported` | dyn Trait with optional Send and Sync in arrays, fields, arguments and returns, object-safety checks and dispatch on every target | Check coercion sites and object safety, reject affine values and equality, and compare dispatch on four targets |
| [Standard traits](crates/shiki-interpreter/tests/standard_traits.rs) | `supported` | Eq, Hash, Ord, Display, Default, From/TryFrom, Parse, Iterator, operator and Error traits with @derive, trait default methods, user Map/Set keys and sorting on every target | Check derives, operators with Rhs and Output, conversions, parsing, custom iterators, diagnostics and std implementations, and compare a conformance fixture on four targets |
| [Playground](docs/scripts/runner.test.mjs) | `supported` | Browser formatting, checking, running and cooperative async tasks on the browser event loop | Run browser examples and check diagnostics |
| [Map and Set](crates/shiki-interpreter/tests/semantics.rs) | `supported` | Ordered key ranges and extrema, sorted maps and sets, persistent binary heaps and double-ended queues with iterator conversions | Check key uniqueness, snapshots and invalid keys |
| [Packages](crates/shiki-cli/tests/distribution.rs) | `supported` | Local and directory packages, explicit Ed25519-verified imports from HTTPS, SemVer, offline locks and SBOM | Check origin, publisher key, contents, immutable versions and offline reuse |
| [Profiling](crates/shiki-cli/tests/distribution.rs) | `supported` | Interpreter timing, calls, successful Rust heap allocations and bytes requested by phase and function | Compare allocation traffic across workloads and check failed runs |
| [User-defined generic data types](crates/shiki-interpreter/tests/generics.rs) | `supported` | Parameterized structs, enums, uniform generic impls, tuples, projections and pattern bindings | Test generic receivers and reject mismatched specializations |
| [Backends](crates/shiki-cli/tests/backends.rs) | `supported` | Native host, WASI Preview 1 modules and WASI 0.2 command components (--target wasip2), ABI 4 and SHA-256 records | Compare pure modules on interpreter, native and Wasm |
| [Data exchange](crates/shiki-interpreter/tests/codecs.rs) | `supported` | Unified @serde attributes across JSON, TOML, YAML and CSV (renames, defaults, skip, flatten, custom codecs, enum tagging, Quantity units), CSV dialects and file streaming (`std.csv`), and JSON wire overrides | Round-trip valid data across JSON/TOML/YAML/CSV, reject malformed input and compare records across targets |
| [Science](crates/shiki-interpreter/tests/precision.rs) | `supported` | SI and derived units, scale and temperature conversion, physical constants, complex numbers and shape-checked CPU tensors | Check both 16-bit formats at finite values and rounding boundaries |
| [Automatic differentiation](crates/shiki-interpreter/tests/autodiff.rs) | `supported` | Reverse gradients, nested second derivatives and Hessian-vector products for pure scalar losses | Check mixed partials and directional finite differences |
| [Plotting](docs/scripts/plot.test.mjs) | `supported` | Physical sizing, multi-panel axes, error bars and bands, contours, heatmaps, SVG, PDF, EPS, PNG and TIFF export | Zoom, pan, reset and decode a two-panel PNG in Chromium |
| [Images](crates/shiki-cli/tests/backends.rs) | `supported` | RGB and single-channel grayscale, augmentation, NCHW/NHWC, CNN training, Safetensors and sequential ONNX inference | Compare PNG round trips, JPEG sizes and invalid input handling |
| [Data and time](crates/shiki-cli/tests/backends.rs) | `supported` | Typed TOML/YAML, RFC 3339 with optional fixed milliseconds, IANA dates, calendar arithmetic and CLDR data for 13 languages | Compare codecs, dates and zone conversion across targets |
| [Scientific modules](crates/shiki-interpreter/tests/stdlib.rs) | `supported` | RK45, integration, splines, unconstrained and constrained optimization (L-BFGS-B and Augmented Lagrangian), bounded curve fitting with covariance, QR and gradient regression, original coefficients, metrics, model persistence and AdamW | Check held-out predictions, labels and probability sums |
| [Linear algebra](crates/shiki-interpreter/tests/linear.rs) | `supported` | Dense and dynamic QR solves, LU, Cholesky, symmetric and non-symmetric eigen, SVD, pinv, rank, cond, banded, sparse iterative and fill-reducing direct Cholesky/LU solves, discretized PDEs and time stepping | Check residuals, rank deficiency and shape errors |
| [Signal processing](crates/shiki-interpreter/tests/fft.rs) | `supported` | Unit-preserving FFT and inverse for lengths 1–65,536, real one-sided transforms and four windows | Compare with direct DFT and reject invalid lengths |
| [EIS](crates/shiki-cli/tests/eis.rs) | `supported` | std.eis Nyquist and Bode data, RC estimation, weighted complex LM circuit fitting, residuals and standard errors | Check synthetic spectra and invalid inputs |
| [Proof kernel](crates/shiki-cli/tests/kernel.rs) | `supported` | Dependent Nat equality, Vector and Fin indexing, tactics, axiom tracking, replay and erasure | Check dependent substitution and reject forged certificates |
| [Model checking](crates/shiki-cli/tests/kernel.rs) | `supported` | Finite reachability, deadlocks and universal AG, AF and AGAF with counterexample paths | Compare three-state graphs with a fixed-point oracle |
| [Developer assistance](crates/shiki-cli/tests/assist.rs) | `supported` | Typed holes, multi-file patch previews, MCP, references and completions | Reject stale modules, invalid edits and ill-typed linked candidates |
| [Notebook](docs/scripts/runner.test.mjs) | `supported` | CLI and Playground cells, dependency caching, plots and per-update Console approval | Recompute dependent cells, reuse unchanged values and clear approvals |
| [AI](crates/shiki-interpreter/tests/ai.rs) | `supported` | Schema-constrained chat over local HTTP or policy-approved HTTPS, generation settings, history and image inputs | Check structured responses, duplicate keys and invalid types |
| [Async](crates/shiki-interpreter/tests/async.rs) | `supported` | Await, scoped tasks, bounded Task.all batches, deadlines and cooperative cancellation in the native interpreter | Check ordered results and cancellation on timeout and task failure |
| [Host](crates/shiki-interpreter/tests/async.rs) | `supported` | Policies for file changes, processes, network limits, JSON-RPC, typed SQL parameters, C declarations and WIT imports | Validate RPC payloads, SQL column names, types and access denial |
| [Kernels](crates/shiki-cli/tests/science.rs) | `supported` | CPU or WebGPU matmul, elementwise math, activations, reductions, softmax and gradients in F32 and device-dependent F64 | Check F64 precision and reject unsupported operations |
| [JavaScript](crates/shiki-cli/tests/javascript.rs) | `supported` | ES modules, checked BigInt arithmetic, generators, SI quantities, tensors, policy-scoped Node.js I/O and source maps | Compare values, traps and source locations on Node.js |
| [TypeScript](crates/shiki-cli/tests/javascript.rs) | `supported` | v1.20 npm packages, declarations, synchronous callbacks and Promise exports | Install locally, type-check and run a consumer |
| [Wasm interop](crates/shiki-cli/tests/interop.rs) | `supported` | Direct Shiki Canonical ABI for WIT components and browser libraries, including records, variants, tuples and nested collections, without rustc or Cargo | Check import-free modules, round trips, traps and memory reuse in Wasmtime and JavaScript |
| [Type extensions](crates/shiki-interpreter/tests/type_system.rs) | `supported` | v1.22 Transparent aliases, associated types and const Nat dimensions | Check alias expansion, projections and matrix dimension mismatches |
| [Synchronization](crates/shiki-interpreter/tests/concurrency.rs) | `supported` | Send-constrained typed channels and select, value mutexes, semaphores and Int, Bool or F64 atomics | Check cancellation, resource release and checked addition |
| [Web servers](crates/shiki-interpreter/tests/web.rs) | `supported` | HTTP/1.1 and HTTP/2 with TLS, client grants, async handlers, forms, escaped HTML, signed cookies, static files and WebSockets | Check certificates, denied addresses and timeout recovery |
| [System utilities](crates/shiki-interpreter/tests/crypto.rs) | `supported` | Regex, UUID, Latin-1, Windows-1252 and Shift_JIS decoding, file line streams, environment, seeded and OS randomness, cryptography | Check reference vectors, input limits and denied host grants |
| [Streams and sockets](crates/shiki-interpreter/tests/io_streams.rs) | `supported` | Built-in Reader and Writer bounds over files, stdio, TCP and in-memory buffers with handle-typed effects, buffered file writers, policy-scoped UDP sockets and pruned brace globs | Check bounded reads, buffered writes with defer, file grants, handle effects, TCP read-ahead, UDP peer grants and timeouts, and glob pruning against the matcher |
| [OS and signals](crates/shiki-interpreter/tests/system.rs) | `supported` | Policy-granted platform, host name, PID and directories, temporary files and directories cleaned up with defer, SIGINT/SIGTERM waits and graceful HTTP shutdown | Check per-fact grants, root containment, private exclusive temporary entries, cleanup on exit, queued signals and draining HTTP shutdown |
| [Hashes and identifiers](crates/shiki-interpreter/tests/hash_ids.rs) | `supported` | Dependency-free MD5/SHA-1 (legacy only), SHA-2, SHA-3, BLAKE3, XXH64, XXH3-128, SipHash-2-4 and HMAC with streaming hashers; UUID v3/v4/v5, ULID with a monotonic generator and unbiased nanoid | Check RFC, FIPS, BLAKE3, xxHash and SipHash vectors on the interpreter, native and Wasm targets |
| [Precision arithmetic](crates/shiki-interpreter/tests/standard.rs) | `supported` | v1.26 Bounded BigInt, Rational, Decimal and outward-rounded F64 intervals | Test negative ties, subnormal enclosure and division across zero |
| [Dynamic arrays](crates/shiki-interpreter/tests/data_science.rs) | `supported` | CPU F64 strided views, broadcasting, division, matrix products, unary maps and axis reductions | Check reshaping, negative steps and invalid shape combinations |
| [Tabular data](crates/shiki-cli/tests/data_science.rs) | `supported` | Nullable Series, stable sorting, column edits, grouped aggregates, inner/left joins and PyArrow IPC/Parquet | Round-trip Arrow and Parquet data including nulls |
| [Python and Rust](crates/shiki-cli/tests/interop.rs) | `supported` | Dataclasses, tagged enums, Rust structs and enums, nested arrays and CPU DLPack for F32/F64 tensors | Check NumPy and Rust consumers, layout, lifetime and dtype |
| [AI inference](crates/shiki-interpreter/tests/data_science.rs) | `supported` | Safetensors, projected multi-head attention, learned positions and seeded temperature/top-k sampling | Check attention and predictions, reject invalid weights |
| [Strict verification](crates/shiki-cli/tests/proof.rs) | `supported` | v1.31 Strict verification of the pure subset, replayable Z3 queries, matrix proofs and IEEE binary64 | Verify counterexamples, axis substitution and tampered certificates |
| [Developer tools](crates/shiki-cli/tests/development.rs) | `supported` | v1.32 Lint, API docs, bench, debug, parser fuzzing, explain, update and LSP queries | Test CLI reports, stepping, lock updates and editor operations |
| [Test runner](crates/shiki-cli/tests/test_runner.rs) | `supported` | Name filters, failed-test reruns, @describe groups with before/after hooks, literal parameter cases, snapshots, async tests and timeouts, watch mode, LCOV coverage, JSON and JUnit reports | Check hook order and cleanup, case failures, snapshot diffs and updates, rerun records, timeouts and reports |
| [Control extensions](crates/shiki-interpreter/tests/generator.rs) | `supported` | Resumable generators on interpreter, native, WASI and JS, plus block-scoped defer on interpreter, native and WASI | Exercise resumption, early exit, traps and cancellation cleanup |
| [Metaprogramming](crates/shiki-interpreter/tests/comptime.rs) | `supported` | Bounded integers, booleans, strings and arrays in comptime, typed hygienic macros exported from modules and packages | Check hygiene, single evaluation, overflow and expansion limits |
| [Tracing GC](crates/shiki-interpreter/tests/gc.rs) | `supported` | v1.37 Explicit native managed heaps for cyclic UTF-8 data with automatic and manual collection, weak references and pinned Rust FFI buffers | Check unreachable cycles, stale handles, limits and pinned-buffer lifetime |
| [Effect handlers](crates/shiki-interpreter/tests/host_effects.rs) | `supported` | Callback rows, Console, user-defined operations and scoped task handlers for selected host calls | Check inferred effects, nested forwarding and output limits |
| [Thread safety](crates/shiki-interpreter/tests/transfer.rs) | `supported` | v1.33 Structural Send and Sync bounds for worker arguments and results | Check private fields, nested jobs, conditional bounds and affine moves |
| [Extended proof models](crates/shiki-cli/tests/proof_terms.rs) | `supported` | Recursive enums, independent linear Int/Bool and closed IEEE witnesses, Lean 4 export and solver-checked symbolic IEEE operations; general VCs via a trust ladder (lean-checked, independently rechecked Z3 proof trees, solver-trusted with optional cvc5) and Lean 4 export with tactic closure and sorry accounting | Recheck refutations and Z3 proof trees without a solver, reject tampering and mislabelled trust, and typecheck exported linear, nonlinear, quantified, array and enum VCs in Lean |
| [BigFloat](crates/shiki-interpreter/tests/bigfloat.rs) | `supported` | v1.39 Binary precision from 2 to 4096 bits, four rounding modes and checked arithmetic | Compare exact decimal outputs with MPFR reference values and check exponent limits |
| [Exact operators and quadrature](crates/shiki-interpreter/tests/exact_arithmetic.rs) | `supported` | Operators and numeric display for BigInt, Rational and Decimal, overflow-free modular arithmetic, factorization, sieving and adaptive Gauss–Kronrod integration over finite and infinite intervals | Check operators against methods, traps, size caps, Python modular powers, 63-bit semiprimes and closed-form integrals, and compare interpreter, native and WASI output |
| [Signal data](crates/shiki-cli/tests/hdf5.rs) | `supported` | Time series, Savitzky–Golay filters, peaks, baselines, HDF5 exchange and policy-scoped serial ports | Validate time grids and missing samples, round-trip a real HDF5 signal and reject invalid layouts |
| [Database transactions](crates/shiki-interpreter/tests/database.rs) | `supported` | Typed SQLite transactions, append-only versioned events, snapshots, ordered subscriptions, projections and document storage | Check commits, rollback on errors or cancellation, parameter counts and typed rows |
| [Database drivers](crates/shiki-interpreter/tests/postgres.rs) | `supported` | Policy-named statements on SQLite and PostgreSQL (v3 protocol, TLS, SCRAM-SHA-256, pooling) through one Db API, typed parameters and rows, transactions and an in-memory Db.handle mock | Check a loopback v3 server: TLS, SCRAM/MD5/cleartext policy, typed values, commit/rollback/drop, pool reuse, limits and denied statements |
| [AI services](crates/shiki-interpreter/tests/ai_services.rs) | `supported` | v1.42 Embeddings, reranking, streamed text and typed tool requests on an approved loopback endpoint | Check incremental delivery, typed arguments, denied operations and cancellation on loopback |
| [Accelerated inference](crates/shiki-interpreter/tests/gpu_inference.rs) | `supported` | WebGPU F32 multi-head attention and single-head inference with F32 or packed INT8 weights | Compare CPU and GPU logits and generated text and check packed weights and invalid shapes |
| [C# bindings](crates/shiki-cli/tests/csharp.rs) | `supported` | .NET 8 native bindings with records, tagged variants, arrays, Option and Result | Compile and run generated bindings with .NET 8 and verify data and contract failures |
| [Bitfields and packets](crates/shiki-interpreter/tests/layouts.rs) | `supported` | Checked @bitfield layouts in LSB0 or MSB0 order, @packet byte headers and U16Be-style endian integers on every backend, with exact bit packing in shiki prove | Reject overlapping, oversized and byte-order-less layouts, round-trip bits and bytes, reject unused bits and wrong lengths, and match std.binary byte for byte on all four backends |
<!-- capabilities:end -->

</details>

---

*Shiki is unrelated to the Shiki syntax highlighter.* Licensed under [MIT](LICENSE).
