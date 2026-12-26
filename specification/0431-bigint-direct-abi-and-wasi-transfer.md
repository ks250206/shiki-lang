# ADR 0431 — Direct native BigInt operations and packed WASI transfers

[Issue #777](https://github.com/ks250206/shiki-lang/issues/777), 2026-12-26.
This extends [the provider contract](0313-prebuilt-stdlib-provider-archives.md)
and preserves [the WasmGC layouts](0427-wasm-linear-array-growth-and-char-offset.md).

## Decision

The [exact facade](../crates/shiki-cli/src/providers/exact.shiki) keeps a
BigInt in one immutable Bytes field. The existing `bigint-le` format is
decimal ASCII for i64 values and a sign byte followed by little-endian u64
magnitude words for larger values. This keeps small literals cheap and
allows sharing, serialization and comparison without an object registry.

### Native AOT and JIT

The old native path built an envelope containing five length-prefixed
fields, decoded the envelope, allocated a provider reply, copied it into
a runtime buffer and freed the provider reply. The general native archive
also cleared the temporary reply on free.

[Lowering](../compiler/lower.shiki) recognizes the private binary leaf of
the bundled module. A verified `exact.binary(String, Octets, Octets) ->
Octets` instruction borrows the operation and both operands. The slot
runtime dispatches operation 108 to the optional
[`shiki_bigint_binary` symbol](../crates/shiki-providers/include/shiki_providers.h).
Its four pointer and length pairs describe three readable ranges and one
initialized, writable destination. Inputs can overlap one another. Only
the fresh destination may be written. No pointer survives the call.

The [slot runtime](../crates/shiki-rt/c/collections.c) bounds each operand
at 1 MiB before computing capacity. A sum can gain one limb. A product can
use both magnitudes. A small result needs at most 20 decimal bytes and a
comparison at most two. Normally the inline allocation becomes the result.
A short quotient, remainder or cancellation can leave most of the
allocation unused. As for text slices, when capacity exceeds 4,096 bytes
and length is less than `floor(capacity / 64)`, the runtime copies just
the returned bytes into an exact-size inline owner and releases the
scratch allocation. Octets are length-delimited and need no terminator.
A failed call releases the scratch allocation immediately. Zero bytes
cannot encode an integer. That sentinel sends the operation through the
original v1 facade, including its diagnostic lookup. The CLI
checks the archive symbol index at link time so an older v1 archive can
still serve every operation. The provider ABI, host ABI, v3 header and
slot layouts are unchanged.

The Stage 2 `run --target jit` path selects the same facade for exact
numbers. Stage 0 in-process JIT and `shiki test --target jit` retain their
existing module selection. The JIT runtime compiles the same Rust
arithmetic and adds exact to the binary, compress, raster and science
domains already supported by the JIT. Packet calls share the bounded
dispatcher. BigInt display passes the encoded field directly to the exact
formatter. Both paths return each successful boxed reply to its allocator
once. Other provider domains retain the previous JIT refusal.

The [arithmetic](../crates/shiki-providers/src/exact.rs) writes a common
limb prefix with carry or borrow and copies the untouched tail when the
carry clears. Single-limb scaling uses a double-width product. For a short
quotient, write the dividend and divisor as `A·2^s + a` and `B·2^s + b`,
where the low parts are less than `2^s` and B has 64 bits. The candidate
`q = floor(A/B)` is an upper bound. If `A % B >= q`, the leading remainder
covers even the largest discarded product `q·b`. Otherwise the existing
multiply and borrow check corrects the estimate. The general BigInt path
handles other quotients, remainders, large products and size boundaries.
Division truncates toward zero and a nonzero remainder has the dividend's
sign. Both zero-divisor operations return `Err("division by zero")`.
Magnitude conversion uses unsigned absolute value for the i64 minimum.
Normalization trims zero words and emits ASCII zero for either sign.

### WASI Preview 1 and Preview 2

The previous WASI path invoked the science builtins on decimal strings.
A large intermediate could be parsed and formatted again at each step.
Both WASI targets now select the packed exact facade. Negation calls the
facade method, since a sign edit on a String cannot negate packed bytes.
The JavaScript-backed wasm-gc target keeps its text builtins.

The [WasmGC emitter](../compiler/wasmgc.shiki) groups four complete
Octets lanes into one little-endian i32 store in provider memory 1. It
loads the reply pointer once, reads one i32 per four bytes and writes
the lanes starting after the status byte. GC accesses remain byte-sized.
A scalar loop handles zero to three trailing bytes in each direction.
The wide Array[Int] path still truncates inputs and zero-extends outputs.
The exchange consumes the allocation and release consumes the reply
descriptor exactly once. No scratch pointer escapes a call. These are the
existing three v1 imports, including for a domain-specific reactor.
Octets use the exact payload length. String conversion continues to
exclude the private four-byte ASCII trailer. Array ownership, growth
metadata and String caches are unchanged.

## Verification

The [cross-target fixture](../crates/shiki-cli/tests/fixtures/bigint_binary.shiki)
covers carries and borrows, shared operands and snapshots, both signs of
division and remainder, zero errors, the i64 minimum, 3,000-digit input,
nested display, Rational, Decimal and Unicode substring handling. The
[provider test](../crates/shiki-cli/tests/wasm_provider_contract.rs)
also compares the spigot program with the interpreter. Rust tests compare
both destinations with num-bigint and exercise malformed buffers, short
destinations and the decimal size limit.

## Measurements

Linux x86-64, Ryzen 7 8745H, Rust 1.100.1, Wasmtime 52.0.0 and Go
1.27.4. The workload was `clbg/pidigits.shiki` from benchmarks-shiki
at `5c9e6c6`. Only the requested digit count and printing the complete
result after the timed region changed. Each run matched the corresponding
prefix of the Python reference, including the final newline. Times are
median seconds for three runs of the kernel, excluding compilation,
process startup and printing. The two extended 10,000-digit WASI runs
are single samples. Some tests ran concurrently.

The baseline used the Stage 1 compiler and providers from `c8267a25`.
The new compiler was built through Stage 2 once, with 6,493 Core functions
against the limit of 8,192. Both used the Core pipeline for native release
builds and direct WASI builds. Wasmtime ran the artifacts with GC, function
references, exceptions, an 8 MiB Wasm stack and the WASI clock enabled.

| 10,000 digits | Before (s) | After (s) |
| --- | ---: | ---: |
| Native AOT | 6.1199 | 1.7818 |
| Interpreter | 2.0089 | 2.0074 |

Native throughput improved by 3.43×. Its elapsed time was 11% below
the interpreter's and close to the same-machine Go reference (1.8170 s).
The JIT previously refused the synchronous spigot fixture with SHK-B001.
Its Core route now reproduces all 10,000 digits. The fixture omits the
asynchronous clock used by the benchmark.

| Digits | p1 before (s) | p1 after (s) | p2 before (s) | p2 after (s) |
| ---: | ---: | ---: | ---: | ---: |
| 125 | 0.1888 | 0.0115 | 0.1968 | 0.0121 |
| 250 | 0.9473 | 0.0321 | 0.9946 | 0.0331 |
| 500 | 5.4076 | 0.0987 | 5.6423 | 0.1031 |
| 1,000 | 33.9518 | 0.3488 | 34.9835 | 0.3658 |
| 2,000 | — | 1.3418 | — | 1.4233 |
| 4,000 | — | 5.7011 | — | 5.6249 |
| 10,000 | — | 38.8762 | — | 38.4321 |

At 1,000 digits p1 improved by 97× and p2 by 96×. Using
`α = log(t₂ / t₁) / log(N₂ / N₁)` over 125 to 1,000 digits, the
observed exponent fell from 2.50 to 1.64 on p1 and 2.49 to 1.64 on p2.
Small runs include fixed costs. From 1,000 to 4,000 digits the new
exponents were 2.02 and 1.97. These measure the combined effect of
packed intermediates, limb arithmetic and grouped transfers.

The [exact conformance program](../tests/conformance/exact-numbers.shiki)
matched all 14,861 expected output bytes on the interpreter, native AOT,
JIT and both WASI targets. The native edge fixture passed ASan and UBSan
with the direct symbol enabled and again with the symbol disabled and
the original v1 archive linked. The C build used `-Wall -Wextra -Werror`.

All nine provider contract tests passed, including the 32 MiB release
test. The C99 client also checked that v1 can format a result written by
the direct symbol. All nine general JIT tests passed with their default
frontend. Forcing the external compiler for that suite reproduced the
same five failures on both revisions, covering test diagnostics and
output, timing records and unsupported programs. The exact-number
checks above used the external compiler for JIT.
