# ADR 0382 — Streaming compression and archives

[Issue #704](https://github.com/ks250206/shiki-lang/issues/704), 2026-12-24.
`std.compress` and `std.archive` worked on arrays only: the whole input and the
whole output were in memory, bounded by 16 MiB and 512 KiB. This adds functions
that wrap a `Reader` or `Writer`, so data of any size passes through in pieces.
The buffered functions, their limits and their messages do not change. This
extends [ADR 0082](0082-io-udp-glob.md) (streams),
[ADR 0313](0313-prebuilt-stdlib-provider-archives.md) (providers),
[ADR 0349](0349-host-provider-abi-v2.md) (native hosts) and
[ADR 0381](0381-file-random-access.md) (random access).

## Interface

`std.compress`, with `R: Reader` and `W: Writer`. Each returns a task of a
`Result[_, String]` with `effects { Async }`.

| Function | Success value |
| --- | --- |
| `gzip_reader(r, max_total_bytes)`, `zstd_reader`, `zlib_reader`, `deflate_reader` | `R` |
| `gzip_writer(w)`, `zstd_writer`, `zlib_writer`, `deflate_writer` | `W` |
| `finish(w)` | `Unit` |

`std.archive`:

| Function | Success value |
| --- | --- |
| `tar_reader(r, limits)`, `tar_gz_reader(r, limits)` | `TarReader[R]` |
| `tar_next(t)` | `Option[TarEntry[R]]` with `name`, `size`, `mode`, `mtime`, `reader` |
| `tar_writer(w)`, `tar_gz_writer(w)` | `TarWriter[W]` |
| `tar_create(t, header)`, `tar_add(t, entry)`, `tar_finish(t)` | `W`, `Unit`, `Unit` |
| `zip_reader(file, limits)` | `ZipReader` with `entries: Array[ZipEntry]` |
| `zip_open(z, entry)` | `FileReader` |
| `zip_writer(w)` | `ZipWriter[W]` |
| `zip_create(z, header)`, `zip_add(z, entry)`, `zip_finish(z)` | `W`, `Unit`, `Unit` |

`tar_header(name, size)` and `zip_header(name)` build a header with the mode
and time of `entry`.

### A wrapped handle keeps its type

`gzip_reader` of a `FileReader` is a `FileReader`. `Io.read`, `Io.read_line`,
`Io.read_until`, `Io.write`, `Io.flush`, `Io.close` and everything in `std.io`
therefore work on it, and both type checkers ask for the effect of the handle
inside: `FileSystem`, `Network` or `Console`, and none for a `ByteBuffer`. A new
type `GzipReader[R]` would need user implementations of `Reader`, which the
frozen Stage 0 checker does not have. An unsafe alternative, one opaque type for
all sources, would lose the effect.

The price is that a type no longer says which operations exist. `Fs.read_at`,
`Fs.seek`, `Fs.position` and `Io.contents` on a wrapped handle, a read on a
writer over a `TcpStream` or `ByteBuffer`, and the reverse are
`Err("operation unavailable on a wrapped stream")`, also after the end of the
stream: only the three reads answer `None` there. Operations of other modules,
such as `Mutex.new`, carry a wrapped handle like any other value.

Wrappers nest: `zstd_reader(gzip_reader(file, n)?, m)` reads through both.

## Decompression

- `max_total_bytes` has no default. `0` is
  `Err("decompression limit out of range")` and a negative limit
  `Err("invalid decompression limit")`, as for the buffered functions. There is
  no upper bound, so 32 MiB or 32 GiB can be read line by line.
- The bytes up to the limit are delivered. The read that would need more is
  `Err("decompressed data exceeds limit")`.
- Truncated and corrupt input is `Err("invalid compressed data")`, after the
  valid bytes before it. **Only a read that returned `None` proves the data
  complete.** After any error the reader is closed, like every other stream.
- A line or chunk follows the `file_limit` of the policy, as for a file.

| Input | gzip | zstd | zlib, deflate |
| --- | --- | --- | --- |
| Several members or frames | one stream (RFC 1952) | `trailing compressed data` | the first one |
| Other bytes after the end | `invalid compressed data` | `trailing compressed data` | ignored |
| No input at all | `invalid compressed data` | the same | the same |

This is what the buffered functions do since issue #353. gzip and zstd have to
read to the end of the wrapped stream to know it. On a socket that stays open,
stop after the last expected byte or line and close the reader.

There are two differences. A streaming zstd reader verifies the content checksum
and the content size of a frame that declares them. The buffered function does
not, and keeps accepting such data. And input that never yields a byte is an
error: after 1 MiB of it, for example of empty gzip members, every format is
`Err("too much compressed data without content")`. For zstd, four times the
window is added, because the decoder holds one window back. A frame may ask for
a window of at most 128 MiB.

Memory is the state of the codec, one step of output and the input that waits:
at most 64 KiB, or for zstd a whole block of at most 128 KiB and the 64 KiB
piece that completed it. That is below 2 MiB for data that this module wrote,
and up to the window of the frame for other zstd data. `stream_tests.rs`
measures it with 32 MiB.

The zstd decoder keeps one window back until the frame ends. After a flush on
the other side, the last 128 KiB are therefore not yet readable. The other
formats deliver everything that was flushed. Use them for a dialogue.

## Compression, and streams that were not finished

`finish(w)` writes the rest and the trailer, flushes the writer inside and
leaves that one open. A second `finish` and a later write are
`Err("stream closed")`.

Without `finish` no trailer is ever written. This holds when the handle is
dropped, when its task is cancelled or traps, and when it is closed.
`Io.close` on an unfinished compressor writes nothing and returns
`Err("compressed stream closed before finish")`. Every reader, buffered or not,
rejects what is left. Finishing in `Io.close` or on drop would turn an aborted
export into a file that looks complete.

`Io.flush` passes on all bytes written so far. It ends no stream. On the writer
of a zip entry it flushes the compressor of the entry first.

## tar

Bytes are those of `to_tar`: ustar headers, and a PAX header for a name over
100 bytes. `tar_reader` accepts and rejects what `from_tar` does, with the same
messages: header checksum, only regular files, directories validated and
skipped, PAX headers of at most 16 KiB, at most `4 * max_entries + 16` headers
without an entry, and the path rules (no `..`, `.`, empty segment, leading `/`,
`\`, `:` or NUL, at most 4,096 bytes).

- An entry reader ends after `size` bytes. `tar_next` skips what was not read.
  An older entry reader may still return bytes that it had already buffered,
  and then `Err("archive entry is no longer current")`. It never returns bytes
  of another entry.
- The writer that `tar_create` returns takes exactly the declared size. More is
  `Err("tar entry exceeds its declared size")` and changes nothing. Less is an
  error of the next `tar_create` or `tar_finish`, which closes the archive.
- An archive that ends without the zero block is
  `Err("tar archive has no end marker")`. `from_tar` accepts it. A stream must
  not, because this is exactly what an unfinished writer leaves.
- An entry of 8 GiB or more is `Err("value exceeds tar octal field width")`
  for the writer. The reader follows a PAX size.
- `tar_gz_reader` limits the unpacked archive to `max_total_bytes` plus 6,144
  bytes for each of `max_entries` and 65,536 for the end. The longest path needs
  5,632 bytes (a header, a PAX header and nine blocks of path) and the padding at
  most 511, so every archive of `tar_gz_writer` fits limits that match its
  entries. `from_tar_gz` keeps its 2,560.
- `tar_gz_reader` reads the rest of the gzip data after the end marker, so
  `None` also proves the gzip trailer. With another codec, read the wrapped
  reader until `None` after `tar_next` returned `None`.

## zip

`zip_writer` needs no seek: sizes and CRC-32 follow each entry in a data
descriptor (flag bit 3), and the central directory is kept in memory until
`zip_finish`. Every entry is deflated. `from_zip` reads the result.

`zip_reader` needs a `FileReader`, because the directory is at the end. It
finds it with `Fs.seek` (and restores the position) and reads it and all
entries by offset, without touching the position. `zip_open` compares the local
header, then decodes one entry and checks its size and CRC-32 at its end.
Entries can be opened in any order and at the same time. ZIP64, encryption,
several disks and other methods than stored and deflate stay unsupported: at
most 65,534 entries, and sizes and offsets below 4 GiB - 1.

The messages are those of `from_zip`. The reader is stricter where the archive
contradicts itself. `from_zip` is unchanged and accepts such archives, except
bit 0 in the directory and the end record of ZIP64, which it rejects with
another message:

| Archive | Result |
| --- | --- |
| Flag bit 0, 6 or 13 in either header | `encrypted zip entries are unsupported` |
| Bit 3 or 5 differs between the headers | `zip local/central flag mismatch` |
| Bit 3, but no data descriptor after the data, or one with another CRC-32 or size | `zip data descriptor mismatch`. The signature is optional |
| Records that share bytes, or use one offset twice | `zip entries overlap` |
| Packed data that goes on after its end marker | `trailing compressed data`, at the end of the entry |
| 0xFFFF or 0xFFFFFFFF in the end record | `ZIP64 archives are unsupported` |

`zip_reader` compares the offsets, names and packed sizes of all records of the
directory. The extra field of a local header is known only to `zip_open`, which
therefore checks once more that the entry ends before the next record.

An entry whose data is larger than declared delivers the declared bytes and then
`Err("decompressed data exceeds limit")`. A declared size of 0 delivers none.
No read of the file is larger than the `file_limit` of the policy.

Names may repeat, in tar and zip and as in the buffered functions. The readers
return every entry in the order of the archive, and the writers do not compare
names. A program that extracts decides what a second entry of one name means;
`Fs.create_writer` refuses to replace the first.

The zip functions take a plain `FileReader`. A wrapped one has no position and
is an error.

## Limits of archives

`StreamLimits { max_entries, max_entry_bytes, max_total_bytes }` has no
defaults. The values apply to declared sizes, before the data of the entry, and
no entry reader delivers more than its declared size.

| Exceeded | Message |
| --- | --- |
| `max_entries` | `archive entry limit exceeded` |
| `max_entry_bytes` | `archive entry size limit exceeded` |
| `max_total_bytes` | `archive total size limit exceeded` |

`max_entries` below 1 or above 2^31 - 1, a negative size, and a total above
2^62 are `Err("invalid archive limits")`.

## One codec for both hosts

`crates/shiki-providers/src/stream.rs` has the codecs and the framing of
archives. It does no I/O: it asks the host to read, write or flush the stream
inside, at most 64 KiB at a time, and less if the `file_limit` is smaller. The interpreter compiles the file, and native
programs link it from the provider archive. Results, limits and messages can
therefore not differ. Path rules and headers are Shiki code in
`std_extensions/archive.shiki.in` that calls the helpers of `std.archive`.

Five host operations carry this: `Compress.open_reader`, `open_writer`,
`finish`, `read_frame` and `write_frame`. The last two serve `std.archive`. They
are internal, declared and rejected per target as in ADR 0381, and Stage 2 types
them as operations on a stream.

Two tasks can hold one wrapped handle. A second operation at the same time is
`Err("stream busy")`, which closes nothing.

### ABI

| Interface | Change |
| --- | --- |
| Provider ABI v1 | appended `shiki_provider_v1_stream_open`, `_call`, `_drop` and their types. The version stays 1 |
| Host ABI v2 | none. The C runtime calls the existing TCP operations |
| Runtime ABI 3, Slot ABI 3 | none. `sizeof(Header) == 80`. A wrapped stream is a record of two fields |

`crates/shiki-rt/c/host_streams.c` is compiled into a program only if it uses
one of the five operations. Only then does it link the codecs.

## Targets

| Target | Streaming compression and archives |
| --- | --- |
| Interpreter | yes |
| Native Core, Linux and macOS | yes |
| Native Core, Windows | reading files. A program that writes one is SHK-B001 there, as before. Not tested |
| Native, `--pipeline legacy` | yes for programs that it bundles with the interpreter, such as those that use files |
| WASI P1, WASI P2, Wasm-GC, JavaScript, component, browser | SHK-B001 |

The buffered functions keep their targets. A program that uses only those does
not contain the new operations. The legacy pipeline bundles the interpreter for
programs that use files. The code that it generates itself has no streams, and
it still rejects `Io.buffer`. WASI can follow once its streams (ADR 0358) can
call a provider that reads from them.

## Verification

- `crates/shiki-providers/src/stream_tests.rs`: any split of the input, parity
  with the buffered codecs, corruption, limits, unfinished streams, and the
  peak memory of each codec with 32 MiB.
- `crates/shiki-cli/tests/fixtures/host/streaming.shiki`: 18 MiB line by line,
  all formats, damaged input, limits, unsafe paths and unfinished writers,
  each next to the buffered function. The interpreter
  (`crates/shiki-interpreter/tests/streaming_compression.rs`) and Native Core
  (`crates/shiki-cli/tests/selfhost/streaming.rs`) print the same text.
- `crates/shiki-cli/tests/fixtures/host/streaming_hostile.shiki`: operations
  after the end, a mutex, contradictory zip archives, 4 KiB paths, and all of it
  again with a `file_limit` of 4 KiB, in both hosts.
- The same files check effects and traits, compressed sockets in both hosts,
  and that the resident memory of a native program does not follow the size of
  the data.
- `crates/shiki-rt/tests/streams.c`: nested, cancelled, refused and closed
  streams in the C runtime, under ASan and UBSan.
- `crates/shiki-cli/tests/fixtures/host/streaming_files.shiki`: the same output
  and files from the interpreter and from a build with `--pipeline legacy`
  (`portable_standard.rs`).
- The rejection on other targets is in `portable_standard.rs` and
  `wasi_host.rs`, and the types of the Stage 2 checker in `selfhost_check.rs`.
