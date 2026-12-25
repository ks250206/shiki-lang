# Shiki（式）

**English** · [日本語](README.ja.md)

[Official guide in Japanese](https://ks250206.github.io/shiki-lang/) · [Why Shiki? (Japanese)](https://ks250206.github.io/shiki-lang/guide/why/) · [Playground](https://ks250206.github.io/shiki-lang/playground/) · [Notebook](https://ks250206.github.io/shiki-lang/playground/?example=notebook) · [VS Code and setup](https://ks250206.github.io/shiki-lang/guide/tools/)

**Express. Compose. Compute. Prove.**

A language for science, engineering, and verified intelligence.

Shiki is an experimental statically typed, expression-oriented, general-purpose programming language inspired by MoonBit, Lean 4, Dafny, and scientific computing languages.

## Edition 2026

[Download **0.10.0** and verify its SHA-256 and provenance attestation](https://ks250206.github.io/shiki-lang/guide/rc/) or get tagged releases from [GitHub Releases](https://github.com/ks250206/shiki-lang/releases) for Linux x86-64 / arm64 (glibc 2.39+; Linux arm64 is distributed via tagged GitHub Releases), macOS on Apple Silicon, or Windows x64. The official release archive includes the Stage 2 embedded CLI, native/GPU providers, and runnable examples. See [how the archives are checked](specification/0014-release-candidate.md) and the [security policy](SECURITY.md).

Once the ZIP and local dependencies are in place, you can build and run Shiki programs offline without an internet connection or a Rust toolchain (`rustc`, `cargo`, `rustup`). This covers Native, JIT (run only), WASI, WasmGC and JS. The release includes extended standard library providers and typed Serde for Native and WASI. Native linking needs a C toolchain and system SDK. Install Wasmtime 51 for `shiki run --target wasm` and Node.js 24+ for JS and WasmGC.

See the [core language specification](specification/edition-2026.md), [compatibility policy](specification/0013-compatibility.md) and [public test report](https://ks250206.github.io/shiki-lang/reference/compatibility/). The report checks the interpreter, native and Wasm outputs against independently calculated arithmetic, Unicode and iterator results and verifies migration from v0.9 and the v1.0 development build.

~~~sh
cargo run --locked -- run examples/text.shiki
cargo run --locked -- compat --against specification/edition-2026.json
~~~

[Start with five volts and two amperes](https://ks250206.github.io/shiki-lang/playground/?example=power), [try U8 and BF16](https://ks250206.github.io/shiki-lang/playground/?example=precision), or [trace a cyclic graph](https://ks250206.github.io/shiki-lang/playground/?example=cycles).

[Generic records, enums and tuples](https://ks250206.github.io/shiki-lang/next/generic-data/) can model measurements without losing their types. Run `cargo run --locked -- run examples/readings.shiki` to try the example.

[Files and command-line input](https://ks250206.github.io/shiki-lang/guide/files/) walks through the bundled `examples/stdin.shiki` and `examples/files.shiki` with a minimal access policy.

[Read a measurement CSV and write a typed JSON report](https://ks250206.github.io/shiki-lang/guide/data-exchange/) using the bundled `examples/measurements.shiki`. The example checks voltage and current columns, calculates power in watts, and reports the count, minimum, mean and maximum.

[Complex numbers and SI units](https://ks250206.github.io/shiki-lang/guide/complex/) covers impedance and resistance using the executable example from specification §16.2.

[Explore an impedance spectrum](https://ks250206.github.io/shiki-lang/guide/eis/) with the bundled Shiki module. View Nyquist and Bode plots and estimate a single parallel RC branch in series with a resistor.

[Model a device protocol with affine handles](https://ks250206.github.io/shiki-lang/guide/typestate/) using `examples/typestate/main.shiki`. The simulated device needs no hardware or network access.

[Search and aggregate readings](https://ks250206.github.io/shiki-lang/next/iterator-search/) with lazy iterators in `examples/iterators.shiki`. Compare skipping missing values with stopping on the first error.

[Explore the FFT of a voltage trace](https://ks250206.github.io/shiki-lang/guide/fft/). Run `examples/fft/main.shiki` for a two-tone signal or reuse the module to analyze uniformly sampled data in volts.

[Solve a linear system and fit a calibration line](https://ks250206.github.io/shiki-lang/guide/linear/) with `examples/calibration/main.shiki`. Compare two endpoint measurements with a least-squares fit to all six.

### AI and scientific workflows

The [roadmap](https://ks250206.github.io/shiki-lang/reference/roadmap/) tracks the implemented scope and remaining work. Run the examples below with `shiki run` or open the linked guides to use Playground.

| Guide | Example |
| --- | --- |
| [Compute gradients in one reverse pass](https://ks250206.github.io/shiki-lang/guide/autodiff/) | `examples/autodiff/main.shiki` |
| [Differentiate matrix products](https://ks250206.github.io/shiki-lang/guide/tensor-grad/) | `examples/tensor_grad.shiki` |
| [Train and reload a two-layer network](https://ks250206.github.io/shiki-lang/guide/neural/) | `examples/neural/main.shiki` |
| [Integrate functions and solve an ODE](https://ks250206.github.io/shiki-lang/guide/numerics/) | `examples/numerics.shiki` |
| [Fit and cross-validate small models](https://ks250206.github.io/shiki-lang/guide/classification/) | `examples/classification.shiki` |
| [Compute Hessian-vector products](https://ks250206.github.io/shiki-lang/guide/autodiff/) | `examples/curvature.shiki` |
| [Fit multiple features and classes](https://ks250206.github.io/shiki-lang/guide/classification/) | `examples/multivariate.shiki` |
| [Compile image, calendar and codec operations](https://ks250206.github.io/shiki-lang/guide/build/) | `examples/portable.shiki` |
| [Adapt typed TOML and YAML](https://ks250206.github.io/shiki-lang/guide/formats/) | `examples/formats.shiki` |
| [Resolve ambiguous local times](https://ks250206.github.io/shiki-lang/guide/daylight/) | `examples/daylight.shiki` |
| [Localize a measurement report](https://ks250206.github.io/shiki-lang/guide/localization/) | `examples/localization.shiki` |
| [Decode, process and normalize images](https://ks250206.github.io/shiki-lang/guide/images/) | `examples/images.shiki` |
| [Plot measurements and residuals](https://ks250206.github.io/shiki-lang/guide/plot/) | `examples/plot/main.shiki` |

The neural network example fits XOR with two dense layers and Adam, then reloads its weights. `std.learn` adds k-means, DBSCAN, PCA, decision trees, random forests, gradient boosting, k-nearest neighbours and classification metrics with seeded results that match bit for bit on every target, and `nn.train_regression` trains networks on continuous targets with the mean squared error. The plotting example shares one chart definition across SVG, Playground and offline notebooks. Run `shiki notebook examples/plot/notebook.shiki --html > histogram.html` for an interactive histogram.

Browse the [standard library reference](https://ks250206.github.io/shiki-lang/reference/std/) and [ADR 0067 (proposed standard API conventions)](specification/0067-stdlib-api.md). Following ADR 0067, standard modules expose constructors as module functions, value-specific operations as `impl` methods (such as `date.add_months(1)?`, `img.to_gray()?.resize(4, 2)?`, `df.group_by("k")?.mean("v")?`, `req.with_header(...)`), and named option structs for multi-parameter configurations (`CropRect`, `PeakOptions`, `SolveOptions`, `OdeOptions`, `CorsOptions`, etc.), while retaining existing module functions for backward compatibility.

## Try Shiki

For everyday use, install the prebuilt Stage 2 CLI for Linux x86-64 / arm64 (`aarch64-unknown-linux-gnu`, distributed via tagged GitHub Releases), macOS (Apple Silicon), or Windows x64 without `sudo` or Administrator privileges. Both official installers verify the archive's SHA-256 checksum against `SHA256SUMS.txt` and validate archive entries before extracting, then atomically swap into the user-local directory (`~/.local/share/shiki` on Linux/macOS, `%LOCALAPPDATA%\Shiki\toolchain` on Windows):

~~~sh
# Linux (x86-64 / arm64) / macOS (Apple Silicon)
curl -fsSL https://raw.githubusercontent.com/ks250206/shiki-lang/main/install.sh | sh

# Pin a published release tag (replace vX.Y.Z) and verify GitHub Artifact Attestation (requires `gh`)
curl -fsSL https://raw.githubusercontent.com/ks250206/shiki-lang/main/install.sh | sh -s -- --version vX.Y.Z --verify-attestation
~~~

> **Homebrew (pending initial tap provisioning):** Once the `ks250206/homebrew-tap` repository is provisioned and the first tagged release publishes to it, macOS (Apple Silicon) and Linux (x86-64 / arm64) users will also be able to install via `brew install ks250206/tap/shiki`. Use `install.sh` or [GitHub Releases](https://github.com/ks250206/shiki-lang/releases) in the meantime.

~~~powershell
# Windows (x64, PowerShell)
irm https://raw.githubusercontent.com/ks250206/shiki-lang/main/install.ps1 | iex
~~~

In GitHub Actions (Linux, macOS, and Windows), use the official `setup-shiki` composite action (pin the action ref and CLI `version` independently — replace `vX.Y.Z` with a published release tag, or use `@main` with `version: latest`):

~~~yaml
- uses: ks250206/shiki-lang/.github/actions/setup-shiki@vX.Y.Z
  with:
    version: vX.Y.Z
    verify-attestation: 'true'
~~~

You can also download release archives manually from [GitHub Releases](https://github.com/ks250206/shiki-lang/releases) (or the [download and verification guide](https://ks250206.github.io/shiki-lang/guide/rc/)). Once installed, run the bundled examples from the install directory (`$SHIKI_INSTALL_DIR`, default `~/.local/share/shiki` on Linux/macOS or `%LOCALAPPDATA%\Shiki\toolchain` on Windows):

~~~sh
shiki --version --verbose
shiki doctor
shiki run ~/.local/share/shiki/examples/hello.shiki
shiki test ~/.local/share/shiki/examples/factorial.shiki
~~~

The first example prints `Hello, Shiki!`. The factorial example prints `3628800` and contains a separate `@test` function.

~~~shiki
fn main() effects { Console } {
  println("Hello, Shiki!")
}
~~~

### Building from source (developers / Stage 0 bootstrap)

> **Note:** A plain `cargo run` or `cargo install --locked --path crates/shiki-cli` builds the **Stage 0** Rust bootstrap CLI without the embedded Stage 2 compiler (`stage2Embedded: false`). It differs from the official distributed CLI (`shiki doctor` emits a warning on Stage 0 builds). Use a release archive from [GitHub Releases](https://github.com/ks250206/shiki-lang/releases) unless you are developing the compiler or building with `SHIKI_STAGE2_DIR`.

Install stable Rust with Cargo and a C toolchain. From the repository root, run:

~~~sh
cargo run --locked -- run examples/hello.shiki
cargo run --locked -- run examples/modules/main.shiki
cargo run --locked -- run examples/traits.shiki
cargo run --locked -- run examples/collections.shiki
cargo run --locked -- check examples/tree.shiki
cargo run --locked -- run examples/factorial.shiki
cargo run --locked -- test examples/factorial.shiki
# Developer-only Stage 0 CLI install (no embedded Stage 2):
cargo install --locked --path crates/shiki-cli
~~~

## Guide development

With Rust, Node.js 24 and npm, add the `wasm32-wasip1` target, then run `npm ci` and `npm run dev` in `docs/`. The command `npm run build` generates `docs/dist/`. Run `npm test` after building with Chrome or Chromium on PATH, or set `CHROME_BIN` to the browser executable. CI publishes the guide and extension on GitHub Pages.

## Design pillars

- **Type Native** — static types, ADTs, traits, immutable-by-default values, GC.
- **Proof Native** — contracts, refinement types, SMT-based verification, and a proof kernel.
- **AI Native** — typed LLM interfaces, structured compiler diagnostics, proof holes, and agent-friendly tools.
- **Science Native** — tensors, SIMD, BF16, physical units, numerical methods, and scientific data.
- **Wasm Native** — portable execution with validated WASI modules, native builds and optional GPU kernels.

## Specification

[**Shiki Language Specification (Japanese)**](SPECIFICATION.md)

The specification covers syntax, types, semantics, memory management, effects, concurrency, formal verification, scientific computing, standard libraries, AI integration, compilation, tooling, package management, and implementation milestones.

## Runtime contracts

~~~shiki
fn divide(a: Int, b: Int) -> Int
  requires b != 0
  requires !(a == Int.MIN && b == -1)
  ensures result == a / b
{
  a / b
}
~~~

Run `cargo run -- run examples/contracts.shiki` to call this function. The interpreter checks contracts at runtime. By default, `check` validates clause types. With Z3 installed on PATH, `shiki prove examples/verified.shiki` checks the annotated integer loop. Use `shiki prove tests/proof/overflow.shiki --format json` to see a counterexample. See the [verification guide](https://ks250206.github.io/shiki-lang/guide/proof/) and [trust boundary](specification/0007-verification.md).

[Check a record invariant and prove array bounds](https://ks250206.github.io/shiki-lang/guide/checked-records/) with the bundled `examples/neutrality.shiki` and `examples/bounds.shiki`. Both run without Z3. Static verification requires Z3 on PATH.

`shiki prove examples/prove-arrays.shiki` proves code that builds and updates arrays: a reverse function, and an insertion sort whose result is sorted and is a permutation of its input (`a.is_permutation_of(b)`). See [ADR 0083](specification/0083-prove-arrays.md).

## Call Shiki from other languages

Generate [JavaScript and TypeScript](https://ks250206.github.io/shiki-lang/guide/javascript/) packages with ES modules, source maps and declarations. The [interop guide](https://ks250206.github.io/shiki-lang/guide/interop/) covers WIT, Wasm components, browser libraries and CPU tensor exchange for Python and Rust.

~~~sh
shiki build examples/javascript/readings.shiki --target js --bindings typescript -o readings
shiki build examples/interop/reading.shiki --target wit -o reading.wit
~~~

## Status

The scope of each row follows [Edition 2026](specification/edition-2026.md) and the [design records](specification/). Select a feature for tests or design goals. The [guide](https://ks250206.github.io/shiki-lang/reference/status/) uses the same data.

- `planned` identifies design goals and proposals unavailable in this build.
- `experimental` identifies trial implementations whose APIs and behavior may change.
- `partial` identifies implemented subsets with outstanding acceptance criteria.
- `supported` means the listed scope has documented behavior, tests for valid and boundary or invalid cases, and passing CI on the applicable targets. It carries no stable release guarantee.
- [Review criteria](specification/support.json) change together with implementation and test evidence. For Edition 2026, an AI reviewer who took no part in implementation ran [122 independent compatibility checks](specification/reviews/1.44.0-dev.md) on Linux x86-64 and WASI. [Machine-readable results](specification/reviews/1.44.0-dev.json) identify the exact binaries tested. The review retains its original label, `1.44.0-dev`, from before ADR 0317 adopted SemVer 0.x.

<!-- capabilities:start -->
| Feature | Status | Scope | Evidence or remaining work |
| --- | --- | --- | --- |
| [Frontend](crates/shiki-syntax/tests/parser.rs) | `supported` | Lossless UTF-8 CST, Unicode names, byte spans and diagnostic recovery | Preserve source and spans across multiple errors |
| [Types](crates/shiki-interpreter/tests/precision.rs) | `supported` | Local inference, Int (I64), signed and unsigned widths from 8 to 128 bits, F16, BF16, F32 and F64 | Check integer limits, rounding and explicit conversions |
| [Edition 2026](scripts/edition_review.py) | `supported` | Core grammar, prelude signatures, CLI and ABI 3 compatibility, lock and artifact migration from v0.9 and v1.0 dev | Independent AI reviewer ran 122 Linux and WASI compatibility cases |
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
| [Backends](crates/shiki-cli/tests/backends.rs) | `supported` | Native host, WASI Preview 1 modules and WASI 0.2 command components (--target wasip2), ABI 3 and SHA-256 records | Compare pure modules on interpreter, native and Wasm |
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

## CLI

- `shiki check FILE` checks declarations in the entry file and all imported modules. Dotted imports resolve relative to the entry file’s directory. A library file can omit `main`.
- `shiki run FILE` checks the file and calls the parameterless `main`. Use `println` for output.
- `shiki test FILE` checks the file and executes parameterless `@test` functions returning Unit in entry order, followed by imported modules in dependency order. It stops at the first failure.
- `shiki fmt FILE` formats a file in place. Use `--check` for CI or `--stdout` to preview the result.
- `shiki repl` starts a session with `:type`, `:reset` and `:quit`.
- `shiki lsp` starts the language server over stdio. The [VS Code extension](editors/vscode/) launches it automatically.
- `shiki doctor --format json` prints [the capability manifest](capabilities.json).

Use `--format json` for [versioned diagnostics](specification/diagnostic.schema.json) on stderr. Source ranges are zero-based, half-open byte offsets in the original UTF-8 file. The CLI reports the first error by default. Use `shiki check FILE --all --format json` for independent diagnostics, one JSON object per line. Exit codes are 0 for success, 1 for diagnostics and 2 for invalid usage.

## Compiled execution

Use the distributed Stage 2 CLI with a C99 compiler for native linking and Wasmtime for WASI execution.

~~~sh
shiki run examples/hello.shiki --target wasm
shiki build examples/hello.shiki --target native -o hello
./hello
~~~

Native builds use Cranelift and the bundled C99 runtime. Stage 2 emits WASI Preview 1 directly. The default run target is the interpreter. See [Building and running](https://ks250206.github.io/shiki-lang/guide/build/).

## Proof kernel and finite models

The [dependent fragment](specification/0035-verification.md) supports vectors with length-indexed reads, and finite models can check AG, AF and AGAF. Run `shiki kernel examples/equality.shiki` to check natural-number equalities without Z3. Use `shiki model examples/workflow.json` to explore a finite graph. See [proofs and certificates](https://ks250206.github.io/shiki-lang/guide/kernel/), [Playground](https://ks250206.github.io/shiki-lang/playground/?example=kernel) and [ADR 0011](specification/0011-kernel.md) for the boundaries of these checks.

## Compiler tools and notebooks

[Multi-file previews](specification/0034-tools.md) check the linked program against a snapshot of all reachable modules. A notebook can accept named imports with `--modules FILE.json`. Use `shiki notebook examples/notebook.shiki --approve show` to compute dependent cells. [Try a typed hole in the Playground](https://ks250206.github.io/shiki-lang/playground/?example=holes) or read the [guide to local AI, MCP and checked patches](https://ks250206.github.io/shiki-lang/guide/assist/) and [ADR 0010](specification/0010-assist.md).

## Async and host access

The native interpreter supports [typed AI, JSON-RPC and SQLite results](specification/0033-host.md) and scoped task groups with up to 32 members. Run `shiki run examples/async.shiki` to see the default denial. Then run `shiki run examples/async.shiki --policy examples/host.json` from the repository root to authorize the in-memory query. Read the [async guide](https://ks250206.github.io/shiki-lang/guide/async/) and [ADR 0009](specification/0009-host.md) before granting access.

## Scientific computing

[Units, tensors and scientific data](https://ks250206.github.io/shiki-lang/guide/science/) · [Try in the browser](https://ks250206.github.io/shiki-lang/playground/?example=science)

~~~sh
cargo run --locked -- run examples/science.shiki
cargo run --locked -- science --target cpu --seed 42 --format json
cargo run --locked --features gpu -- run examples/kernel.shiki --target gpu
cargo run --locked --features gpu -- science --target gpu --seed 42 --format json
~~~

The last two commands require a WebGPU adapter. With native wgpu, F64 requires an adapter offering `SHADER_F64`. An unsupported device returns `SHK-B001`. The optional backend accelerates F32 and supported F64 tensor addition, subtraction, multiplication and [matrix products in both directions](specification/0025-tensor-grad.md). The comparison reports the device, seed and maximum absolute error against a scalar calculation. See [ADR 0008](specification/0008-science.md).

## Reproducible packages and profiling

Publish a library to a local directory with `shiki publish numbers --registry store`. In a separate application, run `shiki add numbers --version '^0.1' --registry ../store`, then `shiki lock --registry ../store`. Commit the manifest and lock. Use `shiki check --locked --registry ../store` to populate a fresh cache and `shiki sbom --offline` to export CycloneDX JSON.

Use [signed imports](specification/0037-mirror.md) to populate a local registry from HTTPS with a trusted Ed25519 key.

`shiki profile examples/profile.shiki` measures time, allocation counts and cumulative requested Rust heap bytes in the interpreter. Save a build record with `shiki build examples/hello.shiki --target native -o hello --format json > hello.json` and compare with `shiki abi hello --metadata hello.json`. See the [v0.9 specification review](specification/0012-distribution.md) for guarantees and limits.

## Local packages

With the native CLI installed, create an application and a library in neighboring directories.

~~~sh
shiki new demo
shiki new numbers --lib
shiki test numbers
cd demo
shiki add numbers --path ../numbers
shiki run
~~~

The generated application prints `Hello, Shiki!`. To use the dependency, put `import numbers` at the top of `src/main.shiki` and replace the greeting with `println(numbers.double(21))`. Run `shiki run` again to print `42`.

Use `shiki init` in an existing directory and `shiki remove numbers` to drop a dependency. With no file argument, `check`, `run` and `test` find the closest ancestor `shiki.toml`. You can also specify the package directory. See [ADR 0004](specification/0004-collections-packages.md) for the supported subset.

## Development

~~~sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo test --workspace --locked --release
cargo test --locked --test backends --test distribution -- --ignored
cargo test --locked --test proof -- --ignored
cargo run --locked -- fmt --check examples tests/conformance
python3 scripts/update_readme.py
~~~

Edit `capabilities.json` and `specification/support.json` together and regenerate both README tables when support changes. CI checks the table and runs the examples, golden outputs and compile-fail fixtures. With Lean installed via elan, `(cd formal && lake build)` checks [a simply typed lambda calculus](formal/Shiki.lean). The model includes progress, equality derivations, erasure, an invariant theorem for reachable states and a [VC soundness theorem](formal/Shiki/Semantics.lean) for the pure integer/boolean core (ADR 0095). Equivalence to the Rust implementation remains open.

Shiki is unrelated to the existing Shiki syntax highlighter.

## License

See [LICENSE](LICENSE).
