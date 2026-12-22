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

For fewer than 512 elements, on a single CPU or inside an array worker,
execution stays local. Otherwise the scheduler assigns contiguous ranges
of whole blocks to at most 64 workers, bounded by CPU and block counts.
A failed spawn runs its range locally. The interpreter also executes
serially when sharing a fuel budget or an effect handler.

Native workers use POSIX threads on Unix and `_beginthreadex` and
`WaitForMultipleObjects` on Windows. Each has its own runtime Context,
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
array is unchanged afterwards. Serial execution below 512 elements
already passes the caller's Slot unchanged, so a kernel sees the same
representation with or without workers.

Both forms share one release rule. Each prepared root owns its input
(window or copy) and callback slot. After a failed preparation, failed
spawns that ran on the caller, worker traps or a failed result
allocation, the caller releases every prepared root once, on its own
thread, after all joins. The first failing range in input order still
supplies the diagnostic. ABI v3, Slot v3, the kernel signature and the
result concatenation are unchanged.

With `SHIKI_NATIVE_COUNTS=1`, each split call also prints
`parallel_input=window|copy input_allocs=N input_bytes=B` after
`parallel_workers=N`. A window reports zero allocations and bytes.
`crates/shiki-rt/tests/parallel.c` checks every representation, tails of
511 to 65,536 elements, CoW of a shared input, earliest-range traps with
some or all spawns failing and allocation failures during preparation or
in workers. Its ignored companion test runs the harness under
AddressSanitizer, UBSan and ThreadSanitizer.
