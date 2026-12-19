# 0270 — Rust and WASI code generation from verified Core IR

- **Status** Accepted
- **Date** 2026-12-19
- **Tracks** [#469](https://github.com/ks250206/shiki-lang/issues/469) in [#455](https://github.com/ks250206/shiki-lang/issues/455), Phase 1c
- **Builds on** ADRs 0261–0269

## Decision

For native and WASI command programs, lower the reachable instances rooted at
`main` or `@::main` and verify the resulting program. Only `ir::Verified`
can construct the emitter. Keep the v1 dump, self-host reader and verifier
unchanged. The current entry subset takes no arguments and returns Unit, Int
or Bool. HIR construction still checks the source program before reachability
specialization. An unsupported source feature can therefore exclude a program
even when the unsupported body is never called.

The CLI decides once, before starting rustc or executing any user code.
Strict Core reports SHK-B001 at the unsupported span. Auto records
`core_unsupported` and calls the existing legacy lowerer. Explicit legacy
bypasses Core. Bindings and MIR stay on the legacy route. A compile failure
or runtime trap after selection is final. The generated crate uses the direct
runtime's ABI version, source lookup, stack setup, formatting and WASI depth
export. It goes through the existing standalone compiler, native artifact
cache and Node WASI runner. Legacy programs retain direct specialization and
the linked runtime library. The Core subset has synchronous Console effects
and no asynchronous cancellation token.

## Representation and control flow

- Each closed function gets a Rust function. Int, Bool and Unit use `i64`,
  `bool` and `()`. Option, Result and tuples use Rust equivalents. User ADTs
  use generated structs and enums with declaration-indexed fields. Shapes
  with at most four scalar fields per constructor stay inline. Larger,
  generic-payload and recursive shapes use shared ownership to bound stack
  growth and break cycles. Console uses Shiki names and quotes nested strings.
- Arrays use `Rc<Vec<T>>` and text uses `Rc<str>`. A view holds the owner and
  two offsets and dereferences to a borrowed slice or string. String ranges
  count Unicode scalar values and convert to byte offsets after checking the
  range. Array writes and pushes consume a last-use slot when possible and
  call `Rc::make_mut`. The VM and emitter share backward liveness including
  handler successors. A view or another live owner forces a copy.
- Static methods call closed functions directly. Lifted functions receive
  capture tuples. Function values wrap typed Rust closures. A dynamic value
  keeps its printable receiver and a tuple of typed method closures with
  bound receivers in declaration-slot order.
- A program counter selects one block per step. Typed slots are initialized
  by entry arguments, instructions and incoming edges. Tuple assignment
  evaluates all sources before writing the destination parameters, including
  on swap cycles. A switch matches a native enum and prepends its payload
  bindings to explicit arguments. Core already encodes guards, early exits,
  contracts and the order of cleanup blocks.
- Each step returns a result. On failure the current block's unwind edge
  receives control with the first fault pending. Resume propagates it.
  A second trap during cleanup cannot overwrite the initial diagnostic.
  Checked arithmetic separates zero divisors from signed overflow. Bounds
  errors use the instruction span. Depth checks use the callee definition
  for direct calls and the application site for closures. The CLI receives
  bounded frames alongside the raw file and UTF-8 byte range. Standalone
  artifacts keep path, line and column diagnostics.

## Verification

Run from the repository root with the wasm32-wasip1 and
wasm32-unknown-unknown Rust targets installed.

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo check --workspace --all-targets
cargo check -p shiki-interpreter --target wasm32-unknown-unknown
cargo test -p shiki-interpreter --test ir_phase1c --test guide
cargo test -p shiki-cli --test suite pipeline_fallback
cargo test -p shiki-cli --test core_rust_wasi --test selfhost_ir
python3 -B scripts/test_conformance_fallback.py
cargo build -p shiki-cli --bin shiki --release
python3 -B scripts/conformance.py --cli target/release/shiki --backends-only > /tmp/shiki-469.json
SHIKI_BACKEND_REPORT=/tmp/shiki-469.json node --test --test-name-pattern='backend oracle' docs/scripts/links.test.mjs
cargo test --release -p shiki-cli --test core_rust_wasi measure_codegen -- --ignored --nocapture
```

Four registered cases on interpreter, native and WASI give 12 strict Core
runs. Auto must select Core for each and legacy must agree byte for byte.
The two Phase 1c fixtures combine dispatch, generic bounds, swap loops,
guards, views, propagation and contracts, and check cleanup before a
precondition failure. The separate CLI tests cover recursive values,
aliasing, cleanup traps, explicit backtraces and artifact preservation.
All four targets including JS reject the unsupported probe and detect the
forced fallback. The broader differential suite accounts for 56 runs.

## Measurements

Apple M4 Max, macOS 27.2.1, rustc 1.100.0, Node 26.13.0. Each pair is
legacy → Core. Bytes count the entire generated Rust unit with an empty
source table, including embedded runtime code even where the CLI can link
a cached library. Build time is the median of three release CLI builds
to fresh paths after one warm-up, including WASI validation. Run time is
the median of seven separate launches of the resulting artifact, including
process startup and, for WASI, Node instantiation. The harness checks stdout
across both pipelines and both targets. These local timings include system
noise and do not isolate instruction throughput.

| Workload | Target | Rust bytes | Build ms | Run ms |
| --- | --- | ---: | ---: | ---: |
| recursion | native | 95242 → 14898 | 331.4 → 375.5 | 20.84 → 10.54 |
| recursion | wasm | 95242 → 14898 | 299.8 → 311.9 | 62.16 → 48.43 |
| match | native | 95652 → 17111 | 393.7 → 395.1 | 5.30 → 5.22 |
| match | wasm | 95652 → 17111 | 311.8 → 315.0 | 37.76 → 39.67 |
| view | native | 797437 → 16150 | 502.0 → 386.7 | 6.08 → 6.02 |
| view | wasm | 797492 → 16150 | 396.5 → 331.1 | 45.26 → 44.74 |
| dispatch | native | 797699 → 17047 | 500.6 → 333.1 | 12.64 → 2.86 |
| dispatch | wasm | 797754 → 17047 | 373.5 → 312.4 | 54.96 → 39.18 |

The recursion case computes fib(30). The other cases each run 100,000
iterations with a guarded enum match, slice indexing, or a captured closure
and dynamic method. The largest runtime improvement here was native
dispatch. The WASI match took 1.91 ms longer. Recursion compiled more
slowly on both targets. The small differences for views and native match
are within the variation seen across repeated local runs. Keep both
generators for feature comparisons and regression analysis.
