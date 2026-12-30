# ADR 0327 — Deterministic parallel array operations

Phase 8.3, issue #444. This extends the scoped worker model of ADR 0243
to synchronous computations.

## API and checking

| Method on `Array[T]` | Equivalent call | Result |
| --- | --- | --- |
| `xs.par_map(f)` | `Parallel.map(xs, f)` | `Array[U]` for `f: fn(T) -> U` |
| `xs.par_filter(p)` | `Parallel.filter(xs, p)` | `Array[T]` for `p: fn(T) -> Bool` |
| `xs.par_reduce(init, op)` | `Parallel.reduce(xs, init, op)` | `T` for `init: T` and `op: fn(T, T) -> T` |

Each operation has the empty effect row. A function item or inline
closure must be synchronous and pure. The usual callback checker rejects
host and algebraic effects (SHK-E001) and unconsumed async calls (SHK-E002).
Input elements, results and captured bindings must be Send (SHK-T007)
and reusable (SHK-T013 for affine values). Generic parameters are
inherently reusable and require a Send bound for transfer.
Capture checks use resolved declarations, so a shadowing parameter does
not capture its namesake. A local function value lacks a static witness
for its environment and is conservatively rejected. There is no async
variant or parallel iteration for side effects.

## Observable order

Map preserves every position. Filter preserves the relative order of
survivors. Reduction has the following evaluation order, even for one
worker, small inputs and non-associative operations.

1. Divide the input at multiples of 256, starting at zero. Left-fold each
   nonempty block starting with its first element, without inserting init.
2. Combine adjacent partials from left to right at each level. Carry an
   odd last partial up unchanged. Repeat until one root remains.
3. Return `op(init, root)` or, for empty input, return init without calling op.

For 513 inputs with block results A, B, C, the result is
`op(init, op(op(A, B), C))`. For a singleton x it is `op(init, x)`.
Changing the block size changes language semantics. The tree fixes
operand order for strings and floating-point arithmetic. It cannot
remove differences internal to a callback or extend a target's supported
types (for example the current JIT excludes F64).

On failure, report the original callback trap for the smallest failing
input index. A leaf fold is indexed by its right operand. All leaves
precede internal pairs, which follow level order, then the root call.
Workers stop at their own first error and never cancel an earlier
range. Scoped joins finish before propagation. A trap retains its code
and source site. There is no extra index field in the diagnostic.

## Core IR and bootstrap

Phase 7 compilers build and run these operations without invoking
`rustc` or Cargo. The embedded and standalone Stage 2 frontends check
both spellings, resolve the receiver type and specialize the generic
functions in the hidden Core prelude. The frozen Stage 0 frontend uses
the same signatures and bodies. Its adapter normalizes namespace calls
in the parsed tree and keeps user source bytes and spans intact. Methods
on other types retain their own definitions and effects.

The Core calls `array_par_map`, `array_par_filter` and
`array_par_partials` each take an array and a pure callback and return
an ordered array. `array_par_reduce` calls the partials kernel and runs
the upper tree on the caller. The JIT, Core JavaScript, direct WASI
and WasmGC emitters execute these bodies serially. The host JavaScript
runtime implements the same order. All six targets, including the
interpreter and native executables, use the same 256-element leaves,
pairing, final application of init and ordering of failures.

## Worker execution

The interpreter uses scoped Rust threads with independent evaluator
state. The native Cranelift object calls `shiki_rt_parallel` with a
pointer to the specialized kernel. An import of that symbol enables
`SHIKI_PARALLEL` in the C runtime and the pthread link flag on Linux.
The compiler bootstrap uses the ordinary non-parallel linker arguments.

The interpreter runs fewer than 512 elements, a single CPU, nested
operations, a shared fuel budget and effect handlers serially. Otherwise
it assigns contiguous ranges of whole blocks to at most 64 workers. The
native scheduler measures instead, see "Native granularity".

Native workers use POSIX threads on Unix and `_beginthreadex` on Windows. Each has its own runtime Context,
frame chain, mutable argument slots, counters and thread-local diagnostic
state. Immutable payloads are pinned by atomic reference counts. Updates
use copy-on-write. The parent retains the ordered results after joining.

A worker records the first trap code, source site, frame snapshot and
an owned copy of its message. Compiled cleanup edges release each frame
as the failure status returns normally to the worker. Workers
never terminate the process on a callback failure. After all joins,
the caller transfers the first failing range's diagnostic in input order
and releases every other result and trap. Thus a later range that
finishes first cannot hide an earlier failure.

## Worker input windows (Phase 13.3a, issue #608)

A native worker reads its range of the caller's array in place when the
representation stores element `i` as the lane at `ptr + i × stride` and
keeps no per-element state elsewhere. These are dense `Int`, `Bool`, `F64`
(wide, compressed and `F32` lanes), packed `Complex`, plain Slot arrays
(any element kind, including nested and shared values), existing views
with a nonzero base and byte views. The worker root then holds a copy of
the caller's Slot with one retained reference to the true owner, `ptr`
advanced by `start × stride` and `len` set to the range length. Kind,
owner, descriptor, inner tag and depth stay those of the source. The
runtime never writes the parent Header (`len`, `fields`, `capacity`,
`stride`, `descriptor` or `depth`), only its atomic reference count.

Array elements are decoded by the address of a private runtime
descriptor. A Slot array keeps its literal site's descriptor (or none),
so any other descriptor with Slot stride is a plain Slot array. Numeric
options and text selections read side tables relative to the owner base,
and text options change the element kind. They, like records, maps,
tensors and unknown lane descriptors, keep the previous logical copy:
one Slot array per range, retaining each element.

A window is never unique while its worker runs: the caller and the worker
root each hold a reference (a borrowed caller slot is pinned by its own
owner). Every in-place update path in a kernel requires a unique owner,
so pushing to or setting an element of the input copies it first, also
for the first range whose `ptr` equals the owner's `fields`. The caller's
array is unchanged afterwards. Execution without a scheduler (one CPU,
or too few elements for two ranges) passes the caller's Slot unchanged, so a kernel sees the same
representation with or without workers.

Both forms share one release rule. Each prepared root owns its input
(window or copy) and callback slot. After a failed preparation, failed
spawns that ran on the caller, worker traps or a failed result
allocation, the caller releases every prepared root once, on its own
thread, after all joins. The first failing range in input order still
supplies the diagnostic. ABI v3, Slot v3 and the kernel signature are
unchanged.

With `SHIKI_NATIVE_COUNTS=1`, each split call also prints
`parallel_input=window|copy input_allocs=N input_bytes=B` after
`parallel_workers=N parts=P`. N includes the caller. A window reports zero allocations and bytes.
`crates/shiki-rt/tests/parallel.c` checks every representation, tails of
511 to 65,536 elements, CoW of a shared input, earliest-range traps with
some or all spawns failing and allocation failures during preparation or
in workers. Its ignored companion test runs the harness under
AddressSanitizer, UBSan and ThreadSanitizer.

## Native granularity (Phase 14.2c, issue #614)

A length says nothing about the cost of a callback. The former rule, one
thread per CPU from 512 elements on, made light callbacks 10 to 30 times
slower and left 511 slow elements on one thread. The native scheduler now
measures. ADR 0352 has the measurements and the rejected alternatives.

**Starting threads.** The caller is the first worker. It computes growing
ranges, eight times longer each time, and derives nanoseconds per element
from each range that took at least 5 µs. With `T` nanoseconds of work
ahead it extends to `w` threads while `w² × 10 µs ≤ T`: starting `w` threads
costs about `w` grains of 10 µs and saves all but `T / w`. Light or short
inputs therefore never leave the calling thread. A reduction first folds
8 elements and discards the result, which a pure callback permits, so that
a leaf of slow elements does not run alone.
`SHIKI_DATA_GRAIN_NS` replaces the 10 µs. The value 0 splits at once and
exists for tests. Anything but a decimal number in range is ignored.

**Ranges.** Threads claim ranges in ascending order from one atomic
counter. A claim is 1/8 of an equal share of what is left, at least 10 µs
of work, so uneven elements and slow cores level out. Map and filter may
be cut at any element. Reduction leaves stay at multiples of 256, which
is language semantics.

**Failures.** A failing range stops further claims. All earlier ranges are
claimed by then and run to their end, so the smallest failing range, and
with it the diagnostic, is the same for any number of threads. A thread
that cannot start, or whose frame cannot be allocated, only means fewer
threads: the others claim its work.

**Results.** Parts with the same dense lanes are copied into dense lanes.
They used to be boxed into 48-byte Slots, which took longer than the
computation of most callbacks. Uniquely owned Slot arrays are moved. A single part is
returned as it is.

**One budget.** par_map, par_filter, par_reduce and Columnar lease helper
threads from one process-wide counter. There are at most
`SHIKI_DATA_THREADS - 1` helpers in the process (default: one per CPU, at
most 64). A lease never waits. Without a free CPU the caller computes
alone, so nested and concurrent operations always progress, and a nested
operation may use CPUs that its outer one leaves idle. ADR 0352 has the
rules for operations inside tasks.

Every thread ends before the operation returns, and its thread-local state
with it. Nothing survives a failure, a cancellation or a call.

## Contiguous rows and tiles (#1041)

Import `std.collections` and call
`collections.par_flat_map_chunks[T: Send](count, size, f)`, where
`f: fn(Int, Int) -> Array[T]`. For example, this computes one output
value for each input pixel, with one callback per row.

```shiki
import std.collections

fn threshold(xs: Array[F64], width: Int) -> Array[Int] {
  collections.par_flat_map_chunks(xs.len(), width, fn(start, end) {
    let mut out: Array[Int] = []
    for i in start..<end {
      out = out.push(if xs[i] >= 0.5 { 1 } else { 0 })
    }
    out
  })
}
```

The callback gets absolute bounds `[start, end)` in `[0, count)`. Starts
are multiples of `size`. The last range may be short. A nonpositive
argument yields an empty array without calling the callback. Results can
have different lengths, including zero. Concatenation follows increasing
start order and the earliest failing range wins. For a tile of several
whole rows use `size = width * rows_per_tile` and advance by one row
inside the callback.

The distributed CLI routes references to this API through the host
checker, including imported modules and calls without SIMD. Direct calls
follow the same effect, Send and reuse rules as `par_map`. The closure
can read the entire image, including neighboring rows. Each callback
owns its result. The implementation
allocates one pair of bounds per chunk, appends each temporary result
into a private flat range buffer and joins those buffers into one
contiguous array. It needs no per-pixel index array or collection of
all the rows. This costs linear copying and avoids shared mutable writes.

The host Native path uses the adaptive scheduler above. The interpreter
applies its 512-element threshold to the number of chunks. JS, WasmGC
and WASI execute the serial collector with the same order. Invoking the
self-hosted compiler outside the CLI bypasses this routing. Its ordinary
generic function has a pure callback and a Send bound on result elements.
It runs serially without the extra capture check.

### Measurements

Run `python3 -B benchmarks/simd/chunks.py` after building the release CLI.
The benchmark uses 128 rows of F64 pixels on Linux x86-64 (Ryzen 7 8745H),
Stage 0 Native Core, `SHIKI_DATA_THREADS=4` and the default grain.
Each cell gives **median milliseconds / allocations / workers**.
Five fresh processes include startup, input generation, the kernel and
printing two observations. A separate run with `SHIKI_NATIVE_COUNTS=full`
supplies the allocation and worker counts and checks reference balance.
The scheduler may choose a different number of workers on each run.

The reference is sequential scalar. Threshold masks at 0.5 must match
exactly. The 3×3 Sobel magnitude has a zero border and must agree within
1e-12 absolute error at every pixel. SIMD handles groups of four adjacent
pixels within a row and uses scalar code at the edges and for the tail.
All four modes passed at every width. The standalone `chunks.shiki`
also checks the same widths at height five on the interpreter, Native,
JS, WasmGC and WASI.

| Kernel | Width | Scalar | Parallel | SIMD | Parallel + SIMD |
|---|---:|---:|---:|---:|---:|
| Threshold | 1 | 0.719 / 4 / 1 | 1.355 / 506 / 4 | 0.965 / 4 / 1 | 1.314 / 498 / 4 |
| Sobel | 1 | 0.959 / 4 / 1 | 0.901 / 270 / 1 | 0.992 / 4 / 1 | 1.039 / 270 / 1 |
| Threshold | 3 | 0.969 / 4 / 1 | 1.265 / 518 / 4 | 0.935 / 4 / 1 | 1.255 / 486 / 4 |
| Sobel | 3 | 0.946 / 4 / 1 | 1.245 / 438 / 4 | 1.023 / 4 / 1 | 0.898 / 498 / 4 |
| Threshold | 4 | 1.002 / 4 / 1 | 1.107 / 496 / 4 | 0.902 / 4 / 1 | 1.304 / 282 / 2 |
| Sobel | 4 | 0.981 / 4 / 1 | 1.334 / 282 / 2 | 0.973 / 4 / 1 | 1.227 / 456 / 4 |
| Threshold | 5 | 0.924 / 4 / 1 | 1.261 / 384 / 4 | 0.721 / 4 / 1 | 1.283 / 408 / 4 |
| Sobel | 5 | 0.942 / 4 / 1 | 1.277 / 424 / 4 | 0.994 / 4 / 1 | 1.301 / 476 / 4 |
| Threshold | 1023 | 4.649 / 4 / 1 | 4.404 / 438 / 4 | 3.692 / 4 / 1 | 4.190 / 444 / 4 |
| Sobel | 1023 | 5.306 / 4 / 1 | 5.112 / 446 / 4 | 6.260 / 4 / 1 | 4.899 / 442 / 4 |
| Threshold | 1024 | 4.532 / 4 / 1 | 4.338 / 438 / 4 | 3.435 / 4 / 1 | 4.384 / 442 / 4 |
| Sobel | 1024 | 5.054 / 4 / 1 | 4.488 / 442 / 4 | 6.366 / 4 / 1 | 5.300 / 440 / 4 |
| Threshold | 1025 | 4.710 / 4 / 1 | 4.470 / 442 / 4 | 3.817 / 4 / 1 | 4.409 / 442 / 4 |
| Sobel | 1025 | 5.020 / 4 / 1 | 4.869 / 442 / 4 | 6.284 / 4 / 1 | 5.198 / 440 / 4 |

At width 1,024 the sequential SIMD threshold was fastest. Parallel Sobel
with scalar lanes was fastest at that width. Thread startup and collecting
the output can outweigh the work saved, especially for narrow images.
