# ADR 0440 — Keep WasmGC BigInt operands in JavaScript

[Issue #807](https://github.com/ks250206/shiki-lang/issues/807), 2026-12-27.
This extends the [Wasm compute host](../compiler/compute_std.shiki) for the
JS-hosted `wasm-gc` target. The old implementation already did arithmetic
with JS BigInt. Each operation also rendered its result, encoded a packet,
transferred it in four-byte words and parsed the operands of the next call.

## Alternatives

**A. A JS bigint in a WasmGC record (selected).** Keep the nominal record
and its depth word. Change its private field to a non-null `(ref extern)`.
Calls transfer a fixed number of references regardless of operand length.
The engine traces the references and immutable results can share operands
without a registry, release protocol or handle reuse. A module that imports
these operations needs an updated JS host. The host continues to accept old
packet imports, including those of the other exact types.

**B. Packed limbs.** The [WASI representation](0431-bigint-direct-abi-and-wasi-transfer.md)
has an existing provider, small ASCII integers and signed little-endian
magnitudes. It is a useful portable representation for hosts with byte
buffers. A JS implementation would still copy the limbs of both inputs and
the result on every operation and convert between words and JS bigint.
For the short quotients in the spigot loop a single small result can require
transferring two large operands. Implementing arithmetic inside Wasm instead
would add a second arithmetic implementation or a linked reactor. The JS
host already owns the arithmetic, so retaining its values avoids both costs.

## Lowering and semantics

[Lowering](../compiler/lower.shiki) replaces the bodies of the bundled
constructors and arithmetic methods with [verified](../compiler/verify.shiki)
intrinsics. This preserves ordinary call sites and first-class functions.
The [emitter](../compiler/wasmgc.shiki) selects the layout when those
intrinsics are reachable. Each operation is a typed import under the existing
`shiki:exact` capability. The [host](../crates/shiki-cli/src/backend/wasmgc/compute.mjs)
uses JS bigint directly, including for the i64 input to `bigint_from_int`.
A signed range test precedes the i64 result of `to_int`, so overflow returns
`None` before WebAssembly can truncate it.

Parsing shares the [integer grammar](../crates/shiki-cli/src/backend/javascript/exact.mjs),
including the input byte limit, optional single sign and nonempty ASCII
digits. Both signs of zero become 0n. The same code supplies bounded power,
integer square root and GCD. For an arithmetic result x, shifting right by
3,483,290 bits gives 0 or −1 throughout a range strictly inside both decimal
limits. Outside it the host compares against cached powers of ten. A positive
value must be below 10^1048576 and a negative value above −10^1048575,
including the sign in the byte count. Even negation can cross this boundary.

Division truncates toward zero. Remainder follows the dividend, including
for a negative divisor. There is no separate BigInt `mod` method. Null is
the failure sentinel, distinct from 0n. The host stages the error text
and the guest immediately consumes it into `Err`. For operators, the existing
`exact_unwrap` turns division or remainder by zero into SHK-R002 and size
overflow into SHK-R001. The normal JS exception path remains available for
unexpected implementation failures.

## Structural ordering from v0.15.0

[Issue #1179](https://github.com/ks250206/shiki-lang/issues/1179) changes
the iteration order of `Map` and `Set`. When structural comparison reaches
a `std.exact.BigInt`, compare the signed integer values, including inside
struct fields and positional or named enum payloads. The rule applies
recursively. Other fields and variant names retain their existing order.
Equal integers tie, so comparison continues with the next field. Parsing
`-0` and `+000` gives the same key as constructing zero from an Int.
Arithmetic results and parsed values of the same integer also give one
key, with the same hash and equality.

This is a breaking change even for small keys. In v0.14 the sequence
−1, −10, 10, 2, 9 followed decimal string order. In v0.15 it is
−10, −1, 2, 9, 10. Beyond the Int range, Native and WASI previously
compared the packed sign byte and low bytes first, which could put
10²⁰ before −10²⁰. Every target now visits −10²⁰ first.

* The legacy interpreter, JavaScript and the WasmGC text fallback compare
  canonical decimals by sign, digit count and digits. Negative values
  reverse the magnitude comparison.
* WasmGC with JS operands uses `bigint.compare` for both ordering and
  equality. The host retains `bigint.compare_text` for older modules.
* The Core interpreter, Native AOT and JIT compare ASCII and packed `bigint-le`
  forms in place. [WASI Preview 1 and Preview 2](0479-wasi-bigint-guest-words.md)
  use the inline Int or the sign and 16-word records. On both backends
  a packed magnitude exceeds every inline magnitude of the same sign.
  Equal-length packed magnitudes compare from the most significant end.

## Representation boundaries

* Arrays, struct fields, captures, `Option` and `Result` keep their typed
  record references. Equality compares the numeric payload, also through
  nested values. Relational operators and `compare` use signed numeric
  order. The checker rejects direct BigInt keys and tuple keys containing
  BigInt in `Map` and `Set` (SHK-T008, missing Hash) and generic `sorted()`
  on BigInt (SHK-T007, missing Ord). Stage 2 accepts a struct deriving
  `Eq, Hash` with a BigInt field and an enum with a BigInt payload.
* Display and Debug print unquoted digits, including inside aggregates.
  `format`, `to_string`, encoding the declared field and conversion to
  Rational or Decimal materialize canonical text. Those two types keep
  their own strings. Rational numerator and denominator enter the integer
  representation from canonical digits.
* Generated record decoders can construct a private field verbatim, even
  `{"canonical":"+001"}` or `{"canonical":"x"}`. Normalizing these on
  construction changes round trips and can move an error to an earlier
  call. [Package selection](../compiler/hir.shiki) conservatively keeps the
  text implementation throughout a program that constructs a BigInt or
  Rational record outside the facade. A [generic codec](../compiler/native_formats.shiki)
  can also emit helpers in a type's defining module. If `std.exact` contains
  a function with the [generator prefix](../compiler/codec.shiki), the same
  fallback applies. An encoder in the caller needs no fallback.
* Component libraries do not select JS leaves. Synchronous WASI also uses
  portable lowering, so selection additionally checks the facade field.
  The native, JIT, runtime/slot and provider ABIs are unchanged.

## Verification

The [differential fixture](../crates/shiki-cli/tests/fixtures/wasm_compute/bigint.shiki)
covers signed division, integer boundaries, invalid text, equality, nested
display and conversions. [Host tests](../crates/shiki-cli/tests/wasm_compute.rs)
check the import list, zero-divisor traps, cross-target key order and
separately compiled JSON, TOML and YAML decoders, including Rational
components, nested containers and enum payloads. The
[key-order fixture](../crates/shiki-cli/tests/fixtures/wasm_compute/bigint_order.shiki)
pins both sides of the signed 64-bit range and ±10²⁰ and ±10³⁰.
[Multi-word keys](../crates/shiki-cli/tests/fixtures/wasm_compute/bigint_keys.shiki)
check strict numeric order through 2²⁰⁰⁰. The
[exact conformance program](../tests/conformance/exact-numbers.shiki)
also checks the 1 MiB boundary.

## Measurements

Apple silicon macOS, Node 26.13.0, V8 14.6.202.34-node.40, portable UTF-8
host. The parent `3a440009` used its Stage 1 compiler and host. The new
compiler was built once through standalone Stage 2 (6,574 Core functions,
limit 8,192). Both emitted direct Core modules without caching. Timings use
the [Node runner](../scripts/bench_wasm.mjs), including output in memory
and excluding module compilation, instantiation and process startup.
Other builds and tests ran concurrently, so the timings are observations,
not CI thresholds.

| Workload | Parent | After | Output |
| --- | ---: | ---: | --- |
| [bigint](../benchmarks/wasm/bigint.shiki), median of 25 calls after the first call and five warmups | 4.7462 ms | 0.06525 ms | 403 bytes identical |
| [pidigits](../crates/shiki-cli/tests/fixtures/pidigits.shiki), 10,000 digits, median of three completed calls | timed out at 600 s | 6.3761 s | 10,001 bytes identical |

The recurrence improved by 72.7×. Its [budget](../benchmarks/wasm/budgets.json)
changes only for WasmGC. Named imports grow from 96 to 214 bytes, code
shrinks from 7,954 to 3,007 bytes and the whole module shrinks from 16,995
to 5,348 bytes. With the same exact reactor, the parent and new compilers
emitted byte-identical recurrence artifacts for both WASI targets. The WASI
budgets and the common tolerance are unchanged.

The spigot fixture changed only the argument from 30 to 10000. The three
V8 calls took 6.4342, 6.3761 and 6.3553 seconds. Both workloads matched
native release and interpreter output byte for byte. The spigot SHA-256
including the newline is
`54aa8ea267186b61d0b5c7b73934b5075e180b3bff5dd021f04625f94f73f1db`.

The [external runner](../scripts/bench_wasm_cross.py) now includes
[CLBG pidigits at 5c9e6c6](https://github.com/ks250206/benchmarks-shiki/blob/5c9e6c6/clbg/pidigits.shiki).
The unchanged asynchronous program passed its own self-test and the
pinned output normalizer on all four calls, including warmup. Its two
steady calls took 6.2994 and 6.3478 seconds. That program prints only the
first ten and last twenty digits, so the full comparison above uses the
synchronous fixture.
