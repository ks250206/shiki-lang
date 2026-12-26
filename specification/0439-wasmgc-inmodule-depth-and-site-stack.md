# 0439 — WasmGC call depth and source sites inside the module

Accepted 2026-12-27 for [#805](https://github.com/ks250206/shiki-lang/issues/805).
Extends [ADR 0432](0432-wasmgc-clock-and-async.md).

## Decision

The [self-hosted emitter](../compiler/wasmgc.shiki) and the
[Rust emitter](../crates/shiki-interpreter/src/wasmgc/emit.rs) use the same
WasmGC layout. Previously each ordinary call crossed into JavaScript to
push the caller's source site, query the depth at callee entry and pop
the site on return. All three operations now run in Wasm. Host operations
such as printing keep their existing imports.

| Private global | Meaning |
| --- | --- |
| 0 | Mutable `i32` depth, also the length of the live prefix |
| 1 | Immutable non-null reference to an array of 10,000 mutable `i32` site IDs |
| 2 | Mutable `i32` indicating an active entry, including during a nested sleep |
| 3–6 | Remaining engine bytes, helper failure site, cleanup floor and configured `__shiki_stack` budget |

The array costs 40,000 payload bytes per instance. A constant expression
allocates it once. Lowering the depth drops all later sites in constant time.
Only integers occupy the unused suffix. The module has no new linear memory.
WASI Preview 1, Preview 2 and component libraries keep the depth word at
offset 24 and their existing function and global indices.

The caller pushes before dispatch. With `main` at depth zero the last
valid push writes slot 9,999. The callee sees 10,000 and reports `SHK-R005`
with its own location, or its caller's location for a lifted function.
An unsigned capacity check before every store also routes an unexpected
further push to the depth diagnostic. A successful call pops once.
Forwarding adapters use tail transfers without another logical push.
A self-tail loop records every logical call for the backtrace and checks
the same limit. It restores the saved entry depth once when it returns.
These logical calls do not charge additional engine frames.

## Traps, entry and suspension

The [portable host](../crates/shiki-cli/src/backend/wasmgc/host.mjs)
implements `shiki:host.enter(active)` once per exported entry. It rejects
re-entry and raw timer calls before the guest changes any state. The guest
resets depth and byte budgets on admission. Old binaries can still import
`shiki:host.frame` and use the original JavaScript stack. Custom hosts
linking new modules must provide `enter(i32) -> i32`, prevent live
re-entry and return zero on admission.

On the first failure the trap import calls `__shiki_site(i)` until it
returns −1 or the maximum depth is reached. The accessor returns −1 for
any index outside the live prefix. The host resolves the IDs against
`shiki.sites`, reverses them and applies the existing diagnostic formatting
before any cleanup can overwrite the sites. A cleanup restores its saved
depth and byte budget. A later failure cannot replace the original report.
For catchable exceptions, including cancellation, the outer
`catch_all_ref` clears depth and the active flag before `throw_ref`
rethrows the original exception.

An engine trap such as a foreign Wasm `unreachable` or a V8 stack
overflow can bypass that handler. The guest's active flag can therefore
outlive an invocation. Synchronous re-entry is possible only inside a
host callback. The portable host counts nested import calls, including
caller-supplied functions, and decrements the count in `finally`.
The managed driver keeps `running` set across JSPI waits and admits
only its own start or resume. A live callback or a competing driver
causes `SHK-B002` before any guest state changes.

Once both have unwound, a set active flag is stale. The host accepts a
fresh entry and the module clears its depth and restores the byte budgets
before executing the program. Until that reset, the bound instance's
`__shiki_site` view returns −1 while idle and during custom admission.
The underlying Wasm globals remain private. The host keeps the original
exports for trap capture and JSPI.

The [executor](../compiler/wasm_tasks.shiki) restores the caller's depth
after each poll, including a failed or cancelled poll. A failed task keeps
its copied report until it is selected or discarded. A root timer yields
outside user frames. Its private token survives rethrow and stored sibling
faults survive the next entry. A new invocation discards old faults.
A nested JSPI wait keeps the live prefix intact. The host still caps the
whole promising entry at 768 KiB before reserving 128 KiB for callbacks
and 32 KiB for cleanup, leaving at most 608 KiB for guest frames. Ordinary
entries retain the calling thread's budget. The byte guard can fire before
the logical limit on either stack.

## Measurements

On Linux x86-64 with Node 26.15.1 (V8 14.6.202.34-node.59), one
instrumented `tak` invocation produced `7` on both builds. Before the
change it made 206,735 calls to `frame`, including the entry reset.
Afterwards it made one call to `enter` and no calls to `frame`. Both
versions made two calls to `print`. The timings below exclude instrumentation
and predate the host-side recovery guard for engine traps.

We used the [#802 harness](../scripts/bench_wasm_cross.py) for V8 only.
The unmodified Stage 1 compiler from `3a440009` produced the before
modules via the standalone CLI route with the corresponding JS host.
All 15 module sizes and output digests matched the published Stage 2
[local](../benchmarks/wasm/baseline/linux-x86_64-cross.json) and
[external](../benchmarks/wasm/baseline/linux-x86_64-external.json)
baselines. The new standalone Stage 2 produced the after modules.

We alternated the order of the two versions by round on the same set of
three logical CPUs. Local cases used three rounds of ten warmups and
twenty timed calls. External cases used two rounds of one warmup and two
timed calls. Each round used fresh Node processes for cold and warm runs.
The table reports median steady time and the ratio of before to after.
Other tests shared the machine. Small differences, especially across four
external samples, should be treated as noise until replicated.

| Case | Before (ms) | After (ms) | Speedup | Module Δ (bytes) |
| --- | ---: | ---: | ---: | ---: |
| `tak` | 2.2433 | 0.1666 | 13.46× | +118 |
| `strings` | 0.2126 | 0.1698 | 1.25× | +79 |
| `adt` | 0.5034 | 0.1316 | 3.83× | +46 |
| `map` | 5.2063 | 1.1851 | 4.39× | -15 |
| `bigint` | 7.6671 | 4.0925 | 1.87× | -52 |
| `db` | 1.5283 | 0.5083 | 3.01× | -1216 |
| `wasm/wasm_micro` | 148.6368 | 65.2009 | 2.28× | +24 |
| `scimark/scimark` | 15253.7341 | 14462.4648 | 1.05× | -63 |
| `scimark/julia_micro` | 248.1220 | 227.7830 | 1.09× | -125 |
| `adbench/adbench` | 7.6557 | 6.7393 | 1.14× | -212 |
| `clbg/fasta` | 18.2871 | 17.4456 | 1.05× | +10 |
| `clbg/reverse_complement` | 37.1285 | 29.1352 | 1.27× | -125 |
| `clbg/k_nucleotide` | 1420.5894 | 535.6485 | 2.65× | -291 |
| `clbg/regex_redux` | 133.8386 | 56.9814 | 2.35× | -133 |
| `db-benchmark/db_benchmark` | 2805.9379 | 2212.9374 | 1.27× | -1657 |

SciMark adjusts its workload to elapsed time. Its table row compares
durations only. The two composite scores per version fell from 675.90
and 529.25 to 608.18 and 458.70 MFLOPS (median 602.58 to 533.44, or
0.89×). The reviewer's four alternating runs on an idle machine measured
996.9 and 1,002.6 MFLOPS respectively. The drop under shared load did
not reproduce. These samples support neither a sustained throughput
loss nor a gain.

All 15 output digests matched. Local stdout matched the interpreter
byte for byte on every call. The external suite used the pinned
`benchmarks-shiki` revision `5c9e6c6` and its expected files. A separate
comparison of raw output found identical bytes for `wasm_micro`. For the
other eight programs the bytes matched after masking just the printed
times, rates and timing ratios. The checkout has no `binary_trees`,
`n_body`, `spectral_norm` or `fannkuch_redux`. The harness excludes
`pidigits` (timeout, #807) and `1brc` (filesystem and arguments).

## Size budgets

The three helper bodies, array initializer, entry guard and inspection
export have a fixed cost. Shorter depth reads, pops and restores offset
it as more calls are emitted. Across the ten local direct WasmGC modules
the total fell from 197,730 to 197,190 bytes. The smallest module grew
from 456 to 597 bytes. The largest, `db`, shrank by 1,216 bytes. The
portable host with dependencies grew from 946,429 to 949,599 bytes
(+3,170), including legacy support and recovery from engine traps.

The [size gate](../benchmarks/wasm/budgets.json) checks module totals
and sections. Host bytes are reported separately. We refreshed the
measured WasmGC sizes and sections, retaining the existing 64-byte or
1% tolerance, 1 MiB ceiling, routes, refusals and WASI budgets. The old
`strings` budget was 7,446 bytes, 66 above the measured 7,380. The table
uses the measured size for its delta.

The live `bench_wasm.py --check` verified all 31 direct outputs and
the two expected HTTP refusals.
A separate before/after build of every supported local WASI case gave
byte-identical artifacts for all ten Preview 1 and eleven Preview 2
modules, including the HTTP component.
