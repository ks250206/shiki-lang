# ADR 0342 Dense Bytes and ByteBuf, a common Image, and Rgba

Accepted for v0.9.0, phase 11.1, issue #559.

## Context

An RGB figure with nine million pixels has 27 million samples. Storing
each sample in a 64-bit word uses 216 MB. The native runtime's general
48-byte slots would take 1,296 MB. A dense payload uses 27 MB and
establishes the byte range at construction.

## Byte values and ownership

`Bytes` is an immutable sequence of unsigned octets. Positions and
half-open ranges count bytes. Equality and ordering compare the sequence
lexicographically. An invalid index gives `None` from `get`, a bounds
trap from indexing, and `Err` from `slice`. Conversion from an integer
array, filling, pushing and setting reject values outside 0 through 255.
UTF-8 decoding rejects truncation, overlong encodings, surrogate code
points and code points above U+10FFFF. It preserves an initial BOM.

`ByteBuf` has value semantics. Appending to the latest prefix can reuse
the unused suffix of its allocation. A second append from a saved prefix
copies that prefix before writing. Capacity grows geometrically, giving
amortized constant time per appended byte. A replacement with `set`
copies the surrounding bytes. `clear` returns an empty builder.

| Runtime | Payload and sharing |
| --- | --- |
| Interpreter, Core VM and generated Rust | An `Arc<Vec<u8>>` with start and end offsets. Freezing pins the backing store. The builder uses `Arc::make_mut` on its next write. |
| Native | A reference-counted slot owns the byte allocation. A slice retains the owner and adjusts the pointer and length. Normal and trap unwinding release the slot. |
| JavaScript | A `Uint8Array` and `subarray` views. A builder tracks the end of the longest published prefix. |
| WasmGC and WASI | A mutable packed i8 array with unsigned reads. Slices use `array.copy`. A builder uses the final four bytes of its allocation to track the published length. WASI copies packets into the provider's private linear memory at the call boundary. |

`Bytes.to_array()` exposes the same payload as an immutable `Array[Int]`
view in constant time and space. Indexing widens a single unsigned byte
to an integer. Updating the array produces independent storage and
supports integers outside the byte range. The native runtime tags the
view separately from arrays of slots. JavaScript uses a proxy over an
empty array to read from a `Uint8Array`. In WasmGC and WASI programs that
create views, an integer array reference can hold a packed i8 array or a
regular i64 array. Reads and copies select the corresponding operation.

The one-byte footprint refers to the payload. Headers, offsets and unused
builder capacity are separate. The storage tests check the allocation,
sharing of slices, reuse of reserved capacity and detachment after freezing.

## Compiler and compatibility

The public declarations live in `std.bytes`. The CLI qualifies unresolved
names before the frozen Stage 0 checker runs. A local type or selected
import takes precedence. Qualified constructors such as `bytes.Bytes.empty()`
still refer to the imported type. Both frontends distinguish the legacy
`Bytes.from_utf8(Array[Int])` decoder from the `Bytes.from_utf8(String)`
constructor by argument type. The self-hosted compiler loads the shared
declarations as a private `std.octets` module. Only bundled modules may import
it, because some of its functions build a `String` from bytes without
validating them; elsewhere the import fails with SHK-I002. All targets use the same
types in `std.bytes`, `std.compress`, `std.image` and `std.wire`, even if
the source only uses inferred byte values. The compiler preserves
depth-first source order even if a program shadows both names. Core represents
storage as `Octets` (binary tag 16) and uses `dense.*` intrinsics.

Edition 2026 array functions retain their signatures. The byte-oriented
hex, Base64, Base64url, endian, search and slice functions use the
`_bytes` suffix. Compression uses the same suffix for gzip, zlib, raw
Deflate and Zstandard. The default decompression limit is 65,536 bytes.
The `_bytes_limit` variants accept a caller-supplied limit. Existing
codec, image and TIFF resource limits still apply. Native and WASI
providers keep the existing length-prefixed packet ABI and response
status byte.

Provider calls that take or return `Array[Int]` convert each array once and
build the packet from packed bytes. `bytes.from_utf8` does not call a
provider: it decodes in Core, checks ASCII input in a single pass and
returns the interpreter's `byte outside 0..255` and `invalid UTF-8` errors
(#580).

## Images and physical scale

`image.from_bytes(width, height, format, data)` validates positive
dimensions and the exact data length. Rows start at the upper left,
with interleaved samples and no padding. Gray8 uses one byte, Gray16
uses a little-endian unsigned 16-bit sample, Rgb8 and Rgba8 use channel
order RGB and RGBA, and F32 uses a single little-endian IEEE binary32
sample. The `data` field holds the bytes. For every format, `from_bytes`
sets `pixels` to the shared integer array view of those same bytes.
For Rgb8, `pixels` preserves the Edition 2026 RGB channel indexing.
For Gray16 and F32, each element is one byte of a multi-byte sample.
Three-field RGB literals go through a record adapter to preserve field
evaluation order.

`with_dpi(x, y)` accepts positive finite values. Both axes default to
zero for unknown resolution, in which case `size_mm()` yields `None`.
A quarter turn swaps the resolutions. Physical size is the pixel count
times 25.4 divided by the resolution on the corresponding axis.

## TIFF

`tiff.encode_image(im, compression, order, rows_per_strip)` compresses
each strip independently and includes the final partial strip. Tags
273, 278 and 279 contain strip offsets, rows per strip and compressed
byte counts. Tags 282 and 283 hold unsigned RATIONAL values. The writer
uses a decimal denominator up to one million, keeps the numerator within
32 bits, and reduces the fraction. Tag 296 is SHORT, with inches for
known DPI and no units for unspecified resolution. The reader also
converts centimetres to inches.

`decode_image` returns the first page. The direct image path only changes
sample byte order, so it preserves every F32 bit, including signaling NaN
payloads and signed zeros. The numerical `Page` API uses F64 samples.
`from_image` and `to_image` connect it to images for numerical processing
and multi-page workflows.

## Color

`color.Rgba` uses the same finite, normalized sRGB components as `Rgb`
and a straight alpha in the closed interval from zero to one. Hexadecimal
alpha comes last. `src.over(dst)` evaluates Porter–Duff source-over on
the stored channels. The output alpha is `As + Ad × (1 − As)`. Each
output channel is the sum of the weighted contributions divided by that
alpha. Two transparent inputs yield transparent black. `lerp` linearly
interpolates each component independently.
