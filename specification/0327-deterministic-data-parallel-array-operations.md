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
host and algebraic effects (SHK-E001). Input elements must be reusable
and Send. Results and captured bindings must be Send (SHK-T007).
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

## Execution and bootstrap

The embedded frontend checks the original source and hands execution
to the host. The host elaborates parsed calls to generic Shiki functions
before the frozen checker sees them. Their ordinary bodies implement the
serial algorithm for JS, JIT, WASI and WasmGC. The host also checks
transferability for early handoffs and explicit Stage 0 commands.

The automatic interpreter and native routes select the evaluator and
the full Rust AOT runtime respectively. Standalone native executables
use the same scoped worker implementation as the evaluator. This avoids
sharing the C runtime heap between threads. Explicit Core-only execution
uses the serial bodies where supported.

Below 512 elements, on a single CPU, or inside an array worker, execute
locally. Otherwise split contiguous whole blocks among the smaller of
available CPUs and the block count. Each worker owns its output and
evaluation state. Join ranges in input order and run the upper tree on
the caller. If thread creation fails, execute that range locally.
