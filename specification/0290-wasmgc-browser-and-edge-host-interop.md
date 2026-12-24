# 0290 — WasmGC browser and edge host interop

- **Status** Accepted
- **Date** 2026-12-19
- **Tracks** [#485](https://github.com/ks250206/shiki-lang/issues/485) and [#455](https://github.com/ks250206/shiki-lang/issues/455), Phase 3b
- **Extends** [ADR 0288](0288-wasmgc-pure-standard-library.md)
- **Follow-up** [#486](https://github.com/ks250206/shiki-lang/issues/486) / [#487](https://github.com/ks250206/shiki-lang/issues/487): effect handlers and async/Channel state machines

## Decision

`--target wasm-gc` adds browser- and edge-portable host interop for **`wasm:js-string` builtins** (with automatic fallback when unavailable or disabled), capability-gated **`Json`**, **`Regex`**, and **`Crypto`** host boundaries, pure **`Bytes.utf8` / `Bytes.from_utf8`**, and synchronous **`main() -> Result[T, E]` / `Option[T]` (`SHK-R011`)** exit reporting.

Unmodified **`std.schema`** (blocked in ADR 0288 only on `Json.parse_value` and `Regex.is_match`), **`std.serde`**, **`std.regex`**, and **`std.crypto`** programs now execute end-to-end on `--target wasm-gc` and match `--target interpreter` byte for byte on stdout, exit code, and diagnostics (text and `--format=json`).

The portable host glue (`crates/shiki-cli/src/backend/wasmgc/{host,json,regex,crypto}.mjs`) uses **zero Node-only APIs** (`require`, `node:*`, `Buffer`, `process` are absent and pinned by tests). `host.mjs` is directly importable as a standard ES module (importing `./json.mjs`, `./regex.mjs`, `./crypto.mjs`, and `../javascript/fmath.mjs` directly, with no template-substitution placeholders); `wasmgc::portable_host()` can also bundle it into a single self-contained `.mjs` file by stripping relative imports and inlining the sibling modules. It relies exclusively on Web Standard primitives (`TextEncoder`, `TextDecoder("utf-8", { ignoreBOM: true })`, `DataView`, `Uint8Array`, `BigInt`, `RegExp`, `WebAssembly`), running identically across browsers, Cloudflare Workers, Deno, Bun, and Node.js 24+.

### `wasm:js-string` presence and fallback

Shiki strings remain UTF-8 `(array (mut i8))` inside WasmGC so `byte_len()`, Unicode scalar indexing, and code-point ordering (`value.cmp`) never depend on UTF-16 code-unit order. Across the host boundary, `--target wasm-gc` supports three execution modes with identical semantics:

1. **Native `wasm:js-string` ON (`SHIKI_WASMGC_JS_STRING=on` or `auto`, default):**
   - `wasmgc::emit_with_options(v, EmitOptions { js_string_builtins: true })` emits `wasm:js-string.{fromCharCodeArray, intoCharCodeArray, length}` imports only when strings cross the host boundary, together with `shiki:host.print_str` / `shiki:host.take_str`.
   - Inside Wasm, UTF-8 `(array (mut i8))` converts in one pass to/from a WasmGC `(array (mut i16))` buffer (`utf16_len <= utf8_len` always holds for valid UTF-8). Surrogate pairs encode/decode 4-byte UTF-8 scalars (`U+10000..U+10FFFF`); lone surrogates received from JS are replaced with `U+FFFD` (`EF BF BD`) so WasmGC strings always uphold the valid UTF-8 invariant.
   - Engines with `{ builtins: ["js-string"] }` (Node 24+, Chrome/V8, Firefox, Safari, Cloudflare Workers, Deno) compile these imports as inline engine builtins without JS call overhead.
2. **JS polyfill fallback (`SHIKI_WASMGC_JS_STRING=polyfill`, `jsStringBuiltins: "off"`, pre-compiled `WebAssembly.Module`, or runtimes ignoring `{ builtins: ["js-string"] }`):**
   - When a module imports `wasm:js-string`, the emitter exports two 4-instruction array accessors (`__shiki_u16_get`, `__shiki_u16_set`).
   - After compiling `bytes` (or accepting a pre-compiled `WebAssembly.Module`), `instantiate()` inspects `WebAssembly.Module.imports(module)`: whenever any `wasm:js-string` import remains unresolved (and the caller did not supply a custom `options.imports["wasm:js-string"]`), `host.mjs` automatically supplies the chunked JS fallback object so the **same `.wasm` binary** executes with zero semantic divergence — even on runtimes that silently ignore `{ builtins: ["js-string"] }`.
   - Disabling the polyfill (`allowJsStringPolyfill: false`) or instantiating raw without `{ builtins: ["js-string"] }` fails deterministically with `WasmGcHostError("SHK-B002", ...)`, `TypeError` (omitted namespace), or `WebAssembly.LinkError` (missing import function).
3. **Pure UTF-8 byte-bridge fallback (`SHIKI_WASMGC_JS_STRING=off`, `EmitOptions { js_string_builtins: false }`):**
   - Emits **zero** `wasm:js-string` imports and **zero** `__shiki_u16_*` exports; strings cross exclusively as UTF-8 bytes via `shiki:host.{print, take}` using `TextEncoder` / `TextDecoder("utf-8", { ignoreBOM: true })` (`ignoreBOM: true` preserves leading `U+FEFF` verbatim).

### Capability-gated host boundaries and required permissions

Unused optional imports are omitted completely (no dead stub bodies). Each external boundary occupies its own import namespace so hosts can inspect `requiredCapabilities(module)` via `WebAssembly.Module.imports(module)` and enforce least-privilege permissions **before** instantiation:

| Capability / Permission | Wasm import namespace | Imported functions (only emitted when reached) | Required host APIs | Denied-policy behavior |
| --- | --- | --- | --- | --- |
| Core runtime (always) | `shiki:host` | `frame`, `trap`, `print`; optional `math`, `print_str`/`take_str` (ON) or `take` (OFF) | `DataView`, `TextEncoder`/`TextDecoder`, `fmath` (if `math`) | `WebAssembly.LinkError` |
| JS String Builtins (optional) | `wasm:js-string` | `fromCharCodeArray`, `intoCharCodeArray`, `length` | `{ builtins: ["js-string"] }` or JS polyfill (`__shiki_u16_*`) | `SHK-B002` / `WebAssembly.LinkError` |
| `permissions.json` | `shiki:json` | `parse`, `quote`, `next_tag`, `next_int`, `next_f64`, `next_str`, `error` | Pure ES2020 RFC 8259 tape parser (`wasmgc/json.mjs`, 16 MiB / 1M values / depth 64) | `WasmGcHostError("SHK-B002")` before `main()` |
| `permissions.regex` | `shiki:regex` | `exec`, `next_int`, `next_str` | Pure ES2020 Rust-`regex` parity engine (`javascript/regex.mjs` + `wasmgc/regex.mjs`) | `WasmGcHostError("SHK-B002")` before `main()` |
| `permissions.crypto` | `shiki:crypto` | `arg`, `exec`, `take_byte`, `error` | Pure ES2020 synchronous crypto (`wasmgc/crypto.mjs`: SHA-256/512, HMAC, HKDF, AES-256-GCM, Ed25519, PBKDF2-HMAC-SHA256) | `WasmGcHostError("SHK-B002")` before `main()` |

`take(-1)` ends a capture and returns its byte length; `take(i)` reads byte `i`. Modules that redirect the console (ADR 0280, #639) also open a measured capture with `print(1, 9, 0)` and call `take(-2)` for its UTF-8 size so far, so that a value stops at the 64 KiB limit while it is rendered. Such a module needs the `host.mjs` of the same release.

- **`Json` (`std.serde` / `std.schema`):** `Json.parse_value` lowers to `json.parse` + a lazily synthesized recursive Core IR reader (`std::wasmgc_prelude::__json_read_value`) over the flat event tape (`Null`/`Bool`/`Int`/`Float`/`Text`/`List`/`Object`), matching `standard/serde.rs` duplicate-key and UTF-8 byte-offset error messages (`JSON byte N: ...`). `Json.encode(s: String)` lowers to `json.quote_string` with the 16 MiB bound.
- **`Regex` (`std.regex` / `std.schema`):** All 16 `Regex.*` primitives (`escape`, `is_match`, `find`, `find_all`, `find_span`, `find_all_spans`, `replace`, `replace_all`, `replace_expand`, `replace_all_expand`, `segments`, `capture`, `capture_named`, `captures`, `captures_all`, `split`) lower through `std.wasmgc_prelude` to `regex.exec`/`regex.int`/`regex.str` and execute on Shiki's portable Rust-`regex` parity engine (Unicode scalar offsets and UTF-8 byte offsets reported separately, literal `{` compatibility per ADR 0222, exact error messages). Because fast-path patterns delegate to host JS `RegExp`, matching uses backtracking execution and does **not** share Rust `regex`'s linear-time worst-case complexity guarantee on untrusted or adversarial patterns.
- **`Crypto` (`std.crypto`):** All 12 `Crypto.*` primitives (`hmac_sha256[_verify]`, `hmac_sha512[_verify]`, `hkdf_sha256`, `aes256gcm_{seal,open}`, `ed25519_{public,sign,verify}`, `password_{hash,verify}`) run synchronously without `node:crypto` (since `crypto.subtle` is async and unavailable synchronously inside WasmGC). Verifiers use constant-time byte comparisons, Ed25519 enforces canonical point encodings and cofactorless verification matching `aws-lc-rs` / `ed25519-dalek`, and secret buffers are zeroized in `finally` blocks.
- **`Bytes` (`std.bytes`):** `Bytes.utf8` and `Bytes.from_utf8` (used by `std.schema`'s `$ref` percent-decoder) run purely inside WasmGC prelude code with strict RFC 3629 UTF-8 validation (rejecting lone surrogates `U+D800..U+DFFF`, overlong encodings, truncated sequences, `> U+10FFFF`, and bytes outside `0..255`).

### Core IR, self-hosted compiler, and WasmGC codegen refinements

- **Core IR & self-hosted lockstep:** Added 18 intrinsics to `ir/intrinsic.rs` (`int.bit_and`, `int.bit_or`, `int.bit_xor`, `int.shl`, `int.shr`, `json.{parse,error,next_tag,next_int,next_f64,next_str,quote_string}`, `regex.{exec,int,str}`, `crypto.{exec,bytes,error}`), mirrored in `compiler/ir.shiki` with the new `host_boundary_intrinsics` corpus case in `compiler/ir_corpus.shiki`. No `IrTy`, `Op`, `Exit`, or `ViolationKind` variants changed.
- **Synchronous `main` exit status (`SHK-R011`):** When `main` returns `Result[T, E]` or `Option[T]`, `wasmgc::emit` exports a `() -> ()` wrapper that traps with `SHK-R011` (and the unquoted display of `E`, or `"main returned None"`) matching `eval.rs` byte for byte, instead of silently exiting `0`.
- **O(1) `br_table` dispatch and liveness-based local coloring:** Replaced the linear `if pc == k` dispatch chain with `br_table` and added bitset liveness coloring + block-local scratch pooling in `wasmgc/emit.rs`. On large functions like `std.schema.validate_value`, this reduces WasmGC local counts from 6,095 to minimal live slots, preventing V8 Turboshaft `WasmGCTypeAnalyzer::CreateMergeSnapshot` Zone OOM and shrinking `.wasm` gzip sizes by 13%–28% across existing stdlib workloads.

## Runtime compatibility

| Runtime | `wasm:js-string` ON | Polyfill fallback | UTF-8 bridge OFF | Notes |
| --- | :---: | :---: | :---: | --- |
| Node.js 24+ (tested on v26.13.0) | ✅ | ✅ | ✅ | CLI runner (`wasmgc.js`) uses a 256 MiB stack Worker |
| Chrome / Edge / Firefox / Safari (modern WasmGC) | ✅ | ✅ | ✅ | Import `host.mjs` directly as ES module; zero Node APIs |
| Cloudflare Workers | ✅ | ✅ | ✅ | V8 WasmGC + `wasm:js-string`; zero `nodejs_compat` required |
| Deno / Bun | ✅ | ✅ | ✅ | Standard WebAssembly + ES modules; zero Node APIs |

## Measurements (`wasm:js-string` ON vs OFF & JS glue sizes)

Measured from a debug build of `shiki` on macOS arm64 with Node.js v26.13.0, gzip level 9 with `mtime=0`.

### Per-workload `.wasm` sizes and capability imports

| Fixture / Module | Capabilities (`shiki:*`) | ON raw (B) | ON gzip (B) | ON imports | OFF raw (B) | OFF gzip (B) | OFF imports |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `std.geometry` | `host`, `math` | 68,344 | 17,486 | 9 | 67,226 | 16,951 | 5 |
| `std.graph` | `host` | 118,071 | 28,500 | 8 | 116,954 | 28,095 | 4 |
| `std.units` | `host`, `math` | 96,487 | 24,977 | 9 | 95,285 | 24,436 | 5 |
| `examples/units.shiki` | `host` | 11,101 | 3,870 | 8 | 10,000 | 3,376 | 4 |
| `std.fsm` | `host` | 69,612 | 19,364 | 8 | 68,476 | 18,830 | 4 |
| `std.markdown` | `host`, `math` | 142,393 | 34,623 | 9 | 141,267 | 33,994 | 5 |
| **`std.schema`** | `host`, **`json`**, **`regex`** | **204,064** | **39,468** | **17** | **202,983** | **38,923** | **13** |
| **`std.serde` (`json.shiki`)** | `host`, `math`, **`json`** | **54,352** | **15,071** | **16** | **53,256** | **14,543** | **12** |
| **`std.regex` (`regex.shiki`)** | `host`, **`regex`** | **30,743** | **8,967** | **10** | **30,144** | **8,486** | **7** |
| **`std.crypto` (`crypto.shiki`)** | `host`, **`crypto`** | **30,999** | **8,946** | **12** | **29,897** | **8,415** | **8** |
| **Unicode (`unicode.shiki`)** | `host`, **`json`**, **`regex`** | **44,068** | **12,269** | **18** | **42,997** | **11,752** | **14** |

`wasm:js-string` ON adds ~1.1 KB raw (~500 B gzip) per `.wasm` module for the UTF-8 <-> UTF-16 helpers and `__shiki_u16_*` fallback accessors, while replacing per-byte `print(0, 3, b)` / `take(i)` host-call loops with single-call bulk string transfers.

### Portable JS helper glue sizes

| Component | Purpose | Raw (B) | Gzip (B) | Node-only APIs |
| --- | --- | ---: | ---: | :---: |
| `wasmgc/host.mjs` | Core host, capability checker, `wasm:js-string` probe & polyfill | 17,517 | 5,634 | None |
| `javascript/fmath.mjs` | Bit-exact IEEE 754 transcendentals (`shiki:host.math`) | 33,582 | 11,221 | None |
| `wasmgc/json.mjs` | RFC 8259 JSON parser & string quoter (`shiki:json`) | 9,636 | 2,927 | None |
| `javascript/regex.mjs` + `wasmgc/regex.mjs` | Rust-`regex` parity engine + WasmGC adapter (`shiki:regex`) | 78,387 | 21,785 | None |
| `wasmgc/crypto.mjs` | Synchronous SHA-256/512, HMAC, HKDF, AES-256-GCM, Ed25519, PBKDF2 (`shiki:crypto`) | 25,053 | 8,239 | None |
| **Combined portable ES module bundle** | All browser/edge capabilities in one `.mjs` (`portable_host()`) | **163,434** | **48,619** | **None** |
| `wasmgc.js` (CLI runner wrapper) | Node CLI `worker_threads` + `fs` adapter executed via temp `runner.mjs` (imports `./host.mjs`) | 814 | 434 | `node:fs`, `node:worker_threads` |

## Reproducible verification

```sh
cargo test --locked -p shiki-interpreter --test wasmgc --test guide
cargo test --locked -p shiki-cli --test wasmgc --test selfhost_ir
cargo build --locked -p shiki-cli
python3 - <<'PY'
from pathlib import Path
from subprocess import run
from tempfile import TemporaryDirectory
import gzip, os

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
                l1, k = leb(raw, k); mod = raw[k:k+l1].decode(); k += l1
                l2, k = leb(raw, k); name = raw[k:k+l2].decode(); k += l2
                out.append(f"{mod}.{name}")
                k += 1; _, k = leb(raw, k)
        i = j + size
    return out

gz = lambda raw: len(gzip.compress(raw, compresslevel=9, mtime=0))
srcs = sorted(Path("crates/shiki-cli/tests/wasmgc/std").glob("*.shiki")) + [Path("examples/units.shiki")]
with TemporaryDirectory() as tmp:
    for src in srcs:
        for mode in ("on", "off"):
            dst = Path(tmp) / f"{src.stem}-{mode}.wasm"
            env = {**os.environ, "SHIKI_WASMGC_JS_STRING": mode}
            run(["target/debug/shiki", "build", src, "--target", "wasm-gc", "-o", dst], check=True, env=env)
            raw = dst.read_bytes()
            print(src.name, mode, len(raw), gz(raw), len(imports(raw)))
PY
```

## Consequences

- `std.schema`, `std.serde`, `std.regex`, and `std.crypto` run unmodified on `--target wasm-gc` across browsers, edge workers, Deno, Bun, and Node 24+ with zero Node-only dependencies in the core host glue.
- Tree-shaking or per-capability splitting of the JS glue (shipping only `host.mjs` + `json.mjs` when `shiki:regex`/`shiki:crypto` are unused) is directly supported by the modular file layout under `crates/shiki-cli/src/backend/wasmgc/`.
- Typed `@serde` struct codecs (`Json.encode` / `Json.decode` on arbitrary user structs), `Async`/`Task`, and OS I/O remain rejected before execution with `SHK-B001`.
