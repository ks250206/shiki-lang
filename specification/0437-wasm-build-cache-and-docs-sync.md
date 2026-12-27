# ADR 0437 — Wasm build cache and target guides

[Issue #808](https://github.com/ks250206/shiki-lang/issues/808), 2026-12-27.
Applies to direct `wasm`, `wasip2` and `wasm-gc` programs. The shared
emitter and all runtime, Slot and provider ABIs stay unchanged.

## Where build time went

[ADR 0372](0372-wasm-gc-and-size-optimizations.md) measured builds with
the cache disabled. The base revision already cached generated guest
modules. A miss could still parse and check nearly the entire compute
library to implement one string method.

For attribution, a separate instrumented Stage 1 build timestamped calls
around gathering, graph lookup, prelude construction, resolution, inference,
generation and the artifact service. These are individual cold Preview 2
samples in milliseconds from the first host callback, rounded independently.

| Phase | strings | http |
| --- | ---: | ---: |
| Identity and source discovery | 128 | 403 |
| Routing and graph key | <1 | 172 |
| Initial check, host preparation and first generation attempt | 16 | 518 |
| Construct Wasm prelude text | 7 | 9 |
| Load, parse and resolve package with prelude | 1,733 | 2,447 |
| Check and adapt | 430 | 744 |
| Generate guest and encode hex | 181 | 206 |
| Decode, validate, assemble component and publish | 3 | 5 |

A warm HTTP build spent 407 ms between gathering and graph lookup.
The dynamic declarations in `std.octets` triggered package-wide resolution
even with all import lists cached. The Preview 2 adapter is already partly
assembled at CLI build time. Caching a final component would save little
here and would require tracking the current adapter, linked providers and
policy in a second artifact key.

## Decision

Keep the initial attempt without a compute prelude for ordinary programs.
On a prelude retry, [the driver](../compiler/cli.shiki) first constructs
the same restricted-width, target-specific library as before.
[The host](../crates/shiki-cli/src/compiler_host/wasm_prelude.rs) indexes
its top-level functions, keeps potential method overloads and implicit
helpers, then follows transitive references. Only sealed library text is
eligible. Retained definitions keep their original order, byte positions
and line numbers. The smaller package must check and generate successfully.
Assertions, arithmetic operators, indexing, collection iteration and
formatting can call helpers that have no matching method in user source.
The selector keeps those implicit roots whenever present. A test scans
[lowering](../compiler/lower.shiki) for literal prelude lookups, including
optional branches where missing a helper could silently change the result.

The selector cannot infer every dynamically constructed name, such as
a conversion between two numeric widths, or every helper introduced by
a rewrite. If selection is unavailable or the smaller program fails to
check or generate, the driver retries the original target library with
the reachable basic functions, then with all basic functions. The original
attempts supply the final diagnostic. The numeric path that needs a
prelude from its first check retains its existing selection.

[Incremental checking](../compiler/incremental.shiki) stores type tables
for the selected prelude under the same interface and declaration rules
as other modules. A graph hit skips the prelude altogether. A second entry
records that a dynamic package required no special Stage 2 routing. It is
specific to the complete graph, since another file can shadow a declaration.
Every invocation still discovers imports and reads current sources.

## Identity and publication

[The existing cache](../crates/shiki-cli/src/incremental.rs) uses
length-prefixed SHA-256 fields. The producer identity covers the version,
host target, ABI generation, executable bytes (including compiled-in
compute sources and features), companion compiler library when present,
shared, basic, complex and parallel preludes, JavaScript runtime and
environment settings including the optimization switches and WasmGC
string mode. Streaming the executable avoids allocating a second copy.
Graph keys include the action, backend, profile, target environment,
resolved pipeline, optimization and debug settings, ordered module keys,
file names, exact sources including bundled modules, and debug paths when
enabled. The module cache also includes the table schema, exact module
text and dependency interfaces. Fault injection bypasses graph reuse.

The cached Wasm value is the unlinked guest. The current host processes
it again, including provider selection, Preview 2 adapter construction,
validation and publication. External reactor and policy bytes therefore
never come from an earlier link. Ordinary WasmGC builds write only the
module. The runner materializes its embedded `host.mjs` separately.

Entries live in the private `stage2-v1` directory under `SHIKI_CACHE_DIR`,
then `SHIKI_BUILD_CACHE`, then the platform cache (including
`$XDG_CACHE_HOME/shiki` on Unix). A temporary file in that directory holds
a checksum of the key and payload followed by the payload. Atomic rename
publishes a complete entry even with competing writers. Missing, truncated,
stale or checksum-invalid data is a miss. Wasm graph reads also check the
record layout before splitting it. Storage failures are nonfatal.
`--no-cache` and `SHIKI_NO_CACHE=1` bypass reads and writes while keeping
the same prelude selection. Policy builds bypass the cache as before.

## Measurements

Linux x86-64, shared machine, release CLI and release Stage 1 driver on
both revisions, as in ADR 0372. The CLI's `build --release` option applies
to native builds. For Wasm the command was
`shiki build NAME.shiki --target TARGET --pipeline core -o out.wasm`
with the external driver selected by `SHIKI_STAGE2_BIN`. Each invocation
used a new process with pipeline and cache tracing. Cold means a fresh
`SHIKI_CACHE_DIR`, warm means a repeat after removing only the output.
The OS file cache was left alone. Times include process startup and output
publication. Values are median wall milliseconds over three pairs, rounded
to the nearest millisecond. The base was `f9026036`.
The updated measurements include the expanded set of implicit roots.
They predate the final aliases for sorting, iterator limits and FFT calls.
Concurrent builds on the shared machine can affect these timings.

| Input | Target | Cold before | Cold after | Warm before | Warm after |
| --- | --- | ---: | ---: | ---: | ---: |
| [strings](../benchmarks/wasm/strings.shiki) | wasm | 2,381 | 723 | 141 | 109 |
| strings | wasip2 | 2,317 | 770 | 134 | 120 |
| strings | wasm-gc | 2,323 | 799 | 130 | 124 |
| [http](../benchmarks/wasm/http.shiki) | wasip2 | 4,258 | 3,728 | 508 | 138 |
| compute | wasm | 2,483 | 1,345 | 124 | 119 |
| compute | wasip2 | 2,433 | 921 | 134 | 116 |
| compute | wasm-gc | 2,445 | 908 | 130 | 110 |

The compute probe was `fn main() effects { Console } { println((0.5).exp_m1()) }`.
The HTTP proxy requires Preview 2. Single cold/warm attempts on Preview 1
returned `SHK-B001` in 8,439/4,747 ms before and 10,734/6,047 ms after.
Preview 1 writes the guest graph entry before the linker rejects the
network imports. A hit reuses the guest and repeats that check, producing
the same diagnostic bytes as `--no-cache`. WasmGC rejected the missing
program root with the same diagnostic code in 2,208/2,182 ms before and
4,087/2,925 ms after. It fails during generation, before writing a guest
graph entry. Neither target publishes an output file.

All seven emitted modules matched byte for byte across revisions, cold
and warm runs and an additional `--no-cache` invocation. For `strings`
under `run --target wasm-gc`, the module, the runner's copy of `host.mjs`
and stdout also matched between cold, warm and bypass runs. The tests
check skipped work via the graph and module traces, avoiding timing
thresholds on shared machines.

The Stage 2 capture contained 6,566 Core functions (limit 8,192).
The [integration tests](../crates/shiki-cli/tests/selfhost_incremental.rs)
use separate processes to check concurrent Preview 2 publication, graph
and prelude reuse, corruption recovery, source and flag changes, cache
location and bypass. They also compare the selected prelude with the
original retry on an uncached build and check exact Preview 1 link
diagnostics. The [unit tests](../crates/shiki-cli/src/incremental.rs)
change the version and both producer files independently.

## Documentation

Both language editions now describe when array growth and ASCII prefix
indexing apply ([ADR 0427](0427-wasm-linear-array-growth-and-char-offset.md)),
the WASI BigInt wire representation
([ADR 0431](0431-bigint-direct-abi-and-wasi-transfer.md)), and WasmGC host
timers and clock permissions ([ADR 0432](0432-wasmgc-clock-and-async.md)).
The build guides distinguish a cached guest from the published component
and the runner's ES host.
