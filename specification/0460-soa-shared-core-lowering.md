# ADR 0460 — Shared Core lowering for Soa[T]

2026-12-27 · #833 · v0.14.0 · Epic #818

## Decision

Close the `Soa` gap in [ADR 0368](0368-native-aot-default-no-fallback.md)
for Native AOT, WASI Preview 1 (`wasm`), WASI Preview 2 (`wasip2` command)
and WasmGC. All four consume the same Core operations. There is no target
switch, new intrinsic or host import. Provider ABI v1, Host ABI v2 and
Runtime/Slot ABI v4 stay unchanged.

[ADR 0109](0109-soa-layout.md) defines the values and
[ADR 0307](0307-self-hosted-layouts-codecs-and-soa.md) defines the checks.
The audit compared the [interpreter](../crates/shiki-interpreter/src/soa.rs),
[JavaScript](../crates/shiki-cli/src/backend/javascript/soa.mjs),
[inference and place checking](../compiler/infer.shiki) and the
[interpreter tests](../crates/shiki-interpreter/tests/soa.rs).
Rows are concrete non-affine structs, including instantiated generics.
Visibility and invariant checks remain in the checker. A guarded row must
enter as a validated whole row. Building it from columns or changing an
individual field would bypass validation and remains an error.

## Representation and operations

[Shape collection](../compiler/shapes.shiki) reserves the row declaration
before its private `@Soa:` record. For `R[T] { key: Int, data: T }`, the
record has `key: Array[Int]`, `data: Array[T]` and a final hidden
`@len: Int`. Field indices and type arguments match the row. The length
also counts rows in a struct with zero fields. An array or record inside
a row stays one column element. No row cache needs invalidation.

[Lowering](../compiler/lower.shiki) uses ordinary records, arrays and
control flow. It introduces no per-row compiler specialization or closure.

| Source | Core behavior |
| --- | --- |
| `Soa.new()`, `Soa.with_capacity(n)` | Empty arrays and zero length. Evaluate the hint once and reject negative values. Core leaves allocation to array growth, as JS does. The interpreter can reserve up to 65,536 rows on first push. |
| `Soa.from_columns(R { ... })` | Evaluate the literal's arrays in source order, check lengths in lexical field-name order, then share the arrays. Zero columns give zero rows. |
| `Soa.from_array(rows)`, `xs.to_array()` | One loop transposes in either direction. From rows, each column has its own accumulator on the back edge. |
| `xs.len()`, `xs.is_empty()` | Read the count or compare it with zero. |
| `xs[i]`, `xs.get(i)` | Assemble a row from checked column reads. An invalid index traps for subscripting and yields `None` for `get`. Zero-field rows need an explicit bounds check. |
| `xs.push(row)`, `xs.pop()` | Append per column or return `Some((last, rest))` with owned prefixes of the columns. Empty pop returns `None`. Both operations preserve the receiver. |
| `xs.f`, `xs.f = a` | Project one shared array or replace it after checking its length against the count. All array methods, including slicing and bulk arithmetic, apply to the column. |
| `xs[i] = row`, `xs[i].f`, `xs.f[i]` | A whole-row write updates each column. Both field write paths update only column `f`, including compound assignments and deeper places. |
| `for row in xs`, `xs.iter()` | The loop reads one row per iteration from the captured value. The iterator materializes a row snapshot and uses the array iterator, including adapters such as `map`, `filter`, `count` and `collect`. |
| `==`, `!=` | Structural Core equality on the count and equal-length columns implements row equality. NaN remains unequal to itself and both signed zeroes compare equal. |
| Printing, `to_string()`, interpolation and formatting | Render `Soa[...]` from the rows, including inside tuples, records, arrays and options. The empty display is `Soa[]`. The physical field names stay private. |

The constructors accept inferred or explicit row types. Indexed assignment
is the row setter. Slice a column or `xs.to_array()` to select a range.
There is no `Soa.set` or `Soa.slice` method. Generic `Eq` and `Display`
bounds require the corresponding row bound. Transfer checks recurse into
the row. No structural `Hash`, `Ord` or `Default` implementation is added.

A separate limit applies to trait objects. A generic function with a
`T: Display` parameter can print a `Soa[P]` when `P` derives Display.
Converting that collection to `dyn Display` still fails with `SHK-B001`
on all four Core targets. The same Native refusal occurs for `Array[P]`.
The structural display path does not supply a dynamic method slot.

### Sharing and failure

Rebuilding a parent reuses the untouched array values. Array update and
push inherit the existing CoW rules, so a retained column, parent, iterator
or previous version observes its original contents. The lowering makes no
promise that the optimizer can reuse every unique buffer. Materializing
rows for display and iterators, and copying prefixes for pop, can allocate.

A place evaluates and checks each index before the right side. A reassigned
root uses the recorded indices against the new containers. Bad indices,
negative capacities, unequal constructor lengths and wrong replacement
lengths raise `SHK-R007`. The failure edge formats the offending lengths
or index, preserves the source location and runs active cleanups. A failed
write leaves the old value visible to `defer`.

## Verification

The supplied baseline for `ea9a2d43` was **6,584** Stage 2 Core functions,
below the 6,850 start gate. A single Stage 1 capture of
`compiler/main.shiki` on macOS arm64 counted **6,593 (+9)** in
`artifacts/core.json`, leaving 407 to the 7,000 threshold. The Core listing
contains the nine new monomorphic lowering helpers. No Stage 3 was built.
The capture's `host_abi: 1` identifies the compiler bridge, distinct from
Host ABI v2 ([ADR 0349](0349-host-provider-abi-v2.md)).

The [regression suite](../crates/shiki-cli/tests/selfhost_soa.rs) runs the
two existing conformance programs, nested reference-counted fields,
generics, zero-field rows, evaluation order, snapshots and traps. It checks
the default route against the interpreter and JS, including error text,
positions and output from cleanup. It also pins both rejected method names.
Use `SHIKI_TEST_STAGE2` for the standalone compiler. In a seed checkout
without it the tests use Stage 1 for development.

A separate no-cache build of each of the three programs below with
`--pipeline auto` produced **12/12 Stage 2 Core artifacts**, zero automatic
fallbacks. The nine Wasm outputs carried the direct output event and no
bundle marker. Wasmtime ran the modules and command components, and Node
ran WasmGC. All four output streams per program matched the reference.

| Native program | Allocations | Frees | Retains | Releases |
| --- | ---: | ---: | ---: | ---: |
| [soa](../tests/conformance/soa.shiki) | 490 | 490 | 297 | 787 |
| [soa-direct](../tests/conformance/soa-direct.shiki) | 55 | 55 | 15 | 70 |
| Nested `String`, record and `Array[String]` snapshots | 198 | 198 | 175 | 373 |

With `SHIKI_NATIVE_COUNTS=1`, every tested exit, including the error cases,
had frees equal to allocations and releases equal to allocations plus
retains. The Native C runtime and link used LLVM 22 Clang with
`-fsanitize=address,undefined -fno-sanitize-recover=undefined -fno-omit-frame-pointer`.
ASan with `detect_leaks=1` reported no leaks or use-after-free. UBSan
reported no errors. The emitted machine-code object itself is outside
Clang's instrumentation. To repeat, set `SHIKI_SOA_SANITIZER_CC` to a
wrapper invoking a leak-detection-capable Clang with those flags and run
`cargo test --locked --release -p shiki-cli --test selfhost_soa`.

## Wave 3 integration

Regenerate [the matrix baseline](../tests/wasm-matrix/baseline/summary.md)
on the integrated compiler following [ADR 0447](0447-wasm-matrix-policy-and-target-support.md).
Check both existing required programs on all three command targets, six
cells in total. Keep the required entries and conformance oracles intact.
Update [target support](../docs/src/target-support.mjs) from that measured
result and remove the historical Native gap for Soa. Other collection gaps
and the HTTP proxy world are independent of this decision.
