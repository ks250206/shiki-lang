# 0279 — WasmGC type mapping and scalar code generation

- **Status** Accepted
- **Date** 2026-12-19
- **Tracks** [#482](https://github.com/ks250206/shiki-lang/issues/482) and [#455](https://github.com/ks250206/shiki-lang/issues/455), Phase 3a

> [ADR 0283](0283-wasmgc-adt-array-and-closure-codegen.md) extends these initial layouts and supersedes the scalar-only boundary and host ABI below.

## Boundary

`build` and `run --target wasm-gc` lower checked source to Core, verify it and pass only a borrowed `Verified` to the encoder. The existing `wasm` route retains its WASI Preview 1 ABI. The new route uses wasm-encoder directly and validates every complete binary with wasmparser's default GC and function-reference features before execution or writing. Both `auto` and `core` record `core` on success. Unsupported lowering, composites, protected cleanup regions, bindings and legacy requests fail before program effects with SHK-B001 and trace `unsupported/core_unsupported`. No scalar module needs a GC heap allocation.

## Type space for #483

Walk functions, signatures and definitions in Core order. Intern each closed type by `IrTy`, reserving its index before expanding fields. Substitute ADT arguments before interning payloads. One explicit recursive group contains the concrete heap types and auxiliary signatures, including forward and mutual references. Omit the group when empty. Append host signatures and Core function signatures at `next_index()`, counting individual types even though the group occupies one section entry. This layout is deterministic for a given program. Indices are module-local. Type growth is bounded by Core's depth, size and instance budgets.

| Core | Wasm value or layout |
| --- | --- |
| Unit | i32 constant 0 |
| Bool | i32 0 or 1 |
| Int | signed i64 |
| Never | no inhabited value, reject value positions. Unreachable control emits `unreachable` |
| Param | substitute before layout, reject residual parameters |
| String | non-null reference to `(array (mut i8))` of packed UTF-8 bytes |
| Array[T] | non-null reference to `(array (mut T))` GC array, length intrinsic |
| Slice[T], StrView | struct of non-null backing array reference, i32 start, i32 length. StrView uses byte offsets into String |
| Record ADT | struct with immutable fields in declaration order |
| Enum ADT including Option and Result | extensible struct with i32 variant index, final subtype per variant repeating the tag and appending payload fields |
| Environment | struct of captures in lifted function order |
| Function | struct containing a non-null reference to a signature and a nullable struct environment. The signature takes the environment first for future `call_ref` |
| Dyn | boxed receiver as nullable struct reference and non-null vtable struct reference with typed function slots in declaration order. Dispatch thunks receive the box first |

All concrete struct values use non-null typed references. Array storage for `String` and `Array[T]` is physically `mut` in WasmGC so dynamic operations (`Concat`, `Update`, `Push`, `Own`) can allocate via `array.new_default` and initialize elements with `array.copy` and `array.set`, while logical immutability is guaranteed by Core IR code generation (arrays are never mutated after construction). This step validates layouts independently of instruction support. Constructors, matching payloads, dynamic dispatch and closure invocation remain for #483.

## Control and checks

Use native Wasm parameters followed by one local per remaining SSA definition. A zero-initialized i32 program counter selects the basic block in a dispatch loop. Each block has an `if` guard. Jump branches back one level, a nested conditional edge branches back two. Push all outgoing arguments, then store target parameters in reverse order to preserve swaps. Return leaves the function immediately. This simple linear scan trades dispatch time for fixed nesting depth. Because the Core IR verifier only admits enum ADT scrutinees on `Switch`, source-level scalar decisions lower to `Branch` and `Exit::Switch` explicitly rejects with `enum switch` until #483 adds enum tag loads, subtype casts and payload extraction.

For addition and subtraction compare the direction of the wrapped result against the sign of the second operand. Check multiplication by dividing the wrapped product back, treating zero and minus one separately. Guard zero divisors before testing MIN with minus one for both division and remainder. Guard MIN before negation. These checks avoid engine-specific traps and retain the original instruction span.

## Host ABI

The sole export `main() -> i32` for a Unit entry returns zero. Three imports in `shiki:host` require no linear memory.

- `print(i32 op, i32 kind, i64 value)` writes synchronously. Operations 0/1/2 are print, println and eprintln. Kinds 0/1/2 are Int, Bool and Unit. Node receives i64 as BigInt.
- `frame(i32 site) -> i32` pushes a caller site or pops on -1 and returns the active edge count. Before a direct Wasm call, reaching 10,000 edges raises SHK-R005 at the attempted callee's definition. The CLI worker reserves a 256 MiB stack.
- `trap(i32 site)` terminates execution. The read-only `shiki.sites` custom section contains JSON tuples of display name, file index, original start and end byte offsets, code and message. The file index is null for library code without a source position (#645); the CLI and the packaged Stage 2 host then report the nearest caller that has one, or only the file if none does. A trap reports the fault followed by caller sites from innermost outward. SHK-R001 and SHK-R002 cover arithmetic. Explicit Core traps preserve codes and messages including SHK-R003 and SHK-R004.

The Node worker writes the report to a private temporary file separate from Console streams. Rust skips synthetic locations, applies the usual 32-frame diagnostic limit and omitted count, maps origins and uses the existing text and JSON formatters. Start a fresh host stack per run.

## Reproduction and size

Measured locally with Node 26.13.0. Sizes are bytes, gzip level 9 with mtime zero. All three modules share the same JS file. External packages, WASI, runtime libraries and sidecar data shipped per program total zero bytes. Node 24+ is an external prerequisite for the CLI runner and excluded from these figures.

| Feature | Wasm | Wasm gzip | JS | JS gzip |
| --- | ---: | ---: | ---: | ---: |
| Empty main | 147 | 138 | 1110 | 580 |
| Checked multiply and Console | 269 | 233 | 1110 | 580 |
| Recursive factorial and Console | 671 | 422 | 1110 | 580 |

```sh
cargo test --locked -p shiki-interpreter -p shiki-cli --test wasmgc
cargo build --locked -p shiki-cli
d=$(mktemp -d)
echo 'fn main() {}' > "$d/empty.shiki"
echo 'fn main() effects { Console } { println(6 * 7) }' > "$d/mul.shiki"
echo 'fn fact(n: Int) -> Int { if n <= 1 { return 1 }; n * fact(n - 1) }
fn main() effects { Console } { println(fact(6)) }' > "$d/fact.shiki"
for f in "$d"/*.shiki; do
  target/debug/shiki build "$f" --target wasm-gc
  target/debug/shiki run "$f" --target wasm-gc
done
python3 - "$d"/*.wasm crates/shiki-cli/src/backend/wasmgc.js <<'PY'
import gzip, pathlib, sys
for name in sys.argv[1:]:
    data = pathlib.Path(name).read_bytes()
    print(name, len(data), len(gzip.compress(data, compresslevel=9, mtime=0)))
PY
```
