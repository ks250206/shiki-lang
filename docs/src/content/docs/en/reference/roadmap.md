---
title: Roadmap & Development Plan
description: Completed milestones through v0.14.2, the v0.15.0 plan (ADR 0464), and future work across scientific computing, ML, plotting, and standard libraries.
---

## Current Status and the v0.15.0 Plan

Following ADR 0317's transition to SemVer 0.x, the following milestones are complete:

- **`0.10.0`**: Phase 12–16 language and standard library additions
- **`0.11.0`**: Official installers, LSP, VS Code extension, and workspace caching
- **`0.12.0`**: Native/Wasm optimizations and Runtime ABI v4
- **`0.13.0`**: WasmGC/WASI speedups, BigInt interop, Native static borrow RC elimination, `Array[Struct]` loop specialization, and the Stage 2 Core operational gate
- **`0.14.0` (Completed — Epic #818)**: Cross-target standard library reliability and practicality. Passed all **57/57** required v0.14 Wasm matrix entries (zero automatic fallbacks, zero regressions; 1,549/1,819 total rows), Linux x86-64 byte-identical Stage 2 / Stage 3 self-hosted bootstrap (**6,678 / 7,000** Core functions, **16/16** conformance cases agreeing across Stages 0–3), and Native/Wasm performance budget gates. See [ADR 0464](https://github.com/ks250206/shiki-lang/blob/main/specification/0464-v015-js-core-unification-and-core-budget.md) §1 for full release-gate measurements.
- **`0.14.1`** improved performance and consistency across targets in the standard library, compiler, and runtime.
- **`0.14.2`** extended scientific computing and data formats on JavaScript and WasmGC, added postfix `.await` and trait effect parameters, and sped up startup, `shiki check`, and SQLite.

### Planned for `0.14.3`

This release is planned to improve the core of scientific computing ([ADR 0471](https://github.com/ks250206/shiki-lang/blob/main/specification/0471-closure-lifetime-library-inlining-and-pivot-scales.md), [ADR 0486](https://github.com/ks250206/shiki-lang/blob/main/specification/0486-native-fma-row-updates-and-scale-free-rank.md)) and small values in loops ([ADR 0482](https://github.com/ks250206/shiki-lang/blob/main/specification/0482-prelude-inlining-carried-records-and-scalar-facts.md)).

- On Native, axis reductions in `std.numpy` and `np.map` become 16 to 30 times faster.
- Wasm-GC, WASI, and the Core VM of the interpreter no longer stop after a program has made 65,536 closures.
- `linalg.det` and related functions no longer depend on the units of rows and columns when they test for a singular matrix. `solve`, `inverse` and `lu` of `Tensor` no longer depend on the units of columns (the unknowns).
- Small prelude methods such as `.abs()`, `.min(y)`, and the `.map(f)` of an `Option` run without a call on Native and Wasm-GC. On Native, loops of these methods become 1.8 to 39 times faster.
- A loop that updates a small struct or tuple no longer allocates it in each iteration. Such loops become 34 to 38 times faster on Native, 3 to 5 times on JavaScript, and about 1.2 times on Wasm-GC.
- On Wasm-GC and WASI, updating an array inside a `mut` record parameter and updating `a[i][j]` no longer copy the array on each write, so such loops take linear time. Integer code, small functions and `Map.insert` get shorter code ([ADR 0372](https://github.com/ks250206/shiki-lang/blob/main/specification/0372-wasm-gc-and-size-optimizations.md)).
- On JavaScript, methods of `Array`, `Map`, `Option` and other known types are called directly.
- `--target js` supports methods with a `Codec` bound, tells same-named types of different modules apart, and skips generic `pub fn`s with a warning.
- On Native, `mul_add` and `c[i][j] += x` in a loop become tens of times faster or more, and `exp2` about three times faster.
- On Native, updating an array taken out of a record copies less often. `--explain` also reports copies caused by a shared array element.
- Updates of a `Map` with text keys become 4 times faster on Native, and 4 to 15 times faster on WASI and Wasm-GC ([ADR 0477](https://github.com/ks250206/shiki-lang/blob/main/specification/0477-wasm-map-tree-and-hash-table.md), [ADR 0480](https://github.com/ks250206/shiki-lang/blob/main/specification/0480-native-packed-map-rows-and-small-prelude-calls.md)).
- On WASI, `std.exact.BigInt` adds, subtracts, and multiplies or divides by one word without a call to the provider ([ADR 0479](https://github.com/ks250206/shiki-lang/blob/main/specification/0479-wasi-bigint-guest-words.md)).

### Next Milestone: `0.15.0` ([ADR 0464](https://github.com/ks250206/shiki-lang/blob/main/specification/0464-v015-js-core-unification-and-core-budget.md))

1. **Stage 2 Core function budget reduction (`< 6,200`)**: Before adding JavaScript lowering to Stage 2, bring `core.functions` below **6,200** (at least 479 net removals from 6,678, retaining the 8,192 hard ceiling) by lowering simple length/variant checks before monomorphization, constructing empty maps directly and fusing `map_put`/`map_get`, sharing depth-failure generation and tree metadata projection, and factoring shared walks in `native_formats`, `codec`, and `wasmgc`.
2. **JavaScript Core IR unification & retirement of `lower.rs`**: Once the `< 6,200` budget is met, feed one verified Core IR program to JavaScript code generation for commands, ES modules, TypeScript packages, and benchmarks — closing synchronous gaps (`EnumSet`, codecs, host services), lowering async suspension, handlers, `Task.select`, and typed CLI schemas, and explicitly retiring JS `--pipeline legacy` and `crates/shiki-cli/src/backend/javascript/lower.rs`.
3. **Non-blocking v0.14.0 follow-ups** (ADR 0464 §4): tuning generator fusion `MAX_COPIES` and extending compact `Repr::EnumTag` layouts. The other follow-ups are resolved.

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
