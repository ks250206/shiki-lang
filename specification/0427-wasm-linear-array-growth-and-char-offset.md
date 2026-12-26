# ADR 0427 — Linear Wasm array growth, join and ASCII character offsets

[Issue #775](https://github.com/ks250206/shiki-lang/issues/775), 2026-12-26.
This extends [ADR 0372](0372-wasm-gc-and-size-optimizations.md) in the Stage 2
[WasmGC emitter](../compiler/wasmgc.shiki) shared by `wasm-gc`, `wasm`
(WASI Preview 1) and `wasip2` (Preview 2). The raw emitter keeps the
portable prelude. Core verification, the frozen seed and the native, Slot,
provider and host ABIs stay unchanged.

## Why the two programs slowed down

* `reverse_complement` extends an array of integers with each line of FASTA.
  The caller saw a call to `array_extend`. Its callee invoked `array_concat`,
  which pushed one item at a time. Even a perfectly optimized inner loop
  had to adopt and copy the old prefix on every line. The caller could
  never retain spare capacity across these calls. A byte view changes the
  width of the incoming data and does not require generic boxed storage.
* `k_nucleotide` makes seven passes of overlapping windows over the same
  sequence. The prelude mapped both endpoints of each window to byte
  offsets by counting characters from byte zero. The count grows with the
  start of the window even when every nucleotide occupies one byte.
* Both programs join many short strings. The prelude alternated separator
  and payload concatenations. Its cost depended on proving the same buffer
  live across both branches. Join knows all lengths before writing.

## Decisions

The emitter recognizes only the sealed prelude calls. After verification
and before local coloring and the [growth analysis](../compiler/wasm_opt.shiki),
it exposes array concatenation with the two operands of the existing
concatenation instruction. The serialized Core instruction remains string-only.
A loop can now retain the same typed buffer through `push`, `extend`,
`concat` and indexed writes. A fresh buffer has at least the requested
space. An owned one doubles on exhaustion with a minimum increment of eight
and a cap on speculative capacity of 2²⁴ elements. Above that ceiling
each append reallocates to the exact requested length. Repeated single-item
appends beyond 2²⁴ therefore revert to quadratic growth.

The first write to a borrowed value copies. Publishing a snapshot or view
gives it the exact used length and relinquishes exclusive ownership.
A subsequent write must copy again. The right operand remains live through
the copy, including both uses of `a.extend(a)`. When liveness prevents reuse,
a single allocation and two copies produce an independent result. Retaining
every intermediate snapshot can still require quadratic total storage.
The fast path applies to chains of appends between such publications.

The existing typed `array.copy` handles scalars and references. Complex
numbers use two physical lanes per logical element. An octet view widens
only its incoming bytes to i64, and wide integer inputs still copy in bulk.
Nested arrays update their cached depth from the appended suffix so a
subsequent checked push does not scan spare slots. String join counts bytes
and separators in i64, checks the output size before narrowing, then copies
into one exact allocation. An empty input writes no separators.

In optimized non-library modules that call `char_offset`, each String has four private
bytes after the UTF-8 payload. The little-endian word is `ascii_prefix + 1`.
Zero marks an unmeasured string. Literals carry the prefix at compile time.
A computed string measures its leading ASCII bytes once, on the first
in-range lookup. The metadata belongs to that particular immutable value,
so interleaving many strings cannot evict it. A lookup through the prefix
(including its end) then takes constant time. Later indices count UTF-8
leading bytes from the first non-ASCII byte. The unsigned i64 range check
rejects negative and oversized indices before narrowing. The prelude still
checks reversed ranges and returns `None` for invalid boundaries.

Copies, joins, slices, decimal and Unicode conversions allocate fresh
metadata. Byte lengths, ordering, equality, string keys, display, task
messages and WASI transfers see only the payload. Raw octets, environment
tables and host scratch buffers retain their own lengths. No references to
older strings are held by a global cache.

Component libraries always use a zero-byte trailer. Their canonical
lifting and lowering use the physical array length as the UTF-8 byte count.
For asynchronous WASI networking the emitter passes the logical outgoing
byte count to `io_attach` and stores it on the operation. Each step sends
at most the remaining payload bytes, even across suspension. TCP can then
reuse a String directly, while HTTP and UDP use raw byte arrays and
operations without an outgoing stream start with a count of zero.

## Regression coverage

[Bulk copies](../crates/shiki-cli/tests/fixtures/wasm_opt/bulk.shiki)
compares snapshots and Unicode boundary cases with the interpreter, with
growth enabled, with growth disabled and with all optimizations disabled.
The [Preview 2 TCP test](../crates/shiki-cli/tests/wasi_http_sockets.rs)
checks the bytes the peer receives for literal, computed and empty strings
in a program that calls `substring`.
[Sliding windows](../crates/shiki-cli/tests/fixtures/wasm_opt/windows.shiki)
alternates three long strings, appends 300,000 elements and checks both
ASCII and non-ASCII joins. [The harness](../crates/shiki-cli/tests/wasm_opt.rs)
checks the direct Stage 2 route for all three targets.

## Measurements

Linux x86-64, Ryzen 7 8745H, Wasmtime 52.0.0, 2026-12-26.
The Stage 2 capture has 6,493 Core functions against the 8,192 limit.
The baseline used the cached Stage 2 for `57a612056`. Both compilers used
the same CLI with `--no-cache --pipeline core`. Route traces confirmed direct
generation. Sources were copies of `benchmarks-shiki` at `5c9e6c6`, changing
only the size constant for smaller inputs. The standalone Wasmtime command
used `-W gc=y,function-references=y,exceptions=y,max-wasm-stack=8388608`
and `--env SHIKI_WASI_CLOCK=1`.

The CLBG programs time the kernel after generating FASTA. Times below are
seconds from their own clocks, excluding compilation and process startup.
Baseline samples are single runs with a 60 s process timeout. Native AOT
and post-change CLBG samples are medians of three. The slope α is
`log(t(4n)/t(n))/log(4)` over three geometrically spaced sizes. The old
k-nucleotide uses smaller sizes because it timed out even at 5,000.

| Kernel | Revision | N | Preview 1 (s) | α | Preview 2 (s) | α |
| --- | --- | --- | --- | ---: | --- | ---: |
| reverse_complement | baseline | 12,500 / 25,000 / 50,000 | 0.4624 / 1.8376 / 7.3287 | 1.993 | 0.4631 / 1.8691 / 7.3424 | 1.993 |
| reverse_complement | changed | 12,500 / 25,000 / 50,000 | 0.0062 / 0.0118 / 0.0232 | 0.952 | 0.0062 / 0.0115 / 0.0226 | 0.933 |
| k_nucleotide | baseline | 500 / 1,000 / 2,000 | 0.6532 / 2.8754 / 11.2466 | 2.053 | 0.7395 / 2.8913 / 11.3363 | 1.969 |
| k_nucleotide | changed | 500 / 1,000 / 2,000 | 0.0183 / 0.0389 / 0.0769 | 1.036 | 0.0182 / 0.0386 / 0.0765 | 1.036 |
| k_nucleotide | changed | 6,250 / 12,500 / 25,000 | 0.2580 / 0.5581 / 1.2452 | 1.135 | 0.2534 / 0.5510 / 1.2190 | 1.133 |

At 50,000, reverse complement took 0.63× and 0.61× the Native AOT
time of 0.0371 s. At 5,000, k-nucleotide finished in 0.1977 s and
0.1960 s. At 25,000, both baseline k-nucleotide runs also exceeded
60 s. The new times were 1.60× and 1.57× Native AOT (0.7760 s).
The slopes describe the measured ranges. In particular, k-nucleotide
still builds maps as its input grows.

All completed standard runs matched the reference output after replacing
timings and the database implementation label with the reference placeholders.
For reverse complement a separate build printed the complete FASTA result.
Both WASI targets before and after matched all 508,411 Native AOT bytes
(SHA-256 `b8334d1f7d5fb1c98ec418b11f8aca13381b79336b83677b2ca12b257b19f9e6`).

## Database attribution and follow-up

The 1,000,000-row `db-benchmark` reports eight phases. These are single
runs in seconds. The query subtotal excludes generation and includes the
four grouped queries, two joins and the filtered group mean.

| Target | Baseline total | Changed total | Generation | Queries |
| --- | ---: | ---: | ---: | ---: |
| Native AOT reference | 1.15447 | — | 0.98206 | 0.17241 |
| Preview 1 | 2.93135 | 2.85723 | 0.76135 | 2.09588 |
| Preview 2 | 2.95993 | 2.92641 | 0.78743 | 2.13898 |

These small total differences do not establish a database speedup. The
query subtotal still costs roughly 12× Native AOT. In a separate Preview 1
run, Wasmtime guest sampling at 1 ms gave 2,299 nonempty stacks. Matching
the generated function prologues to the `shiki.sites` section and charging
each stack once gave the following breakdown.

| Stack category, in attribution order | Samples | Share |
| --- | ---: | ---: |
| Fact table construction | 389 | 16.9% |
| Balanced-tree Map lookup (`tree_get` and callees) | 1,308 | 56.9% |
| Tree insertion | 27 | 1.2% |
| Remaining string grouping and join indexing | 231 | 10.0% |
| Column aggregation | 253 | 11.0% |
| Remaining filter, join and other work | 91 | 4.0% |

Guest samples include runtime helpers under the named operation. They
cannot isolate time spent collecting the heap. As a separate control,
setting Wasmtime `-C collector=null` gave 2.420 s across all phases,
`copying` gave 2.775 s and `drc` gave 12.912 s. The null collector also
changes allocation and barrier costs and retains allocations. Even with
it the queries took 1.944 s. Collector choice matters, but removing
collection alone leaves most of the query gap.

Open a separate WASI issue for a hash index for grouping and joins.
The portable [std.data](../crates/shiki-syntax/std/data.shiki)
`string_groups` probes a Map per present key, and `string_join_index`
probes once to count matches and again to emit them. Target these lookups
first while preserving first-seen group order, duplicate match order,
missing keys and the join row limit. Reprofile before specializing the
aggregation loops. The evidence favors indexing as the first investment.
