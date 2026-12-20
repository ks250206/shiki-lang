# ADR 0336 — Direct Canonical ABI generation for Shiki libraries

Accepted for #548. This extends the boundary types in ADR 0330 and uses the
Wasm emitter shared with the command targets in ADRs 0311 and 0335.

## Outputs and ownership

The entry module's public, synchronous, pure, non-generic functions define
`package shiki:library`, `world library`. Imported functions, generated
constructors and tests stay private. The distributed CLI accepts these builds
offline without Cargo, rustc, rustup, a Rust Wasm target or a linker.

| Target | Published files | Consumer |
| --- | --- | --- |
| `wit` | Resolved WIT | Bindings generators |
| `component` | A validated WebAssembly Component | A Component Model host such as Wasmtime 51 |
| `browser` | ES loader and content-addressed Core Wasm | A browser or Node.js 24+ |

The [Shiki compiler](../compiler/component.shiki) walks the checked signatures
once for WIT, keeping the original JS keys alongside their kebab-case names.
It preserves source distinctions that disappear in WIT, including list versus
set and the three types carried by `f32`. Stage 2 collects all method overloads
for names used in the expanded library. On failure it checks again with the
full signature table for diagnostics. It first tries the collection declarations
needed for ordinary iterators or ordered maps and sets, then the full Shiki
prelude if needed. A source checkout passes the resolved module snapshot to
the same Shiki code through `emit-wit` and `emit-component`.

The [compiler host](../crates/shiki-cli/src/interop/wasm.rs) resolves the WIT.
It supplies layout information to Shiki and the browser loader from one
schema. The bootstrap interface represents each type by a row of sizes,
alignment, flat width, discriminant and payload information, followed by
offset/type pairs. References are primitive names or indices into the
resolved type table. A function row contains its source key, export name,
parameter area, indirect flags, result type and flat slots. This interface
requires no guest JSON provider.

Shiki selects Core instances reachable from the exports, checked constructors
and specialized collection functions. It emits their bodies and adapters in
one Core module, with no WASI or other host imports. The host embeds UTF-8
WIT metadata with `wit_component::embed_component_metadata` and runs
`ComponentEncoder::module` with validation enabled before publishing either
binary form. The browser loader uses the Core module directly. Its companion
filename includes a digest so replacing a loader leaves earlier pairs usable.
Native Python, Rust and C# bindings retain their separate build paths.

## Calling convention

* `Resolve::wasm_signature(AbiVariant::GuestExport, ...)` selects up to
  16 flat parameters and one flat result. Larger parameter lists use one
  wasm32 pointer. Multiple result slots use a pointer returned by the guest.
  The host supplies `SizeAlign` offsets for the full parameter area, records,
  tuples and variant payloads, the list element stride, and the actual
  discriminant width (1, 2 or 4 bytes).
* For a flat call the adapter stores the active slots at canonical offsets
  before lifting. `Resolve::push_flat` supplies widths including inactive
  variant padding. A joined integer slot is narrowed to its original width
  and reinterpreted when it carries floating-point bits. The indirect and
  flat paths then share bounds checks, UTF-8 and Unicode scalar validation,
  variant dispatch and recursive construction.
* `I128` and `U128` cross as two `u64` words, low first. In Core the high
  word compares first. Flipping the sign bit of each unsigned word gives
  unsigned order through signed comparisons, including across zero for
  two's-complement `I128`. The inverse operation restores the original bits.
  A standalone `U64` uses the same sign-bit bias. It survives storage in
  aggregates, map keys and sets. Arithmetic and decimal formatting use the
  unbiased bits.
* Library lowering selects operations before erasing source widths. Private
  integer intrinsics are verified against the word or tuple carrier and
  emitted only in the library module. Every arithmetic result must fit its
  declared width. Shift counts must be in range, while shifted bits outside
  the width are discarded. Signed division and remainder both trap on
  `MIN` and `-1`.
* Each narrow floating-point operation rounds its binary64 result directly
  to the declared grid, with ties to even. The half formats use the same
  conversion at the boundary, including subnormals, signed zero and overflow
  to infinity. The canonical `f32` slot carries an already rounded value.
* Nested records use their checked `try_from` constructors before the
  exported function runs. Invalid refinements trap even on unused inputs.
  Map insertion replaces an earlier value for an equal key. Set insertion
  removes duplicates. Both lower in the order provided by the Shiki prelude.
  A unit arm of a result has a discriminant and no payload bytes.

## Memory lifetime and runtime scope

A synchronous call owns a single arena. The first 32 bytes of exported
`memory` hold private state, including the end of the UTF-8 input, allocation
cursor and frame depth. `cabi_realloc` checks the power-of-two alignment,
uses 64-bit arithmetic for allocation and page rounding, grows memory as
needed and preserves the shorter of the old and new byte ranges. It can
resize the most recent allocation in place. No imports can reenter the guest.
Every nonempty input range and indirect argument record starts at or above
byte 32. The exclusive end, computed in 64 bits, must fit in memory even
for empty lists and strings.

The general path copies input data into Wasm GC values, then reclaims the
whole input area before calling the Shiki implementation. Direct results
release scratch space before returning. For every indirect result the host
copies the data and calls `cabi_post_<export>`, reclaiming the return slot
and all nested allocations together. Memory pages remain available for reuse.
A trap invalidates the instance. The browser loader creates a fresh one on
the next call.

Straight-line string libraries made of parameter projections, short literals
and concatenations use pointer/length locals and bulk memory copies. These
functions keep inputs alive until post-return and work with the native
interpreter's bounded Wasmi WIT importer. General libraries require Wasm GC,
function references and exception handling. Wasmi cannot load those modules.
Code that requires external providers or host effects, recursive boundary
types and tensors remain outside this freestanding Core subset. For a WASI
command exporting `wasi:cli/run`, use `--target wasip2`.

## Linux measurements

Wall time on Linux x86-64 (AMD Ryzen 7 8745H), measured with
`time.perf_counter()` around a new process for each
`shiki build FILE --target component -o OUT --no-cache`. These are medians
including process startup, validation and output. The old release CLI at the
#547 integration point compiled a Rust guest for each build (three runs).
The release CLI with the captured Stage 2 and providers embedded used
`RUSTC=/nonexistent/rustc CARGO=/nonexistent/cargo` (seven runs).

| Library | Rust guest, ms | Direct Stage 2, ms |
| --- | ---: | ---: |
| `pub fn add(x: Int, y: Int) -> Int { x+y }` | 2369.94 | 18.93 |
| Integer addition, string and string-list identities, half pair | 2331.18 | 25.46 |
| `examples/interop/observations.shiki` | 1882.48 | 47.00 |
| `examples/interop/calibration.shiki` | 2085.53 | 143.94 |
| `examples/interop/reading.shiki` | 2091.30 | 154.13 |
| `crates/shiki-cli/tests/interop/matrix.shiki` | 1580.34 | 323.97 |

Small libraries build in tens of milliseconds. The iterator examples and
the matrix also parse, check and specialize Shiki collection code. Their
cold builds exceed 100 ms. In a separate check, `PATH=/nonexistent` and
`strace -f -e trace=execve,execveat` showed only the initial CLI execution
for all three targets on five inputs.

## Regression coverage

[Interop tests](../crates/shiki-cli/tests/interop.rs) set both compiler
variables to nonexistent paths for every library target. Python Wasmtime
exercises the finished component with an empty linker. The [numeric
matrix](../crates/shiki-cli/tests/interop/component_numeric.py) checks both
frontend routes against arbitrary-precision integers and rounding boundaries.
Node.js covers the browser loader, variant joins, 16 versus 18 slots, 257
cases, refinement traps and recovery. The [raw module probe](../crates/shiki-cli/tests/interop/arena.mjs)
checks empty imports, malformed UTF-8, allocator growth and overflow, then
verifies stable memory across 10,000 pairs of string and string-list calls.
[Chromium](../docs/scripts/interop.test.mjs) loads a generated loader and
its Wasm through fetch. The [WIT import tests](../crates/shiki-cli/tests/wit_bindings.rs)
also exercise the native Shiki consumer.
