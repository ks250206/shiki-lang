# ADR 0442 — Native string fusion and deterministic Once waits

[Issue #804](https://github.com/ks250206/shiki-lang/issues/804), 2026-12-26.
This follows the data generation measurements in
[ADR 0427](0427-wasm-linear-array-growth-and-char-offset.md) and preserves
[Runtime and Slot ABI v4](0433-runtime-abi-v4.md).

## Native text construction

Both ordinary addition of strings and interpolation can produce trees of
Core `Concat` operations. A numeric leaf may be a `ValueText` or `F64Text`
intrinsic, or a call to a prelude function wrapping that intrinsic.
The three key columns of the million-row fact table each use
`"id" + n.to_string()`. Each key used to allocate a numeric string, then
copy its digits into a second string.

The shared [AOT and JIT pass](../crates/shiki-interpreter/src/native_codegen/text.rs)
walks each tree from its root. It follows only single-use definitions in
the same block, counting terminator uses too. It checks the whole body
of a prelude wrapper. User calls, checked arithmetic, other formatting
operations and shared strings remain at their original positions. Even a
folded prelude call keeps its frame entry check at the original span so a
depth error precedes any later side effects. The pass verifies the result
before computing liveness, moves and Slot assignments. The two internal
operations have no serialized Core representation. Bootstrap and AD
lowering keep the original operations.

The existing [value dispatcher](../crates/shiki-rt/c/collections.c) takes
the ordered Slot IDs at opcode 264. It sums byte lengths with overflow
checks and formats numbers in bounded scratch space. Unsigned magnitude
handles the minimum signed integer. Floats use the existing decimal
printer. With one number its bytes survive the length pass. With several,
the printer can recompute digits without allocating any intermediate
strings. UTF-8 strings are copied as complete byte sequences.

A fresh result occupies one allocation including the payload, even beyond
24 bytes. A moved, unique, unborrowed first string covering its full buffer
can grow geometrically, preserving linear accumulation in loops. Any
other operand with the same owner disables that reuse. Growth completes
before the move, so failure leaves the original owner available for cleanup.
The normal allocation and copy counters charge the actual work, including
relocating inline bytes. The source-level `@no_alloc` check still treats
concatenation as allocating. Header, Slot and descriptor sizes stay at
40, 48 and 24 bytes. Provider and host interfaces are unchanged.

## Measurements

Linux x86-64, Ryzen AI MAX+ 395, Rust 1.97.0, release CLI, Native Core,
same cached compiler frontend for parent `fa6a13df` and this change.
Each pair gives the parent first. Run separate counted invocations with
`SHIKI_NATIVE_COUNTS=full`. Requests sum malloc, calloc and realloc.
Outputs matched, frees equalled allocations and releases equalled
allocations plus retains on every counted run.

| Workload | Owner allocations | Heap requests | Bytes copied | Median wall time (ms) |
| --- | ---: | ---: | ---: | ---: |
| db-benchmark generation | 6,000,373 → 3,000,222 | 12,000,901 → 3,000,446 | 29,067,768 → 13,689,826 | 722.11 → 465.22 |
| One million five-part strings | 3,000,000 → 1,000,000 | 7,000,002 → 1,000,002 | 26,666,670 → 12,888,890 | 240.81 → 62.42 |
| [regression/text](../benchmarks/regression/text.shiki) | 53,785 → 45,785 | 69,806 → 45,806 | 91,614 → 53,834 | 7.57 → 6.99 |
| [native/value_text](../benchmarks/native/value_text.shiki) | 65,625 → 61,214 | 68,887 → 64,454 | 101,085 → 77,819 | 9.19 → 9.22 |

Alternate execution order after one warmup per binary, with counters off.
Use nine samples for the first two cases and 31 for the smaller programs.
For [db-benchmark](https://github.com/ks250206/benchmarks-shiki/blob/5c9e6c6da4d38a910867c077eb3c122bca4dc471/db-benchmark/db_benchmark.shiki)
keep the original generators and stop after the two dimension tables.
Replace the clock reads with a start line and the sum of the three row
counts (1,000,150). Measure between the two lines to exclude startup and
teardown. The other timings cover the whole process. The five-part test
sums the byte lengths of `"id" + n.to_string() + ":" + (n % 10).to_string() + "雪"`
for `n` in `0..<1000000`. Generation took 36% less time. The small change
in `value_text` time was within run-to-run variation.

The regression checker accepts lower allocation and copy counts. Both
text cases already exceeded the binary size limits on the parent.
`regression/text` grew from 580,192 to 580,264 bytes (limit 569,381)
and `native/value_text` from 638,216 to 638,288 (limit 632,122).
Applying the same tolerances to the parent measurements yields no new
failures. Budgets are unchanged. The [native budget test](../crates/shiki-cli/tests/selfhost_bench.rs)
checks that building `id42|雪` from a dynamic integer costs one allocation
and eight copied bytes. The [C test](../crates/shiki-rt/tests/text.c)
checks physical requests, aliased operands and failed growth. The
[JIT tests](../crates/shiki-interpreter/tests/native_value_ops.rs) cover
effect and trap order, and the [CLI test](../crates/shiki-cli/tests/selfhost_text.rs)
checks nested interpolation across backends.

## Interpreter deadlock decision

The [Once fixture](../crates/shiki-cli/tests/fixtures/native_sync/once.shiki)
puts the initializer on an empty channel and a sibling on its semaphore.
Both are blocked. Previously each wait independently observed the stable
stall. If the channel wait reported first, unwinding returned the permit
and advanced the progress generation. The sibling could then acquire it,
run another initializer and return `Ok(2)`. The other order produced the
two expected deadlock errors. The parent interpreter reproduced the
unexpected result 4 times in 100 release runs (eight concurrent processes)
and 4 times in 48 debug runs (six concurrent processes).

[Waits](../crates/shiki-interpreter/src/host.rs) now gives registered waits
a shared decision for their generation. At the existing debounce deadline
the detector rechecks the generation and blocked count under the state lock,
publishes the decision, advances the generation and wakes peers.
[Channel and semaphore waits](../crates/shiki-interpreter/src/host/sync.rs)
observe that decision even if cleanup has made a permit available by the
time they resume. A stale registration retries. A new wait gets a fresh
decision. Cancellation, real timers and same-task re-entry keep their
existing handling. No scheduling delay was added.

The unit test forces the owner to finish before the sibling checks its
decision, then checks a retry. The CLI test
`once_initialization_edges_across_targets` passed 100 consecutive invocations
in each of debug, release and Rust ThreadSanitizer builds with five
concurrent test processes using the Rust frontend. The interpreter Once
test also passed under ThreadSanitizer. A separate run through the cached
self-hosted frontend targeting Wasm timed out at the recursive select with
a sleeping sibling on both revisions, before reaching the two blocked tasks.
