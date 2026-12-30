# 0283 — WasmGC ADTs, arrays and closures

- **Status** Accepted
- **Date** 2026-12-19
- **Tracks** [#483](https://github.com/ks250206/shiki-lang/issues/483) and [#455](https://github.com/ks250206/shiki-lang/issues/455), Phase 3a
- **Extends** [ADR 0279](0279-wasmgc-type-mapping-and-scalar-codegen.md)

## Decision

Keep the verified Core boundary, direct wasm-encoder output and wasmparser validation of every binary. Run the same binary on Node 24+ with GC, typed function references, tail calls and exception handling. The existing WASI target is independent. Unsupported lowering still fails before effects.

### Values and control flow

Signatures and immutable fields retain non-null typed references. The dispatcher uses nullable reference locals because block dominance is only visible in Core. Reads narrow with `ref.as_non_null`. Reference arrays likewise allow null during default initialization. Every slot is populated before publication.

Records store cached depth followed by fields in declaration order. Enum bases store tag and depth. Each final variant subtype adds its payload. Depth is one plus the maximum child depth. Array depth scans elements down to cached ADTs, and slices inherit backing depth. This bounds recursive construction with SHK-R005. A switch compares the tag, casts to the corresponding subtype and pushes payloads before explicit arguments. Reverse stores implement parallel transfer even on loop edges. Guards and fallthrough follow Core's existing decision tree.

Strings use packed UTF-8 arrays initialized from reusable passive segments. Small array literals use `array.new_fixed` through 256 items. Larger literals use default allocation and indexed stores. Update checks the signed index against the logical length before allocation. Update, push, concatenation and view ownership copy into fresh arrays. Existing aliases and views keep their original storage. This costs linear time per update, even on a unique array. [ADR 0372](0372-wasm-gc-and-size-optimizations.md) lets a loop append to and update an array that it alone holds.

Views hold backing storage, absolute start and length in elements or bytes. String length and range conversion count UTF-8 bytes whose top bits differ from 10 in Wasm. Both endpoints initially point to the end of the byte span, so an empty suffix is valid. Compare full i64 indices before using narrowed offsets. Report source spans and original indices on SHK-R007.

### Calls and cleanup

Declare adapter references in a declarative element segment. A closure stores its typed function and capture struct. A trait object pairs a boxed receiver with a typed vtable in declaration order. Dispatch uses `call_ref`. Adapters cast the environment or unbox the receiver and tail-call the target. The VM and emitter share the complete function-item forwarding check, so a named function value incurs one call and one frame. The number of environments has no limit of its own ([ADR 0469](0469-closure-lifetime-library-inlining-and-pivot-scales.md)).

Wrap each protected block in `try_table` for a private empty tag. A failed check records the first diagnostic and throws. Catch restores caller depth and selects the cleanup block. Resume throws the same tag again. A second failure during cleanup keeps the original diagnostic. Normal exits including `?` use the Core cleanup edges.

### Host contract

Instantiate once per run with the matching `shiki:host` implementation. This revises the experimental ABI in ADR 0279.

- `frame(i32) -> i32` pushes a nonnegative call site, pops on −1, queries on −2 and restores depth d on −3−d. Check the 10,000-frame limit at the real callee.
- `trap(i32 site, i64 first, i64 end, i64 length)` snapshots the first fault and caller sites. Site −1 reports lifted function (lambda and non-elided function item) depth exhaustion at the caller. Bounds diagnostics use the three numeric arguments. The host returns to Wasm so cleanups run.
- `print(i32 op, i32 kind, i64 value)` buffers Int, Bool and Unit (0–2), UTF-8 bytes (3), string end (4), output commit (5) and string start (6). At string end, op indicates nesting for quoting. At commit, op selects print, println or eprintln. Generated typed printers traverse values, sort named fields for display and reuse reserved printer indices for recursive types. `Console` printing of `dyn Trait` values is rejected pre-execution with `SHK-B001` (matching Core VM).

## Verification and size

The CI WasmGC suites validate modules and compare Node output, status, text and JSON diagnostics against the forced Core interpreter with BOM, CRLF and multibyte source positions. Cases include guarded recursive patterns, nested Option/Result tuples, array aliases, repeated literals, subviews, indirect recursion, cleanup faults and depth limits.

Measured in bytes on Node 26.13.0. Each row is an independent fixture. The same JS runner is counted separately in every row. No WASI runtime, third-party packages or sidecar data ship with the module. Node is an external prerequisite excluded from shipped bytes.

| Fixture | Wasm | Wasm gzip | JS | JS gzip | Other shipped dependencies |
| --- | ---: | ---: | ---: | ---: | ---: |
| scalar — checked multiply and Console | 406 | 317 | 2359 | 1085 | 0 |
| adt — records, recursive list and guarded nested match | 3128 | 1313 | 2359 | 1085 | 0 |
| sequence — shared array, UTF-8 and views | 2236 | 1071 | 2359 | 1085 | 0 |
| dispatch — closure and two dyn implementations | 2445 | 1028 | 2359 | 1085 | 0 |

Reproduce from the repository root with gzip level 9 and zero timestamp.

```sh
cargo test --locked -p shiki-interpreter -p shiki-cli --test wasmgc
cargo build --locked -p shiki-cli
python3 - <<'PY'
from pathlib import Path
from subprocess import run
from tempfile import TemporaryDirectory
import gzip
def size(path):
    raw = path.read_bytes()
    print(path.stem, len(raw), len(gzip.compress(raw, compresslevel=9, mtime=0)))
with TemporaryDirectory() as tmp:
    for src in sorted(Path("crates/shiki-cli/tests/wasmgc").glob("*.shiki")):
        dst = Path(tmp) / (src.stem + ".wasm")
        run(["target/debug/shiki", "build", src, "--target", "wasm-gc", "-o", dst],
            check=True, capture_output=True)
        size(dst)
size(Path("crates/shiki-cli/src/backend/wasmgc.js"))
PY
```
