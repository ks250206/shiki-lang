# ADR 0381 — Random access to files

[Issue #703](https://github.com/ks250206/shiki-lang/issues/703), 2026-12-24.
A program can read a file from any position and change part of an existing
file. Before this, reading the end of a file meant reading all of it, and
changing one byte meant replacing the whole file. This extends
[ADR 0082](0082-io-udp-glob.md) (streams), [ADR 0068](0068-unified-file-root.md)
(permissions) and [ADR 0349](0349-host-provider-abi-v2.md) (native hosts).

## Operations

| Wrapper | Host operation | Success value |
| --- | --- | --- |
| `io.read_at(r, offset, n)` | `Fs.read_at(r, offset, n)` | `Array[Int]` |
| `io.seek(r, to)` | `Fs.seek(r, origin, offset)` | `Int`, the new position |
| `io.position(r)` | `Fs.position(r)` | `Int` |
| `fs.write_at(path, offset, data)` | `Fs.write_at(path, offset, data)` | `Unit` |

Each returns a task of `Result[_, String]` with `effects { Async, FileSystem }`.
`r` is a `FileReader`. `to` is `io.SeekFrom.Start(n)`, `Current(n)` or `End(n)`.
The host operation takes the origin as `"start"`, `"current"` or `"end"`,
because a host operation has no user-visible enum in its signature. Any other
text is `Err("expected a seek origin of start, current or end")`.

### Only a FileReader has a position

`TcpStream`, `Stdin`, `Stdout`, `Stderr`, `ByteBuffer`, `FileWriter` and
`FileLines` are rejected with `SHK-T001` by both type checkers. A trait like
`Seekable` would have one implementation and would not help a generic function,
so there is none. It can be added later without changing these signatures.

## The position and the read-ahead buffer

A `FileReader` reads ahead 64 KiB. It now reads the file by offset (`pread`,
or a positioned `ReadFile` on Windows) and keeps the offset itself. The shared
cursor of the file descriptor is not used.

- `position` is the offset of the next byte that a sequential read returns:
  the offset read so far minus the bytes still in the buffer.
- `seek` always drops the buffer, even if the target lies inside it. The next
  read therefore sees the file as it is after the seek. Keeping the buffer
  would save one system call and make the result depend on how much had been
  read ahead.
- `seek(Current(n))` counts from `position`, not from the end of the buffer.
- `read_at` neither reads the buffer nor touches the position. Tasks can call
  it on one reader at the same time, together with a sequential read. It never
  reports `stream busy`. In the interpreter the system calls run in parallel.
  Native hosts hold the lock that already covers every file operation.
- A sequential read that met the end answers `None` until a `seek`, as before.
  The file stays open now, so a program can seek back or read what another
  writer appended. `Io.close` or the last owner releases it.

`read_at`, `seek` and `position` leave the reader open and in place when they
fail. A failed sequential read still closes it (ADR 0082). After a close all
three return `Err("stream closed")`.

## Valid positions

A position is valid from 0 to the current size of the file, both inclusive.
The rule is the same for `read_at`, `seek` and `write_at`.

| Request | Result |
| --- | --- |
| Negative offset, or a seek to before byte 0 | `Err("position is before the start of the file")` |
| Beyond the size, or a sum that overflows `Int` | `Err("position is past the end of the file")` |
| `read_at` exactly at the size | `Ok([])` |

POSIX allows a seek past the end. A later write then leaves a gap of zeros,
and a later read looks like the end of the file. Both hide a wrong offset, so
the operation that has the wrong offset fails instead. The sum is computed
without wrapping.

`read_at` returns fewer than `n` bytes only when the file ends there. It
repeats short system reads itself. `n` outside `1..=min(file_limit, 16 MiB)` is
`Err("expected a read size of 1..N")`. `Io.read` lowers such an `n` silently,
which would make a short `read_at` ambiguous.

## file_limit

`file_limit` bounds the memory one operation needs and the size to which a
program may grow a file. It does not bound the files a program may open.

- `Fs.open_reader`, `seek` and `position` ignore it, and `read_at` applies it
  to `n` only. The end of a file of several GiB is readable with the default
  limit of 4 MiB.
- `write_at` accepts at most `min(file_limit, 16 MiB)` bytes per call,
  otherwise `Err("byte limit exceeded")`.
- Replacing bytes inside the current size does not check the size, so a file
  that is already larger than the limit can be changed in place.
- A write that makes the file longer requires the new size to be within
  `file_limit`, otherwise `Err("file would exceed N bytes")` and nothing is
  written. This is the rule of `Fs.append_text`.

The size is read when the operation runs. Another process can change the file
between that and the write, as with every other file operation.

## Changing part of a file

`write_at` needs `modify` (or `modify_root`). `create` neither suffices nor
adds anything. The file must exist and be a regular file. `write_at` never
creates or truncates one and never leaves a gap. `Fs.create_writer` and
`Fs.append_writer` are unchanged. Neither gets a position, because a seek in an
append writer would have no effect on where the bytes go.

The checks run in this order, and the first failure is the result: permission,
path, byte values and count, the existing regular file, position, growth. An
empty write performs all of them. The bytes are written in place, so an error
of the operating system can leave a part of them. `Fs.replace_bytes` remains
the atomic way to replace a file.

No component of the path may be a symbolic link. A link to the file itself is
`Err("expected a regular file")`. A link where the path needs a directory is
`Err("permission denied: <path>")`, also when it stays inside the root. The C
runtime opens every path this way (ADR 0349), so the interpreter does the same
for `write_at` and both hosts refuse the same paths. The older operations of
the interpreter still follow such a directory link through cap-std. Changing
them would break programs that run today.

`write_at` takes a path, like `Fs.append_text`. The alternatives were:

- **A handle that reads and writes at positions.** It needs a new built-in type
  in the frozen Stage 0 checker, in Stage 2 and on every target, and its name
  could collide with existing user types. Opening a file per write costs a few
  system calls. A handle can be added when a program needs many small writes.
- **Returning a `FileWriter`.** A writer from `append_writer` would have the
  same type, so a wrong `seek` could only fail when it runs.

## Signatures and wrappers

The checker of Stage 0 is frozen. As in
[ADR 0326](0326-nonblocking-channels-fair-select-watch-and-broadcast.md), the host injects a
declaration of each used operation before it checks a program, and each
backend must implement or reject the call. `std.io` and `std.fs` must also load
without that step, so their new wrappers are separate sources in
`crates/shiki-interpreter/src/std_extensions` that the loader appends. Stage 2
has the signatures in its own table (`compiler/infer.shiki`).

A program that already declares its own `read_at` or `SeekFrom` is not
affected. The new names are only reachable through the module.

## Native runtime and ABI

The four operations are rows in the operation table of the C host runtime,
which runs all file streams. No provider is involved. Host Provider ABI v2,
Provider ABI 1, Runtime ABI 3 (`sizeof(Header) == 80`) and Slot ABI 3 do not
change. Native executables report every success and every error with the text
of the interpreter.

## Targets

| Target | `read_at`, `seek`, `position` | `write_at` |
| --- | --- | --- |
| Interpreter | yes | yes |
| Native, Core and legacy pipelines, Linux and macOS | yes | yes |
| Native, Windows, Core pipeline | yes | SHK-B001, like every other write |
| Native, Windows, legacy pipeline | yes | yes |
| WASI P1, WASI P2 | SHK-B001 | SHK-B001 |
| Wasm-GC, JavaScript, browser, component | SHK-B001 | SHK-B001 |
| Playground | no file access | no file access |

The legacy pipeline bundles the interpreter, which uses cap-std on Windows. The
C runtime of Native Core has only file reading there (ADR 0349). `--pipeline
core` and object output therefore report SHK-B001 for `write_at`, as for
`Fs.write_bytes` and `Fs.create_writer`. `--pipeline auto` falls back to the
bundled interpreter. None of this was run on Windows.

Preview 1 has `fd_pread` and `fd_pwrite`, so WASI can follow. Its stream
runtime (ADR 0358) needs the changes to the buffer described above first.

## Verification

- `crates/shiki-interpreter/tests/file_random_access.rs`: files of 16 MiB + 5,
  33 MiB and 5 GiB + 1 read from their end under the default limit and a limit
  of 64 bytes, stale read-ahead, the end and appended data, concurrent reads,
  invalid positions and sizes, closed readers, each permission, paths through
  symbolic links, the type error for every other handle, and the file runtime
  in the Rust source of a program that only calls `write_at`.
- `crates/shiki-rt/tests/host_ops.c`: the same rules in the C runtime,
  including a sparse file of 5 GiB.
- `crates/shiki-cli/tests/selfhost/host_ops.rs` with
  `tests/fixtures/host/random.shiki`: Native Core and the interpreter print the
  same results and leave the same files under nine policies, also for paths
  through symbolic links inside the root.
- The rejection of the operations on each other target is checked in
  `crates/shiki-cli/tests/portable_standard.rs` and
  `crates/shiki-cli/tests/wasi_host.rs`. The type errors of the Stage 2 checker
  are compared with Stage 0 in `crates/shiki-cli/tests/selfhost_check.rs`.
