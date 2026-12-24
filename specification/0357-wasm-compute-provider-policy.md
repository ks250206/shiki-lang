# ADR 0357 — Wasm compute provider connection policy and required features

- **Status:** Accepted
- **Date:** 2026-12-23
- **Tracks:** [#642](https://github.com/ks250206/shiki-lang/issues/642) (Phase 15.2a, Epic [#634](https://github.com/ks250206/shiki-lang/issues/634))
- **Related:** [ADR 0313](0313-prebuilt-stdlib-provider-archives.md), [ADR 0290](0290-wasmgc-browser-and-edge-host-interop.md), [ADR 0335](0335-wasip2-direct-component-target.md), [ADR 0349](0349-host-provider-abi-v2.md)

## Scope

This ADR fixes the inventory of compute provider functions used by the standard
library, the current connection status on `wasm` (WASI Preview 1), `wasip2`,
and `wasm-gc`, and the method to provide each function/domain on `wasm-gc`.
It also fixes the boundary copy, error and release contract in regression
tests. Individual standard-module implementations remain in
[#643](https://github.com/ks250206/shiki-lang/issues/643),
[#644](https://github.com/ks250206/shiki-lang/issues/644), and later issues.

The following versions and ABIs are **unchanged**: Runtime ABI 3, Slot ABI 3,
Computational Provider ABI 1 (`SHIKI_PROVIDER_ABI_VERSION == 1`), Provider v1
headers and symbols, and Host Provider ABI 2. The Native Host Provider ABI v2
is not ported to Wasm. No Header, Slot, Frame, Context, descriptor, or Rust
object layout crosses a Wasm host boundary.

## Current connection status

The two tables below record the status when #642 fixed this policy.
[Implementation of #643](#implementation-of-643) describes what changed since.

### WASI (`--target wasm` / `--target wasip2`)

`compiler/wasmgc.shiki` emits `shiki:providers` calls only when a reachable
`provider.call` or `dense.exchange` exists. `crates/shiki-cli/src/provider_link.rs`
links the prebuilt `crates/shiki-providers` reactor archive with the guest
module and keeps two isolated linear memories: memory 0 belongs to the guest
and memory 1 belongs to the provider reactor. Both `wasm` and `wasip2` use the
same reactor and `provider.call`/`dense.exchange` lowering; `wasip2` only adds
the component adapter (ADR 0335). The provider facade modules in
`crates/shiki-cli/src/providers/` are selected at compile time.

The current inventory is:

| Domain (provider export) | Standard modules / entry points | Operations in the reactor | Current WASI status |
| --- | --- | --- | --- |
| `crypto` (`shiki_provider_v1_crypto`, plus `shiki-jose`) | `std.crypto`, `std.jwt`, `std.session`, `std.hash` (SHA-256/512; used by `std.otp` and `std.cache`) | `sha256`, `sha384`, `sha512`, `hmac_sha256`, `hmac_sha256_verify`, `hmac_sha512`, `hmac_sha512_verify`, `hkdf_sha256`, `pbkdf2_sha256`, `aes256gcm_seal`, `aes256gcm_open`, `ed25519_keypair`, `ed25519_public`, `ed25519_sign`, `ed25519_verify`, `rs256_sign`, `rs256_verify`, `es256_sign`, `es256_verify` | Embedded reactor. `providers/crypto.shiki` covers HMAC/HKDF/AES/Ed25519/RS256/ES256. `providers/hash.shiki` covers only SHA-256/512 and CRC-32. `password_hash`/`password_verify` are missing from the facade (the archive has `pbkdf2_sha256`). `sha384` and `ed25519_keypair` are archive-only operations. Single-shot SHA-256/512 has a 16 MiB interpreter byte limit (1 MiB only when the interpreter itself is compiled to Wasm, as in the Playground) via `crates/shiki-interpreter/src/standard/binary.rs:167-170` and `standard/common.rs:44-48`; the provider `sha256`/`sha512` implementations do not enforce that limit, so #643 must enforce 16 MiB when exposing SHA-256/512 in `shiki:crypto`. |
| `pattern` (`shiki_provider_v1_pattern`) | `std.regex`, `std.schema` | `escape`, `compile`, `capture_names`, `capture`, `captures`, `captures_all`, `segments`, `replace`, `replace_all`, `replace_expand`, `replace_all_expand`, `is_match`, `find`, `find_all`, `split`, `error` | Embedded reactor, full facade. Facade uses packed JSON byte ranges and encodes/decodes UTF-8 across the boundary; `error` returns interpreter-style messages. |
| `calendar` (`shiki_provider_v1_calendar`) | `std.time` | `parse`, `format`, `zone`, `to_timestamp`, `resolve`, `strftime`, `strptime`, `to_civil`, `offset`, `next_transition`, `previous_transition` | Embedded reactor. `providers/time.shiki` uses `parse`, `format`, `strftime` and pure helpers; the full `std.time` API is not yet exposed by that facade (missing `date`, `date_parts`, `format_millis`, `parse_with`, `resolve`, `to_date`, `at_midnight`, date arithmetic, duration helpers, etc.). |
| `compress` (`shiki_provider_v1_compress`) | `std.compress`, `std.archive`, `std.zarr` | `gzip_compress`, `gzip_decompress`, `zlib_compress`, `zlib_decompress`, `deflate_compress`, `deflate_decompress`, `zstd_compress`, `zstd_decompress` | Embedded reactor, full archive. `providers/compress.shiki` omits the pure wrappers `gzip_text`/`gunzip_text`; it uses both `provider.call` and `dense.exchange` (`*_bytes` operations). Current provider limits are 64 MiB output and 1..=64 MiB decompression. The contract is interpreter and JS: 16 MiB (`javascript/compress.mjs:3` host `BYTE_LIMIT`); Native and WASI: 64 MiB through the shared provider archive (`crates/shiki-providers/src/compress.rs:8`, ADR 0313 line 63). Reconciling this divergence in #643 affects Native as well as WASI. |
| `raster` (`shiki_provider_v1_raster`) | `std.image` | `dimensions`, `decode`, `png`, `jpeg` | Embedded reactor for the four codec operations (PNG/JPEG <= 16,384 per side, <= 16,777,216 pixels, <= 64 MiB allocation). Pixel operations (`crop`, `resize`, `gray`, `convolve`, `flip_*`, `rotate90`, `gray1`, `nhwc`/`nchw`) currently use the interpreter/native `Raster.*` runtime operations and are absent from the provider facade. |
| `binary` (`shiki_provider_v1_binary`) | `std.bytes`, `std.ui`, std modules using `Bytes.*` | `decode`/`encode` labels `latin1-strict`, `base64`, `base64url`, `f32be`, `f32le`, `f64be`, `f64le`, `utf-8`, `shift_jis`, `windows-1252`, UTF-16LE/BE, and other `encoding_rs` labels | Embedded reactor. `providers/bytes.shiki` keeps pure `hex`/`from_hex`, byte-array operations and endian helpers; uses the reactor for character-set/base64/float labels. Pure `std.octets.Bytes`/`ByteBuf` prelude supplies the methods; no separate provider entry for pure byte operations. |
| `unicode` (`shiki_provider_v1_unicode`) | `std.text` (the eight normalization functions only) | `normalize`, `is_normalized` | Embedded reactor, full facade (ADR 0385). A program that imports `std.text` without normalizing does not link the reactor. Limit: 1 MiB of UTF-8 for the input and the result. |
| `exact` (`shiki_provider_v1_exact`) | `std.exact` | BigInt: `parse`, `format`, `neg`, `abs`, `add`, `sub`, `mul`, `div`, `rem`, `cmp`/`compare`, `gcd`, `pow`, `isqrt`; Rational: `parse`, `format`, `neg`, `abs`, `add`, `sub`, `mul`, `div`, `cmp`, `numer`, `denom`, `to_decimal`, `to_bigfloat`; Decimal: `parse`, `format`, `neg`, `abs`, `add`, `sub`, `mul`, `div`, `round`, `cmp`; BigFloat: `parse`, `format`, `add`, `sub`, `mul`, `div`, `cmp`, `to_decimal`; Interval: `new`, `add`, `sub`, `mul`, `div` | Embedded reactor, full facade. Limits: 1 MiB text, 3,483,295 bits, scale 0..=1024, BigFloat 2..=4096 bits. |
| `formats` (`shiki_provider_v1_formats`) | `std.serde`, `std.schema`, `std.data`, `std.hdf5`, `std.csv` (typed codecs), `std.netcdf`/`parquet`/`tiff`/`zarr` (through serde/build) | Generic `parse`/`serialize` for `json`, `toml`, `yaml`; typed packets `decode_toml`, `encode_toml`, `decode_yaml` (optional schema hint), `encode_yaml` | Embedded reactor. `providers/serde.shiki` patches `Json.parse_value`/`Json.encode(String)` to pure Shiki cursor/quote code and routes typed TOML/YAML to `dense.exchange`. JSON/TOML/YAML limits are 4 MiB (generic/typed output) and 16 MiB for the wire packet. |
| `science` (`shiki_provider_v1_science`) | `std.science`, `std.netcdf`, `std.hdf5`, `std.parquet`, `std.tiff`, `std.zarr`, `std.random`, `std.ident`, `std.uuid` (MD5/SHA-1 via digest hooks), `std.nanoid`, `std.ulid` | `SciFormat`: `tiff_decode`, `tiff_decode_raw`, `tiff_encode_strips`, `tiff_encode_raw`, `pack`, `unpack`, `netcdf_decode`, `netcdf_encode`, `hdf5_inspect`, `hdf5_decode`, `parquet_decode`, `parquet_encode`; `Digest`: `init`, `update`, `finish`; `Random`: `next_u64`, `next_f64`, `next_int`, `next_range`, `next_normal`, `next_exponential`, `next_poisson`, `next_weighted`, `next_bernoulli`, `fill_uniform`, `fill_integers`, `fill_normal`, `fill_bernoulli`, `fill_exponential`, `fill_poisson`, `fill_weighted`, `fill_sample_indices`, plus facade aliases `uniform`, `integers`, `normal`, `bernoulli`, `sample_indices` | Embedded reactor through `providers/science.shiki`. Provider-limited operations only: `Digest.hash`/`hmac`/`blake3*`/`siphash24`/algorithm/length are absent from this domain; `std.hash`'s provider facade currently omits those functions. `Random.bytes` is an OS/host operation, not a compute provider operation. |

Standard modules that do not use the provider archive but call interpreter
runtime compute domains remain outside this provider inventory:
`Linear.*` (`std.linalg`), `Cnn.*` (`std.nn`), `Ai.*` (`std.ml`), `Eis.*`
(`std.eis`), `Plot.*`, `Safetensors.*`, and Tensor/autodiff operations. They
are tracked by [#645](https://github.com/ks250206/shiki-lang/issues/645),
[#646](https://github.com/ks250206/shiki-lang/issues/646), and related issues,
and are not to be routed through the provider v1 ABI.

Pure/patched facades (`providers/data.shiki`, `providers/hdf5.shiki`,
`providers/csv.shiki`, `providers/serde.shiki`'s untyped JSON cursor,
`providers/retry.shiki`, `providers/uuid.shiki`, `providers/bytes.shiki`'s
pure algorithms, `providers/image.shiki`'s metadata helpers) do not add
provider operations. `std.wire` is only the transport encoder for provider
calls; it has no compute semantics of its own.

### `wasm-gc`

`--target wasm-gc` does not link the Rust/WASI provider reactor and does not
emit `provider.call`/`dense.exchange`. Its current status is:

| Domain / operation group | Current `wasm-gc` status |
| --- | --- |
| JSON (`Json.parse_value`, `Json.encode(String)`) | JS host import `shiki:json` (`wasmgc/json.mjs`, RFC 8259 parser + quote, 16 MiB / 1M values / depth 64). Typed `@serde` static codecs are still `SHK-B001`. |
| Regex (`std.regex`, `std.schema`) | JS host import `shiki:regex` (`wasmgc/regex.mjs` + portable `javascript/regex.mjs`); all standard Regex methods and error diagnostics run through it. |
| Crypto (`std.crypto`, HS256/HS512/Ed25519, PBKDF2) | JS host import `shiki:crypto` (`wasmgc/crypto.mjs`, pure ES2020 SHA/HMAC/HKDF/AES-GCM/Ed25519/PBKDF2) for the 12 primitives in `std.crypto`. SHA-256/512 single-shot for `std.hash` (when added, enforce the interpreter's 16 MiB byte limit in `standard/common.rs:44-48`; its 1 MiB value applies to the Playground's Wasm-hosted interpreter, not to `wasm-gc` programs), SHA-384, and JOSE `rs256_*`/`es256_*` are not yet exposed/implemented in the host (`wasmgc/crypto.mjs` rejects ops > 11). |
| `Bytes` UTF-8 / Latin-1 | Pure Shiki prelude: `Bytes.utf8`, `Bytes.from_utf8`, `Bytes.from_latin1` (strict RFC 3629 validation; no host call). |
| Other `Bytes`/`binary` operations | Missing on `wasm-gc` (`Bytes.from_base64`, hex, Shift_JIS/Windows-1252/UTF-16, endian/float labels); `std.bytes` paths requesting them fail with `SHK-B001`. |
| `std.exact` (BigInt/Rational/Decimal/BigFloat/Interval) | Missing on `wasm-gc`; standard lowering has no exact host boundary yet. The JS target has a portable `javascript/exact.mjs` implementation. |
| `std.time`/`Calendar.*` | Missing on `wasm-gc` for timezone/parse/format/transition operations; the JS target has a portable `javascript/calendar.mjs` implementation. Pure date arithmetic is already in `std.time`. |
| `std.compress` | Missing on `wasm-gc`; the JS target has portable `javascript/compress.mjs` for deflate/gzip/zlib (no zstd path yet). |
| `std.image`/`Raster.*` | Missing on `wasm-gc`; both codec (`dimensions`/`decode`/`png`/`jpeg`) and pixel operations. The JS target also does not implement the interpreter `Raster` domain. |
| `std.serde`/formats (TOML/YAML) and static codecs | JSON untyped works as above; TOML/YAML and typed static codecs are missing/`SHK-B001`. The JS target has portable `javascript/formats.mjs` + `yamlread.mjs`. |
| `std.hash` generic `Digest.*` and `Hash.*` | Missing on `wasm-gc` (CRC-32/FNV/SHA streaming/md5/sha1/sha3/blake3/xxhash/siphash). The JS target has portable `javascript/digest.mjs`. |
| `std.science` (`SciFormat.*`, `Digest.init/update/finish`, `Random.*`) and dependent `std.netcdf`/`parquet`/`tiff`/`zarr`/`ident`/`uuid`/`nanoid`/`ulid` | Missing on `wasm-gc`. Pure wrappers exist in the standard modules; container/sample/random operations lack a host boundary. |
| `std.csv`, `std.retry` SplitMix64, `std.bytes` hex/base64 helpers, `std.data` array logic, `std.json` schema logic | `std.csv`/`std.data` contain pure Shiki logic but static typed codecs are currently `SHK-B001` (#644); normal `std.retry` on wasm-gc still reaches `std.random` (missing until #643); `Bytes.hex`/base64 are pure in the WASI facade but missing from the wasm-gc prelude until #643 extends it. |

## `wasm-gc` method decision

Use only **JavaScript host imports** (existing `shiki:*` namespaces, capability
gated, portable zero-Node ES modules) and **pure Shiki** implementations.
Do not embed the Wasm linear-memory provider reactor in `wasm-gc` artifacts.
The decision per domain/function family is:

| Domain / function family | Decision | Rationale and owner |
| --- | --- | --- |
| `Json.parse_value`, `Json.encode(String)`, untyped JSON token stream | **JS host import** `shiki:json` (keep) | Existing portable RFC 8259 parser/quoting matches interpreter limits/errors; keeps JSON tables out of every WasmGC binary. #644 reuses this boundary for static codecs. |
| `Regex.*` / `pattern.*` (escape, match, find*, spans, captures, segments, replace*, split, error) | **JS host import** `shiki:regex` (keep) | Unicode/Rust-`regex` parity engine already exists in portable `javascript/regex.mjs`; implementing it in Shiki would bloat/slow artifacts. #643/#644 keep the boundary; no embedded provider. |
| `Crypto.*` (HMAC-SHA256/512 + verify, HKDF, AES-256-GCM, Ed25519, PBKDF2), `Hash.sha256/sha512` bytes/text | **JS host import** `shiki:crypto` (extend) | Pure ES2020 synchronous implementations already exist for the 12 `std.crypto` primitives; extend the same host with SHA-256/384/512 single-shot for `std.hash` and JOSE `rs256_*`/`es256_*` using JS BigInt (synchronous WebCrypto is unavailable; Node-only APIs are prohibited). #643. |
| `Digest.*` generic algorithms (md5, sha1, sha3-256/512, blake3*, xxh64, xxh3-128, siphash24, `Digest.hmac*`, streaming `init/update/finish/length`) | **JS host import** `shiki:digest` (new) | Reuse portable `javascript/digest.mjs` which is deterministic and matches interpreter bytes/limits; avoids reimplementing eight digests in WasmGC and keeps each capability least-privilege. #643. |
| `Bytes.utf8`, `Bytes.from_utf8`, `Bytes.from_latin1` (existing) | **Pure Shiki** (keep) | Strict UTF-8 validation and Latin-1 mapping are small, bounded, and already implemented in the WasmGC prelude; no import or copy across a host boundary. #643 extends the same prelude with `to_latin1`, hex/from_hex, base64/base64url, fixed-width endian and f32/f64 bit conversions. |
| Non-UTF-8 legacy encodings (`shift_jis`, `windows-1252`, UTF-16LE/BE, other `encoding_rs` labels) | **JS host import** `shiki:encoding` (new) | Encoding tables/codec logic are large; browsers, Workers, Deno, Bun, and Node provide WHATWG `TextDecoder`/`TextEncoder` with fatal checks, and a small bundled ES2020 table covers deterministic encoders not in the Web API. Never ship the tables inside every Wasm. #643. |
| `std.exact` (`BigInt`, `Rational`, `Decimal`, `BigFloat`, `Interval`: parse/format/arithmetic/rounding/compare/conversions) | **JS host import** `shiki:exact` (new) | Arbitrary-precision arithmetic cannot fit in WasmGC `i64`; JS `BigInt` in portable `javascript/exact.mjs` already matches interpreter rounding/limits. Embedded Rust bigint would add megabytes and a linear-memory bridge; pure Shiki would be slow/large. #643 wires the `std.exact` static builtins through prelude wrappers to the host protocol. |
| `std.time` timezone/parse/format (`Calendar.*`: parse, format, zone, to_timestamp, resolve, strftime, strptime, to_civil, offset, next/previous_transition) | **JS host import** `shiki:calendar` (new) | Reuse portable `javascript/calendar.mjs` with bundled IANA data for deterministic results across engines; do not use host `Intl` (version-dependent) or embed a multi-megabyte Rust tzdb reactor. Pure date arithmetic stays pure Shiki. #643. |
| `std.compress` gzip/zlib/deflate/zstd compress/decompress with limits | **JS host import** `shiki:compress` (new) | Portable `javascript/compress.mjs` already implements RFC 1950/1951/1952 deflate/gzip/zlib; zstd is added as a portable ES2020 module. Synchronous Web `CompressionStream` is async and lacks zstd; an embedded provider is too large. The host must enforce the interpreter and JS limit of 16 MiB (`javascript/compress.mjs:3`); Native and WASI currently use 64 MiB through the shared provider archive (`crates/shiki-providers/src/compress.rs:8`, ADR 0313 line 63), and reconciling this divergence in #643 affects Native as well as WASI. #643. |
| `std.image` PNG/JPEG `dimensions`, `decode`, `png`, `jpeg` | **JS host import** `shiki:raster` (new) | Codec algorithms are large and security-sensitive; run synchronous pure ES2020 codecs in the host with explicit bounds (side <= 16,384, pixels <= 16,777,216, allocation <= 64 MiB) and copy only bounded GC arrays/strings back. #643. |
| `std.image` pixel operations (`crop`, `resize`, `gray`, `gray1`, `convolve`, `flip_*`, `rotate90`, `normalized`, `nhwc`/`nchw`, `to_nhwc`) | **Pure Shiki** | Deterministic array loops over caller-owned pixel arrays; no codec dependency or unbounded resource. Keep them in the standard module/prelude (not provider ops). #643. |
| `std.serde`/formats TOML/YAML generic and typed packets (`decode_toml`, `encode_toml`, `decode_yaml`, `encode_yaml`, `parse`/`serialize` for `toml`/`yaml`) | **JS host import** `shiki:formats` (new); JSON stays `shiki:json` | Reuse ES2020 `javascript/formats.mjs` + `yamlread.mjs` (4 MiB limits, schema hints, exact diagnostics). `yamlread.mjs` currently calls Node `Buffer` at lines 344, 386, 393, and 1589, so #644 must replace those with `Uint8Array`/`TextEncoder`/`TextDecoder` and pin the bundle with a zero-Node-API test before it is treated as browser-portable. Keeps TOML/YAML parsers out of WasmGC and separate from JSON capability. #644. |
| Static typed codecs for `Json`/`Toml`/`Yaml`/`Csv` (#584) | **Pure Shiki generated code** shared with Native; host only for untyped parse/quote and TOML/YAML packet fallback | Generated per-type readers/writers are deterministic, bounded, and can be tree-shaken per program; do not introduce per-field JS calls. CSV parser/encoder stays pure Shiki. #644 defines the cross-target emission and diagnostics. |
| `std.science` `SciFormat.*` (TIFF/Parquet/NetCDF/Zarr pack/unpack) | **JS host import** `shiki:science` (new) | Container formats are large/complex; a synchronous portable ES2020 codec module can match interpreter limits/errors and keep WasmGC artifacts small. Embedded Rust archive rejected for size and memory-boundary reasons. #643. |
| `std.random` `Random.*` / `Random.fill_*` / `Random.next_*` (seeded SplitMix64 and distributions) | **JS host import** `shiki:random` (new) | Reuse portable `javascript/random.mjs` for bit-for-bit SplitMix64/distribution parity with interpreter and bounded count limits; avoids duplicating tricky rejection sampling in Shiki. `Random.bytes` remains an OS/host capability outside this compute boundary. #643. |
| Pure algorithms: CRC-32/FNV, retry jitter SplitMix64, `std.csv`, `std.data` array operations, `std.schema`/serde value wrappers, `std.ident` ULID/hex wrappers | **Pure Shiki** | Small deterministic loops with strict bounds; already present or straightforward in standard modules/facades; no import overhead. #643/#644. |
| `std.wire`/`provider.call`/`dense.exchange` | **Not available on `wasm-gc`** | `wasm-gc` has no guest linear-memory provider ABI; do not port Provider ABI v1/v2 into GC values. Any future provider extension must use a named synchronous host capability and VM's GC arrays/strings, never a pointer/descriptor. |

**Why no embedded Wasm provider for `wasm-gc`:** the prebuilt provider
archive is a 5.6 MB WASI linear-memory module with its own Rust allocator and
C ABI. Embedding it in every `wasm-gc` artifact would add megabytes of data
and a second WebAssembly instance, require a WASI/linear-memory shim in host
code, and reintroduce pointer/descriptor copying that ADR 0290 explicitly
avoids. Existing portable zero-Node JS modules provide the same deterministic
behavior and capability gating for the heavy domains; pure Shiki covers the
small ones. If a future function has no acceptable JS/pure implementation, it
must be added as an explicit ADR decision, not silently linked as a hidden
provider.

## Implementation of #643

The compute-only standard library now lowers to Core on `wasm-gc`, `wasm` and
`wasip2`. No program needs the bundled interpreter for it, and results, error
texts and limits are those of the interpreter.

### Where each operation runs

| Family | `wasm` and `wasip2` | `wasm-gc` |
| --- | --- | --- |
| `F64` functions, decimal conversion, `Char` and `String` Unicode operations, `Int` and fixed-width methods | Shiki code in the module (`compiler/compute_host.shiki`) | The same code. Only `f64.fixed`, `f64.parse` and three character classes use `shiki:host`, as before |
| Collection methods, quantities, complex numbers with a unit, `from` and `try_from` between scalars, format specifiers, ordering by `Ord` | Shiki prelude (`compute_prelude.shiki`, `compute_collections.shiki`) | The same code |
| `Bytes` UTF-8, Latin-1, hex, base64 and float conversions, `Hash.crc32`, pixel operations of `Raster` | Shiki prelude (`PURE` in `compute_std.shiki`) | The same code |
| `Regex`, `Crypto`, `Hash`, `Digest`, `Uuid`, `Compress`, `Calendar`, exact numbers, `Random`, `SciFormat`, Shift_JIS and Windows-1252, PNG and JPEG | `provider.call` with the domain `science` | One import per capability: `shiki:regex`, `crypto`, `digest`, `compress`, `calendar`, `exact`, `random`, `science`, `encoding`, `raster` |

`TABLE` in `compute_std.shiki` gives one signature to each of the 147
operations of the last row. `crates/shiki-providers/src/science/builtins.txt`
is the same table for the provider and for the JavaScript host, and a test
compares the two. Another test compares both with the type checker of the
interpreter. A new operation is one line in each table.

### Choices made here

- On WASI the `science` domain compiles the interpreter's own source files for
  these operations, as it already did for `SciFormat`, `Digest` and `Random`.
  The other provider domains keep their operations. The Wasm facades no longer
  call them where the interpreter reports a richer error. The error of a
  rejected call is therefore the interpreter's text and not
  `<domain>.<op> failed` as in point 4 below.
- Only the Wasm build of the archive contains these files. The Native archives,
  Provider ABI v1 and their exports do not change.
- **Limits.** SHA-256, SHA-512 and all codecs take at most 16 MiB on the three
  Wasm targets, as in the interpreter. `std.compress` on WASI accepted 64 MiB
  before. **Native keeps the 64 MiB of ADR 0313**, so a program that compresses
  between 16 and 64 MiB still works there and returns `Err` elsewhere. The Wasm
  dispatcher of the archive applies the limit itself to `compress` and
  `crypto`: arguments, the decompression limit and the result. A guest that
  does not use the facades cannot pass it. Base64 text is measured before the
  result is allocated.
- **Packets.** The JavaScript host checks a packet before it reads it: every
  field length against its field, every count against the bytes that remain,
  the exact end, and UTF-8 in fatal mode. Decoders stop storing output at the
  limit of the call, also when one block of the input expands to much more.
- The `*_bytes` functions of `std.compress` send packed bytes through
  `dense.exchange` on WASI. `wasm-gc` converts them to an array first.
- `wasm-gc` reuses the modules of the JavaScript target (`exact`, `calendar`,
  `digest`, `random`, `compress`). JOSE signatures, Zstandard, PNG, JPEG, TIFF,
  NetCDF and Parquet are new portable modules without Node.js APIs. Encoders
  produce the bytes of the Rust encoders. A program with none of these imports
  loads and runs none of them, and `requiredCapabilities` lists the new
  capabilities only for a module that imports them.
- These files are ES modules with exports. `wasmgc/compute.mjs` works when a
  program imports it from the source tree and when the build puts everything
  into one `host.mjs`. `wasmgc/tzdata.mjs` is generated from the time zone data
  of the interpreter; `SHIKI_BLESS=1` with the test `time_zone_data` writes it
  again.
- The Unicode tables in `compute_tables.shiki` come from the Rust standard
  library that builds the interpreter. `SHIKI_BLESS=1` with the test
  `unicode_tables` writes them again after a toolchain update.
- `Ord.cmp` of the program decides `<`, sorting, `min`, `max` and
  `BinaryHeap`. Keys of `Map` and `Set` keep the structural order.
- `invariant` and `decreases` of `while`, `while let`, `for` and `loop` run on
  Wasm as in the interpreter, because `std.bytes`, `std.math` and `std.random`
  use them. All invariants are tested before the measure, whatever the order in
  the source. Clauses with a quantifier or a ghost call are not executed.
  Native still rejects them.
- The closure budgets of ADR 0283 (65,536 environments, 1,048,576 captures)
  apply to all standard modules. A program that creates more stops with
  `SHK-R005`, as in the Core VM of the interpreter.
- `WebFormat.*` and `Ident.*` stand for `std.webformat` and `std.ident` (ADR
  0291). A user file that names one without an import gets the import when the
  target is Wasm, and no source position changes. A file that declares or
  imports the name itself does not. A parameter or a local binding hides the
  name only in its own scope.
- `/` and `.abs()` on `Complex[F64]` follow the interpreter's own division and
  `hypot`, which differ from the shared prelude in the last bit.

### Limits that remain

- **Closure budget.** Each step of a lazy iterator makes closures with
  captures: `xs.iter().map(f).filter(g).sum()` reaches the 65,536 of ADR 0283
  before 21,000 elements. So do `min` and `max`. The terminals that Core
  lowering turns into a loop, such as `fold`, `count`, `collect` and `find`, do
  not. The interpreter runs a program that its Core VM does
  not support in the legacy evaluator, which has no closure budget. Such a
  program finishes there and stops with `SHK-R005` on Wasm. The test
  `programs_over_the_closure_budget` keeps such a `sum` over 40,000 elements. A
  `for` loop over a range or an array makes no closures.
- **Call depth.** A library function takes frames of the 10,000 on Wasm. The
  legacy evaluator gives it none, so recursion through a callback of `and_then`
  or an iterator ends sooner on Wasm. `SHK-R005` can then name another call, or
  a position in `<prelude>`.
- `push` and `collect` copy the array for each element on Wasm, so building n
  elements is quadratic. `std.data` over 60,001 rows takes about 40 s on `wasm`.
- Typed `Csv`, `Json`, `Toml` and `Yaml` codecs, and the error text of
  `DataFrame.from_json`, belong to #644. `Linear`, `Cnn`, `Ai`, `Eis`,
  `Plot`, `Safetensors` and automatic differentiation belong to #645 and #646.
- Newtypes, generators, bit fields and `E@B` records are missing from the Core
  language subset on Wasm. They are not standard library operations.

`crates/shiki-cli/tests/wasm_compute.rs` runs its fixtures on the interpreter
and the three targets with `--pipeline core` and compares every byte. The
fixtures cover every Unicode scalar value, `F64` results by their bits, all
fixed-width types, codec output, missing values, empty columns and limits.

## Boundary copy, error, and release contract

These rules are enforced by `crates/shiki-providers/tests/provider_contract.rs`,
`provider_release.rs`, and the CLI contract tests:

1. **Inputs are borrowed.** `Input.data`/`len` and every nonempty byte range
   are readable for the duration of one provider call. `len == 0` may use
   `NULL` or a non-null aligned dangling pointer. A null pointer with a
   non-zero length or `len > isize::MAX` is an error (`status == 1`).
   `inputs == NULL` or `count` outside `1..=8` is an error. The first input
   is the operation name; provider arguments follow in fixed order.
2. **Provider envelopes.** Packed provider calls and `dense.exchange` use
   length-prefixed fields (little-endian `u32`) with at most 9 fields
   (`domain` plus at most 8 provider inputs). Truncated, empty, oversized, or
   unknown-domain envelopes return status 1 and never trap. Both `formats`
   typed codecs and `science` (`crates/shiki-providers/src/science/mod.rs:44-62`,
   `SciFormat.*`, `Digest.*`, `Random.*`) return status 0 with a packet whose
   first byte is `0` (Ok payload) or `1` (diagnostic/payload error); the
   facade maps `1` to `Err`. OOM is a documented trap carve-out: when
   `shiki_provider_v1_alloc` returns null, the guest helper in
   `compiler/wasmgc.shiki:3728` executes `unreachable`; that infrastructure
   trap is allowed, while malformed/invalid input must return an error.
3. **Results are copied and owned.** On success with a nonempty result, the
   provider returns a rust-allocated `Buffer { data, len }`; the caller copies
   the bytes into the GC heap (`Array[Int]`/`Octets`) and releases the buffer
   exactly once through `shiki_provider_v1_free`. A zero-length successful
   result is `(NULL, 0)` and freeing it is a no-op. `free` resets the
   descriptor to `(NULL, 0)`; freeing again is safe. Under the `crypto`
   feature, freed buffers (including slack) and secret temporaries are
   zeroized before deallocation.
4. **Errors are values, not traps.** Provider-side validation/algorithm
   errors return status 1 and leave the output descriptor `(NULL, 0)`; a
   caught panic returns status 2 (where unwinding is available) and also
   leaves `(NULL, 0)`. A panic-abort build may trap only for an invariant
   panic or the OOM carve-out above; normal invalid/out-of-range input must
   never panic or trap. Empty inputs are valid fields: operations such as
   SHA-256, empty messages with nonempty keys, empty AES-GCM plaintext, empty
   regex, empty gzip input, and base64 empty output succeed; invalid/oversized
   inputs (empty HMAC key, oversized BigInt/format/regex/image/compress/JOSE
   values) return errors. Note that the generic WASI facade reports status
   failures as `Err("<domain>.<op> failed")`; only `is_err()` matches the
   interpreter error, not its richer message text (except `pattern`'s error
   path and the `formats`/`science` packet diagnostics which are propagated).
5. **Wasm/WASI memory isolation.** The guest owns memory 0 and the provider
   reactor owns memory 1. `provider_link.rs` re-encodes every provider memory
   reference (including loads/stores, memory copies, data segments, and
   function/global references) to the provider's memory; no guest pointer is
   ever passed to provider Rust code. The guest copies fields into a
   provider-owned allocation from `shiki_provider_v1_alloc`, calls
   `shiki_provider_v1_exchange`, copies the returned descriptor's bytes into
   a new GC array/string, and calls `shiki_provider_v1_release`. `exchange`
   consumes the input buffer and releases it exactly once; `release` frees the
   returned data exactly once. The only host bridge is `random_get`, which
   saves/restores one guest word across each chunked call.
6. **`wasm-gc` boundary.** Values cross only as WasmGC GC types (`externref`
   / UTF-16 or UTF-8 byte bridge). The host validates lengths, byte ranges,
   limits, and UTF-8 before allocating outputs; host temporaries and secret
   buffers are cleared/dropped; strings/arrays returned to WasmGC are new GC
   values. No linear-memory pointer or provider descriptor is used.
7. **Zero overhead when unused.** If no reachable function performs
   `provider.call`/`dense.exchange`, the WASI emitter adds no
   `shiki_provider_v1_*` syscalls/imports and `provider_link::link` returns
   the guest module bytes unchanged without reading the reactor; no provider
   data segments or code are added. Pure functions in provider-facade modules
   (e.g. `std.bytes.hex`, `std.hash.crc32`) are dead-code-eliminated with no
   provider import/data. `wasm-gc` emits only `shiki:*` host imports reachable
   from `main`; a minimal program has no `shiki:json`/`regex`/`crypto` or
   provider imports and no provider data.

## Regression evidence

- `crates/shiki-providers/tests/provider_contract.rs`: ABI version, empty/
  null inputs and empty results, round-trips, maximum sizes (1 MiB exact text,
  4 MiB formats, 16,384 image side), invalid inputs, provider errors,
  input/output descriptor validation, and idempotent free.
- `crates/shiki-providers/tests/provider_release.rs`: the direct release
  test uses a counting global allocator to assert live blocks and bytes return
  to baseline after repeated success/error calls across all domains (no leaks).
- `crates/shiki-cli/tests/wasm_provider_contract.rs`: builds minimal programs
  for `wasm`, `wasip2`, and `wasm-gc` and parses the `.wasm` with
  `wasmparser` (including nested component imports, memories, and data) to
  assert no provider imports/data/memory/code bloat; exercises
  empty/max/invalid/error round-trips on `wasm-gc` (including 65,536/65,537-
  byte crypto boundaries) and with direct Stage 2 (and the `wasip2` subset
  under Stage 0) on `wasm`/`wasip2`; verifies pure provider-facade functions
  stay under a real byte-size ceiling using a provider-using positive control
  (two memories, >1 MiB data, multi-MiB artifact); exercises max-size Wasm
  inputs (65,536-byte keys/messages, 65,520-byte AES plaintext, HKDF,
  Ed25519, ES256 and N+1 rejections) and repeated `provider.call` and
  `dense.exchange` loops under a 32 MiB `wasmtime -W max-memory-size` cap to
  prove who frees each buffer of `alloc`/`exchange`/`release` on Wasm: 4100 8 KiB
  `exact` `pow` outputs (33,587,200 bytes), 33 1 MiB `compress` `gzip`
  inputs (34,603,008 bytes), and 33 1 MiB `compress` `gunzip` outputs
  (34,603,008 bytes) would each exceed 32 MiB if they were not freed.
  `exchange` frees the inputs and `release` frees the outputs. The
  embedded Stage 2 CI job runs this test with `SHIKI_REQUIRE_WASI=1`.
- `crates/shiki-cli/src/provider_link.rs` unit tests: linking a guest with no
  provider import returns byte-identical guest bytes without invoking the
  reactor.

### Bug fixed while fixing the contract

The provider `crypto` domain accepted inputs outside the standard crypto
contract (`hmac_sha256([], [])` returned a digest, messages larger than 64 KiB
or JOSE arguments above 64 KiB were accepted, and tags of wrong length were
accepted). WASI therefore returned success where the interpreter and
`wasm-gc` host returned `Err("invalid cryptographic input length")`. The
provider now enforces keys of 1..=65536 bytes, messages of 0..=65536 bytes
(empty messages are valid), exact 32/64-byte HMAC tags, AES plaintext
0..=65520/ciphertext 16..=65536 bytes, HKDF ikm 1..=65536 and salt/info
0..=65536, Ed25519 seed 32/message 0..=65536/signature 64, and JOSE arguments
0..=65536 bytes. Minimal reproducer before: `shiki run case.shiki --target
wasm` with `println(crypto.hmac_sha256([], []).is_err())` printed `false`;
after the fix it prints `true` (with the WASI generic error text, `is_err()`
matches the interpreter). Native Stage 2 links the same provider archive via
`shiki_provider_v1_packet_*`; the fix therefore also makes Native reject these
previously accepted out-of-contract inputs while leaving valid operations,
ABI versions, and headers unchanged. See
`crates/shiki-providers/tests/provider_contract.rs`, `provider_release.rs`,
`crates/shiki-providers/src/crypto.rs` unit tests, and the Wasm max-size /
memory-release tests in `crates/shiki-cli/tests/wasm_provider_contract.rs`.
