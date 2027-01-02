---
title: Roadmap & Development Plan
description: Completed milestones through v0.15.3, the v0.16.0 plan, and future work across scientific computing, ML, plotting, and standard libraries.
---

## Current Status and the v0.16.0 Plan

Following ADR 0317's transition to SemVer 0.x, the following milestones are complete:

- **`0.10.0`**: Phase 12–16 language and standard library additions
- **`0.11.0`**: Official installers, LSP, VS Code extension, and workspace caching
- **`0.12.0`**: Native/Wasm optimizations and Runtime ABI v4
- **`0.13.0`**: WasmGC/WASI speedups, BigInt interop, Native static borrow RC elimination, `Array[Struct]` loop specialization, and the Stage 2 Core operational gate
- **`0.14.0` (Completed — Epic #818)**: Cross-target standard library reliability and practicality. Passed all **57/57** required v0.14 Wasm matrix entries (zero automatic fallbacks, zero regressions; 1,549/1,819 total rows), Linux x86-64 byte-identical Stage 2 / Stage 3 self-hosted bootstrap (**6,678 / 7,000** Core functions, **16/16** conformance cases agreeing across Stages 0–3), and Native/Wasm performance budget gates. See [ADR 0464](https://github.com/ks250206/shiki-lang/blob/main/specification/0464-v015-js-core-unification-and-core-budget.md) §1 for full release-gate measurements.
- **`0.14.1`** improved performance and consistency across targets in the standard library, compiler, and runtime.
- **`0.14.2`** extended scientific computing and data formats on JavaScript and WasmGC, added postfix `.await` and trait effect parameters, and sped up startup, `shiki check`, and SQLite.
- **`0.14.3`** sped up Native and Wasm loops, reduced JavaScript bundle sizes, and added array operators and dependency overrides.
- **`0.15.0`** moved all JavaScript output to verified Core IR and retired the AST emitter, reduced the Stage 2 compiler from 7,126 to 6,218 Core functions, and sped up Native code and JSON encoding. `BigInt` keys now sort numerically on every target. See [ADR 0464](https://github.com/ks250206/shiki-lang/blob/main/specification/0464-v015-js-core-unification-and-core-budget.md) and the [release notes](../status/).
- **`0.15.1`** sped up Native records, arrays, heaps, text and JSON decoding. Programs with tasks no longer pay for atomic reference counts while only one task can run, and Linux builds prefer Clang for the C runtime. The Stage 2 compiler stays at 6,218 Core functions. See [Epic #1248](https://github.com/ks250206/shiki-lang/issues/1248) and the [release notes](../status/).
- **`0.15.2`** sped up Native programs with many modules, loops, regular expressions and JSON parsing, and passes records that hold maps, sets or cells without allocating them. It added `String.with_capacity` and `String.push_char`, and `Array.with_capacity` now reserves memory on Native. The Stage 2 compiler has 6,219 Core functions. See [Epic #1257](https://github.com/ks250206/shiki-lang/issues/1257) and the [release notes](../status/).
- **`0.15.3`** sped up Native recursion, records, nested arrays, loops, maps, sorting and regular expressions, and recovered two kinds of program that had become slower in 0.15.2. In Native AOT builds, self calls whose results go into an associative operation can become loops. The language and the standard library API do not change, and the Stage 2 compiler stays at 6,219 Core functions. See [Epic #1267](https://github.com/ks250206/shiki-lang/issues/1267) and the [release notes](../status/).

### Next Milestone: `0.16.0` ([Epic #1201](https://github.com/ks250206/shiki-lang/issues/1201))

The plan is to make the numerical and AI modules of the standard library practical for larger workloads: `Tensor` and `NDArray` storage, NumPy-style operations, neural networks, vector search, model interchange, and a typed MCP client and server. The scope may change before release.

Two compiler follow-ups from ADR 0464 §4 also remain: tuning the generator fusion limit `MAX_COPIES` and extending compact `Repr::EnumTag` layouts.

See the [Feature Readiness Table](../status/) for the live status synced with `capabilities.json` and `shiki doctor`.

## Implemented Foundations

| Area | Available Capabilities |
| :--- | :--- |
| Language & Type System | [Primitives & fixed-width numbers](../../guide/values/), [structs, checked records & codecs](../../guide/data/), [traits, associated constants, blanket impls & `@derive`](../../next/traits/), [zero-copy views & `local`](../../guide/local-views/), [`@no_alloc` verification](../../guide/no-alloc/), [effects & handlers](../../guide/effects/), generators (`yield`), `comptime`, and typed macros |
| Errors, Contracts & Proofs | [`Option`, `Result`, `?`, `errdefer`, `linear` & `affine` types, contracts & Z3 proofs](../../guide/errors/), dependent equality kernel (`shiki kernel`), finite-state model checker (`shiki model`), and Lean 4 proof-term export |
| Async, Concurrency & Networking | [Structured async `Task`](../../guide/async/), [bounded channels, `Mutex`, `Semaphore`, `Atomic`, `Once`](../../guide/concurrency/), [HTTP server & middleware](../../guide/http-server/), [HTTP streaming & SSE](../../guide/http-streaming/), [WebSocket](../../guide/websocket/), [processes](../../guide/process/), [files & CLI I/O](../../guide/files/) |
| Targets, Interop & Tooling | [Native, WASI P1/P2, WasmGC & JS/TS builds](../../guide/build/), [JavaScript & TypeScript packages](../../guide/javascript/), [WIT & Wasm Components](../../guide/wit/), [packages, workspaces & lockfiles](../../next/packages/), [CLI tools & diagnostics](../cli/), [LSP](../../guide/lsp/) |
| Collections & Scientific Computing | [`Map`, `Set`, `EnumSet`, `EnumMap`, `Soa`, `Deque`, `BinaryHeap`](../../next/collections/), [physical units, tensors, autodiff & linear algebra](../../guide/science/), [publication & interactive plots](../../guide/plot/), [Standard Library API Reference](../std/) |

The unimplemented items below are future design candidates; referenced libraries are design inspirations and release timing/API names are subject to change.

## Learning from 6 Measurements and Next Targets

In the [scientific computing & linear regression](../../guide/science/) example, least-squares fitting gives a reference answer (**50 Ω** slope, **0.100 V** intercept) used to validate gradient-based learning:

1. **Reverse-mode autodiff (implemented)**: computes gradients of mean-squared error with respect to slope and intercept and matches the least-squares solution, handling shared values and `stop_gradient`.
2. **Tensors and training loops (implemented)**: extends differentiation across matrix multiplication, bias addition, and reductions, verifying recovered physical parameters against least squares.
3. **Neural networks (initial version implemented)**: dense layers, activations, MSE loss, SGD/Adam/AdamW, and reproducible XOR weight save/load parity.
4. **GPU execution (initial version implemented)**: F32 and hardware-supported F64 matmul and gradient execution verified against CPU, with shape/dtype validation on external weights.

## Scientific Computing, Machine Learning & Imaging

| Domain | Current Foundation | Next Goals |
| :--- | :--- | :--- |
| SciPy-style numerics | Dense linear algebra, FFT, natural cubic splines (`spline`), Simpson & adaptive Gauss–Kronrod quadrature, RK4, adaptive vector RK45 with dense output & event detection (`rk45_solve` / `rk45_path`), stiff Rosenbrock ODEs, symplectic integrators (Velocity Verlet & leapfrog: `verlet` / `leapfrog`), and CSR sparse solvers | Autodiff-backed multivariate minimization and higher-order stiff ODE / DAE extensions |
| scikit-learn-style ML | Train/test splits, standardization, linear & logistic regression, multi-class metrics, cross-validation, trees/forests/k-NN | QR-based multiple regression with cross-validation, stratified multi-class CV, and gradient-based early stopping |
| Image processing | PNG/JPEG/TIFF I/O, cropping, resizing, grayscale, convolution, tensor conversion | Color profiles, large-image streaming, and extended resampling filters |

## Programmatic Plotting

See [Plotting](../../guide/plot/) for multi-panel scatter, line, bar, and histogram plots:

- **Static figures**: Matplotlib-inspired axes, legends, and multi-panel layouts exported via CLI to SVG, PDF, EPS, PNG, and TIFF.
- **Interactive figures**: Plotly-inspired inspection, zoom/pan, and series toggling shared between the Playground and offline Notebooks.
- **Units & purity**: axis units are inferred from static `Quantity` types; building a `Scene` is pure, while writing files requires explicit policy permission.

## General-Purpose Libraries

- **Typed serialization**: zero-boilerplate `Json`, `Csv`, `Toml`, and `Yaml` codecs with `@serde` field options and `std.serde.Value` interop.
- **Date, time & timezones**: distinct calendar date, UTC instant, duration, and monotonic clock types with RFC 3339 millisecond precision and IANA DST gap/fold handling.
- **Internationalization (i18n)**: locale negotiation, fallback chains, CLDR 46 plural rules, and locale-aware number, unit, currency, and date formatting.
