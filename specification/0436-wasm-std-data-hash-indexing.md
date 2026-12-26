# ADR 0436 — Hash indexes for std.data string grouping and joins on Wasm

[Issue #806](https://github.com/ks250206/shiki-lang/issues/806), 2026-12-27.

[ADR 0427](0427-wasm-linear-array-growth-and-char-offset.md) attributed
56.9% of the sampled Preview 1 database run to AVL lookup and its callees.
The portable [std.data](../crates/shiki-syntax/std/data.shiki) has two
private string maps. Grouping assigns a number to each first appearance.
Joining builds a right index, counts matches, then looks up the left keys
again to emit rows. The maps never escape their respective calls.

## Decision

The [shared emitter](../compiler/wasmgc.shiki) matches the pure, closed
signatures of `std.data::string_groups` and `std.data::string_join_index`
in the standard module after Core verification. Preview 1, Preview 2 and
WasmGC use the same kernels. Integer keys, user maps, public types and
ABIs are unchanged. `SHIKI_OPT_DISABLE=data-index` selects the original
bodies while retaining the other optimizations. The raw emitter also
keeps the original bodies.

Each invocation owns a WasmGC array of nullable entry references. Null
means vacant. Each entry stores the String, its hash, an id or head row,
and a match count. The two kernels share the hash and probe functions.
The hash is FNV-1a over unsigned UTF-8 bytes, starting at 2166136261 and
multiplying by 16777619 modulo 2³² after each XOR. Fold the upper 16 bits
into the low bits. A hash match still requires exact byte equality.
Both hashing and the shared equality helper use `text_len`, excluding
the optional four-byte character offset cache. Zero bytes are data.

Start with 16 slots. Probe at the hash plus offsets 0, 1, 3, 6, … modulo
capacity. These triangular offsets cover every slot of a power of two.
There is no deletion, so the first empty slot proves absence. On reaching
half occupancy, double capacity and redistribute the same entry references
using their stored hashes. Replacements do not grow the table.

A probe examines at most 64 slots, including during redistribution.
Exhausting the budget or needing more than 2²⁴ slots abandons the
private computation. The helper returns a null sentinel and the original
verified function runs once on the unmodified arguments. Even identical
hashes cannot force an unbounded probe loop or quadratic rehashing.
The usual cost is linear in input bytes, rows and output rows, with
linear temporary space. Adversarial inputs can pay for a partial attempt
and the original balanced tree.

## Results and limits

* Group ids come from a forward scan. Only a new key appends its original
  `Some` to the first-appearance array. Missing rows get bucket −1.
  The published array has exactly the number of distinct keys.
* A reverse scan prepends right row numbers to each list. Missing keys
  never enter the index. The left scan saves the matching entry per row
  and counts its multiplicity in i64. An unmatched left row contributes
  one to a left join and zero to an inner join. Every contribution must
  equal one for the aligned shortcut, including vacuous alignment on an
  empty left input.
* Check every prefix against the caller's cap before allocating output
  rows. On overflow the portable path formats the original error using
  the actual cap. Otherwise emit exact-length arrays in left order and
  then ascending right order, using −1 for an unmatched outer row. The
  output walk needs no further string lookups.

The [differential test](../crates/shiki-cli/tests/wasm_opt.rs) runs
[the fixture](../crates/shiki-cli/tests/fixtures/wasm_opt/data_index.shiki)
against the interpreter with indexing on and off on all three targets.
It exercises empty and missing keys, duplicate order, skewed multiplicity,
Unicode, embedded zeros, long common prefixes, equal strings with distinct
cache states, the full hash collision `costarring` / `liquid`, resizes,
65 keys with the same initial slot, and the row cap at and one above
1,048,576. Separate single-operation builds check selection of each kernel.

## Measurements

Linux x86-64, Ryzen 9 9955HX, Wasmtime 52.0.1 and Node.js 26.15.1
(V8 14.6.202.34). One Stage 2 capture contained 6,572 Core functions
against the 8,192 limit. The host was shared with another worker.
The same release CLI and external Stage 2 built both variants of
[db-benchmark at 5c9e6c6](https://github.com/ks250206/benchmarks-shiki/blob/5c9e6c6/db-benchmark/db_benchmark.shiki)
with `--pipeline core --no-cache`. Before disables only `data-index`.
After uses the defaults. Route traces confirmed direct emission and the
Preview 2 adapter. Each benchmark module grew by 1,385 bytes.

The unmodified program generated 1,000,000 rows. For each of three fresh
processes per variant, sum the program's Q1–Q4, J1, J2 and F1 times.
The table reports the median of these sums in milliseconds, excluding
compilation, startup and generation. Run order reversed in the second
round. Wasmtime used `-W gc=y,function-references=y,exceptions=y,max-wasm-stack=8388608`
and `--env SHIKI_WASI_CLOCK=1`. Node used the repository's
[ES module host](../crates/shiki-cli/src/backend/wasmgc/host.mjs) with
async and clock permissions.

| Target | Before (ms) | After (ms) | Speedup |
| --- | ---: | ---: | ---: |
| WASI Preview 1 (`wasm`) | 1,491.10 | 544.12 | 2.74× |
| WASI Preview 2 (`wasip2`) | 1,535.79 | 544.52 | 2.82× |
| WasmGC (`wasm-gc`, V8) | 1,678.80 | 529.49 | 3.17× |

On Preview 1, median Q3 fell from 411.64 to 140.82 ms, J1 from
238.99 to 30.14 ms and J2 from 210.88 to 38.50 ms. Some phases cost
more. Q2 rose from 136.39 to 150.29 ms and Q4 from 15.09 to 79.50 ms.
Preview 2 showed similar increases (136.28 to 148.64 ms and 15.64 to
82.21 ms). Q4 reuses Q1's groups and builds no index. A single Preview 1
control with `-C collector=null` gave Q2 of 143.77 and 60.39 ms, Q4 of
37.16 and 38.48 ms, and query totals of 1,458.64 and 571.96 ms.
This is consistent with collection costs moving between phases. Changing
the collector also changes allocation and barriers, so the control cannot
attribute the differences to collection alone.

All 18 timed runs matched the Native AOT and interpreter summaries byte
for byte after replacing only the eight elapsed times. Those summaries
also matched the suite reference after normalizing the implementation
label. A separate synchronous build removed the timers and summary
prints and used the 13 output arrays in
[`bench_columnar.VERIFY`](../scripts/bench_columnar.py), including every
joined measure and filtered integer. Both variants on all three targets
matched Native AOT and the interpreter byte for byte, without normalization.
The 25,723,083 bytes had SHA-256
`bdb2b95d2a2f149e8f55b899b81052168778129d949f9384317bf1905a6e09e1`.
