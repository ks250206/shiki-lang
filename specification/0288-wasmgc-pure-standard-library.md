# 0288 — WasmGC pure standard library

- **Status** Accepted
- **Date** 2026-12-19
- **Tracks** [#484](https://github.com/ks250206/shiki-lang/issues/484) and [#455](https://github.com/ks250206/shiki-lang/issues/455), Phase 3a
- **Extends** [ADR 0283](0283-wasmgc-adt-array-and-closure-codegen.md)
- **Follow-up** [#485](https://github.com/ks250206/shiki-lang/issues/485): browser/edge JS String Builtins and the `Json`, `Regex` and `Crypto` host bindings

## Decision

`--target wasm-gc` runs unmodified programs that use `std.geometry`, `std.graph`, `std.units`, `std.fsm` and `std.markdown`. It also runs `examples/units.shiki`. Stdout, exit status and runtime diagnostics match `--target interpreter` byte for byte, in text and with `--format=json`. Four parts make this work:

- `F64` and `Char` become Core types;
- a closed table of Core intrinsics;
- a WasmGC prelude written in Shiki;
- two optional host imports.

The Core boundary of ADR 0283 stays as it was. Every binary still comes from verified Core and passes wasmparser validation. An unsupported construct is still rejected with `SHK-B001` before any effect. `--target wasm` (WASI), the interpreter, native and JS are unchanged. No crate is added, and `Cargo.lock` builds with `--locked`.

`std.schema` does not run yet. `serde.parse_json` reaches the native `Json.parse_value` builtin, and validation reaches `Regex.is_match`. Both are host bindings owned by #485. Such a program is rejected before execution with `SHK-B001` (`builtin call`), and a CLI test pins that behavior.

### Core

`IrTy` gains `F64` and `Char`. `Literal` gains `F64(bits)` and `Char`. Literals store the bit pattern so that `-0.0` and NaN payloads compare and print exactly.

The dump spells them as follows:

- `const f64 <bits as i64>` and `const char <scalar>`;
- `Op::Intrinsic` as `intrinsic <name>(v…)`.

The verifier accepts orderings on `F64` and `Char` as well as `Int`, and equality on the new scalars.

An intrinsic is a closed, non-calling primitive with a fixed name and arity (`ir/intrinsic.rs`, 60 entries). Most have fixed operand types:

- `f64.*` arithmetic, rounding, transcendentals, text, parsing and `to_int`;
- `int.to_f64`;
- `char.*` code and Unicode properties;
- `str.byte`, `str.bytes`, `str.from_bytes`, `str.upper`, `str.lower`;
- `trap.text`.

`value.eq`, `value.cmp`, `value.text` and `value.nests` are generic over one type `T`, which operand 0 fixes. `value.nests(x)` is true when a container holding `x` one level deeper stays within `VALUE_DEPTH_LIMIT`; it takes any `T`, since a function or trait object counts no depth. For the other three, `T` must not contain a function, environment, trait object, open parameter or `Never`; otherwise the verifier reports `ShapeMismatch("value without functions", T)`. Intrinsics that allocate are `MayTrap(Resource)`. `trap.text` records the text of the trap that follows it, so it is `Effectful` (dump `[effect]`): its `Unit` result is never used, and dead-value elimination must never delete it. The rest are `Total`. The Phase 0 VM rejects every intrinsic with `SHK-B001`, so the interpreter's routing is unchanged. No new `ViolationKind`, `Exit` or trap class is added.

The self-hosted reader, dumper and verifier mirror all of this (`compiler/{ir,dump,verify}.shiki`). The intrinsic table there is generated from the Rust macro. The `selfhost_ir` corpus gains three cases:

- `f64_char_and_intrinsics` (accepted);
- `f64_char_lowered_from_source` (accepted);
- `bad_intrinsics_and_orderings`, which rejects operand and result types, arity, `F64`/`Bool` orderings and a function inside a generic operand.

All three round-trip byte for byte, and their reports match the Rust verifier line for line on every target.

### Lowering

For wasm-gc, lowering is lazy: `lower_reachable(checked, ["main"])` lowers only what `main` reaches. A function outside the subset that `main` never calls no longer rejects the program. An unsupported construct in a reachable function is still reported at its own span.

`shiki run` and `shiki build` link the prelude as the hidden module `std.wasmgc_prelude`, for `--target wasm-gc` only. The prelude is `crates/shiki-interpreter/src/ir/prelude.shiki` (about 280 functions). Lowering resolves builtin types and methods to prelude declarations by name:

- `Map`, `Set`, `Deque`, `Iterator` and `BinaryHeap` become the structs `WgMap`, `WgSet`, `WgDeque`, `WgIter` and `WgHeap`;
- a method `m` on a value of kind `k` becomes `k_m`, where `k` is one of `int`, `f64`, `char`, `string`, `array`, `option`, `map`, `iter`, …;
- a static call `T.m` becomes `t_m`;
- a declaration named `intrinsic_<group>_<name>` becomes `Op::Intrinsic`.

Without the prelude these remain unsupported, so every other target and pipeline is unaffected.

The prelude's data structures trade speed for a small, verifiable Core:

- `Map` and `Set` are arrays kept sorted under `value.cmp`, with binary search and a linear copy on insert;
- `BinaryHeap` is a sorted array (best first);
- an iterator is lazy, as the evaluator's `Pipeline`: `WgIter { next, bound, back }`, where `next()` gives the first item and the iterator of the rest, or `None`. Pulling never changes the iterator, so a reused iterator starts again. Every adapter pulls on demand, so `take`, `skip`, `take_while`, `any`, `all`, `find`, `position`, `nth`, `first` and `break` never compute an item the interpreter skips, and `(0..<n).take(k)` computes `k` items. `bound` is `cursor::upper_bound` (`-1` for none): `zip` stops pulling its left side once the right side's bound is reached. `back` is the lazy reverse of an array, string, `Deque` or range under `map`, `filter` and `filter_map` (`cursor::Cursor::new`); any other `rev()` buffers on its first pull. `for x in it` pulls one item per iteration. `nth` with a negative count traps with `SHK-R007` like `take` and `skip`.

Iteration order, `Debug` text and stable sorting (merge sort) match the interpreter. `for k in map` visits the keys, as the evaluator's `Source::Keys`.

Depth follows the evaluator's `Value::depth` (`SHK-R005`). A prelude collection stores the evaluator's depth whatever arrays hold it: a `Map` is the depth of its values array (one above its deepest value), a `Deque` or `BinaryHeap` that of its items array, and a `Set` 1. Prelude functions count depth but never trap on it: their backing arrays, tuples, `Option` steps and `WgOr` results are not values of the program. Where the evaluator checks, the prelude checks with `value.nests` and returns `WgFail("SHK-R005 value depth limit exceeded")`, so the trap is at the program's call: `Map.insert`, `update` and `upsert`, `Deque.push_back` and `push_front`, `BinaryHeap.push` and `Array.filled`. An iterator's depth is 1; the evaluator adds the depth of its source and closures, which is not mirrored. `crates/shiki-cli/tests/wasmgc.rs` pins these in `lazy_iterators_short_circuit`, `prelude_collection_depth` and `f64_display_matches_rust`.

Further lowering rules:

- **`for` loops.** `for p in xs` lowers to an indexed loop over an array. Other collections go through the prelude's `k_items`. `a..<b` and `a..=b` used as values become prelude ranges.
- **String patterns.** Matches on string literals lower to equality chains.
- **`assert`.** It reports the interpreter's comparison message.
- **Invariant constructors.** Their generated bodies are lowered.
- **Quantities.** Each printed unit becomes a record ADT named `@quantity:<unit>` with one `F64` field. Arithmetic unwraps the magnitudes and rewraps them when the checked type is a quantity. `@to`, `@format_unit` and the `in_*` methods are lowered too.

### Dynamic traps

`panic`, `todo`, `unreachable`, `unwrap`, `expect` and failing prelude preconditions build their diagnostic text at run time. Prelude functions that can fail return `WgOr[T]`: `WgOk(T)` or `WgFail("SHK-Rnnn message")`. The call site matches on it. A failure lowers to `intrinsic trap.text(text)` followed by `Exit::Trap { code: "SHK-R012", message: "computed" }`. The emitter prints the text into a capture (print kinds 9 then 11). The host's `trap` then replaces the site's code with the first eight characters of the computed text and its message with the rest. Cleanup handlers and the first-fault rule of ADR 0283 are unchanged.

### Host contract

ADR 0283's `frame`, `trap` and `print` stay. `print` gains these kinds:

| Kind | Meaning |
| ---: | --- |
| 7 | `F64` with op `0` display (`{}`), `1` exponent (`{:e}`), `2 + n` fixed (`{:.n}`), `32` quantity magnitude (`{:e}` outside 1e-6..1e9), `64 + n` exponent fixed (`{:.ne}`) |
| 8 | `Char`, quoted when op is 1 |
| 9 | start a capture of the output |
| 10 | unused; `math` ops 34 and 35 convert case |
| 11 | take the captured text as the computed trap text |

Two imports are optional. The emitter imports each one only when some instruction needs it:

- `math(i32 op, f64 a, f64 b) -> f64`. Ops 0–3 are rem, pow, atan2 and hypot. Ops 4–17 are sin, cos, tan, asin, acos, atan, exp, ln, log10, log2, sinh, cosh, tanh and cbrt. Op 32 parses the captured text as Rust's `str::parse::<f64>` (NaN on failure). Op 33 says whether that text parses. Ops 34 and 35 convert the captured text to upper and lower case. They answer 1 when the result would be over 1 MiB, after recording the text of the trap that the module raises next ([ADR 0354](0354-linear-string-positions-and-accumulation.md)). Ops 64–69 give the Unicode properties whitespace, alphabetic, numeric, alphanumeric, uppercase and lowercase of the scalar `a`. The runner's transcendentals are the `fmath` port the JavaScript backend already uses for parity with the interpreter.
- `take(i32 i) -> i32`. With `i = -1` it takes the captured text, ends the capture and returns the text's UTF-8 length. With `i >= 0` it returns byte `i` of that text. `F64` text, `str.upper`/`str.lower` and `value.text` build strings this way.

Imports precede defined functions, so the used host functions take the first indices. An unreachable stub body fills each unused slot after them, which keeps the five host slots and every later index fixed. Basic `F64` arithmetic, `sqrt`, rounding, min/max, `powi`, comparisons and conversions are native Wasm instructions and need no import. Display text follows Rust's `{}`, the shortest round-trip digits; when two shortest decimals are equally close, Rust takes the larger and ECMAScript the even last digit, so the loader corrects the tie as the JavaScript runtime's `shortest` does (`1000000000000000.25` prints `1000000000000000.3`). Fixed and exponent-fixed text uses exact BigInt decimal expansion with round-half-even, so it matches Rust's formatting.

## Imports and size per module

Each row is a fixture in `crates/shiki-cli/tests/wasmgc/std/`, plus `examples/units.shiki`. Each fixture imports its module unmodified. `pure_standard_library` checks that each one matches the interpreter with and without `--format=json`.

Sizes are in bytes from a debug build of `shiki` on Node 26.13.0, gzip level 9 with a zero timestamp. The loader is the Node runner that `shiki run --target wasm-gc` executes: `crates/shiki-cli/src/backend/wasmgc.js` with `javascript/fmath.mjs` inlined, the same for every row. Nothing else ships: no WASI runtime, packages or sidecar data. Node is an external prerequisite.

| Module | Host imports (`shiki:host`) | Needs `math` for | Wasm | Wasm gzip | Loader | Loader gzip |
| --- | --- | --- | ---: | ---: | ---: | ---: |
| `std.geometry` | frame, trap, print, math, take | `sin`, `cos`, `hypot` | 70584 | 20129 | 42356 | 14275 |
| `std.graph` | frame, trap, print, take | — | 128954 | 36893 | 42356 | 14275 |
| `std.units` | frame, trap, print, math, take | `f64.parse`, `is_whitespace` (number parsing) | 102628 | 30636 | 42356 | 14275 |
| `examples/units.shiki` | frame, trap, print, take | — | 10446 | 3978 | 42356 | 14275 |
| `std.fsm` | frame, trap, print, take | — | 71673 | 21937 | 42356 | 14275 |
| `std.markdown` | frame, trap, print, math, take | `is_whitespace`, `is_alphanumeric` | 153722 | 46677 | 42356 | 14275 |
| `std.schema` | rejected before execution (`SHK-B001`, `Json.parse_value` / `Regex.is_match`, #485) | — | — | — | — | — |

The import signatures are:

| Import | Signature |
| --- | --- |
| `shiki:host.frame` | `(i32) -> i32` |
| `shiki:host.trap` | `(i32, i64, i64, i64) -> ()` |
| `shiki:host.print` | `(i32, i32, i64) -> ()` |
| `shiki:host.math` | `(i32, f64, f64) -> f64` |
| `shiki:host.take` | `(i32) -> i32` |

A program with no `F64` transcendentals, parsing, Unicode properties or text building imports only `frame`, `trap` and `print`. The interpreter crate's wasmgc test pins this.

Reproduce from the repository root:

```sh
cargo test --locked -p shiki-interpreter --test wasmgc
cargo test --locked -p shiki-cli --test wasmgc --test selfhost_ir
cargo build --locked -p shiki-cli
python3 - <<'PY'
from pathlib import Path
from subprocess import run
from tempfile import TemporaryDirectory
import gzip
def leb(b, i):
    r = s = 0
    while True:
        x = b[i]; i += 1; r |= (x & 0x7f) << s; s += 7
        if x < 0x80: return r, i
def imports(raw):
    i, out = 8, []
    while i < len(raw):
        sid = raw[i]; size, j = leb(raw, i + 1)
        if sid == 2:
            n, k = leb(raw, j)
            for _ in range(n):
                for part in range(2):
                    l, k = leb(raw, k); name = raw[k:k + l].decode(); k += l
                    if part: out.append(name)
                k += 1; _, k = leb(raw, k)
        i = j + size
    return out
gz = lambda raw: len(gzip.compress(raw, compresslevel=9, mtime=0))
srcs = sorted(Path("crates/shiki-cli/tests/wasmgc/std").glob("*.shiki")) + [Path("examples/units.shiki")]
with TemporaryDirectory() as tmp:
    for src in srcs:
        dst = Path(tmp) / (src.stem + ".wasm")
        r = run(["target/debug/shiki", "build", src, "--target", "wasm-gc", "-o", dst],
                capture_output=True, text=True)
        if r.returncode:
            print(src, "rejected:", r.stderr.splitlines()[0]); continue
        raw = dst.read_bytes()
        print(src, len(raw), gz(raw), ",".join(imports(raw)))
js = Path("crates/shiki-cli/src/backend/wasmgc.js").read_text().replace(
    "/* fmath */", Path("crates/shiki-cli/src/backend/javascript/fmath.mjs").read_text()).encode()
print("loader", len(js), gz(js))
PY
```

## Consequences

- The modules are large because the prelude's generic collections are monomorphized per element type. Lazy iterators add a closure per item and per adapter. Size reduction (sharing `value.cmp` helpers) is left for later.
- `Map`/`Set` inserts and `BinaryHeap` pushes cost linear time.
- #485 replaces the `math` and `take` text paths with JS String Builtins in browsers and edge runtimes. It also adds the `Json`/`Regex`/`Crypto` bindings that `std.schema` needs.
