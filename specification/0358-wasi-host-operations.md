# ADR 0358 — Files, streams, time and terminal operations on WASI

[Issue #648](https://github.com/ks250206/shiki-lang/issues/648), 2026-12-23.
`--target wasm` (WASI Preview 1) and `--target wasip2` (WASI 0.2) now run the
host operations that WASI can express, with the interpreter's results and
messages. An operation that WASI lacks is a positioned SHK-B001. This extends
[ADR 0312](0312-direct-wasi-policy-and-conformance.md) and
[ADR 0335](0335-wasip2-direct-component-target.md). The Runtime, Slot and
provider ABIs do not change.

## One runtime for both targets

[compiler/wasi_host.shiki](../compiler/wasi_host.shiki) holds the runtime as
Shiki source over the Preview 1 calls. The compiler appends it as the last
module of a program that performs one of its operations, and lowering turns
each operation into a direct call. Only the functions that `main` reaches are
compiled. The wasip2 component contains the same core module, and
[adapter.wat](../crates/shiki-cli/src/backend/wasip2/adapter.wat) translates
the calls. Both targets therefore share every permission check, path rule,
limit and message. The module is named `std.wasi_host`. A program cannot
declare a module of that name, which would reach the calls without a check.

A stream value is a record around one shared cell. Copies share the cursor
and the closed state. The runtime closes a descriptor on every path of the
operation that opened it, on close, on a failed read or write, and when the
program ends.

When `main` returns, returns `Err`, traps or calls `Cli.exit`, the runtime
runs `defer` and `errdefer`, flushes the open writers, closes the descriptors
and removes the temporary entries of the run. `Cli.exit` on WASI formerly
ended the process without `defer`.

## Support table

Interpreter supports every row. "Native" is the Stage 2 native target of
[ADR 0349](0349-host-provider-abi-v2.md) on Linux and macOS.

| Operation | Native | wasip1 | wasip2 | Preview 1 calls, or the reason |
| --- | --- | --- | --- | --- |
| `Fs.read_text`, `read_bytes` | yes | yes | yes | `path_open`, `fd_filestat_get`, `fd_pread` |
| `Fs.write_text`, `write_bytes` | yes | yes | yes | exclusive `path_open`, `fd_pwrite` |
| `Fs.append_text` | yes | yes | yes | `fd_pwrite` at the end of the file |
| `Fs.replace_text`, `replace_bytes` | yes | yes | yes | exclusive sibling file, `fd_sync`, `path_rename` |
| `Fs.exists`, `metadata` | yes | yes | yes | `path_filestat_get` without following the last link |
| `Fs.list` | yes | yes | yes | `fd_readdir` with cookies |
| `Fs.create_dir`, `remove`, `rename` | yes | yes | yes | the `path_*` call of the same name |
| `Fs.open_reader`, `create_writer`, `append_writer` | yes | yes | yes | buffered `fd_pread`, `fd_pwrite` |
| `Fs.lines`, `next`, `close` | yes | yes | yes | |
| `Fs.lines` with an encoding | SHK-B001 | SHK-B001 | SHK-B001 | The runtime decodes UTF-8 only |
| `Fs.csv`, `next_record`, `close_records` | yes | yes | yes | |
| `Fs.create_temp_dir`, `create_temp_file`, `remove_temp` | yes | yes | yes | exclusive creation of numbered names, needs `files.temp` |
| `Io.stdin`, `stdout`, `stderr`, `buffer`, `contents` | yes | yes | yes | |
| `Io.read`, `read_until`, `read_line`, `write`, `flush`, `close` | yes | yes | yes | Not for `TcpStream`, see #649 |
| `Env.get`, `Env.list` | yes | yes | yes | `environ_get` |
| `Clock.now_millis`, `monotonic_nanos` | yes | yes | yes | `clock_time_get` |
| `Task.sleep` | yes | yes | yes | `poll_oneoff` |
| `Random.bytes`, `Uuid.v4` | yes | yes | yes | `random_get` |
| `Cli.args`, `stderr`, `exit` | yes | yes | yes | |
| `Cli.stdin` | SHK-B001 | yes | yes | `fd_read` |
| `Cli.read_line`, `is_terminal`, `color`, `progress` | yes | yes | yes | `fd_read`, `fd_fdstat_get`, `NO_COLOR` |
| `Sys.platform` | yes | yes | yes | The compile target, one CPU |
| `Cli.read_frame` | SHK-B001 | SHK-B001 | SHK-B001 | Framed input is a compiler service |
| `Process.run`, `Process.spawn`, `std.process.start` | yes | SHK-B001 | SHK-B001 | WASI cannot start a process |
| `Signal.listen`, `Signal.next` | yes | SHK-B001 | SHK-B001 | WASI delivers no signals |
| `Sys.hostname`, `Sys.pid` | yes | SHK-B001 | SHK-B001 | WASI exposes neither |
| `Sys.cwd` | yes | SHK-B001 | SHK-B001 | Paths are relative to a granted root |
| `Sys.home_dir`, `Sys.temp_dir` | yes | SHK-B001 | SHK-B001 | WASI has no such directories |
| `Task.join`, `zip`, `select`, `all`, `timeout` around these operations | yes | SHK-B001 | SHK-B001 | The WASI scheduler runs only tasks, channels and `Task.sleep` |

The diagnostic points at the operation and names it together with the reason:

```text
main.shiki:2:21: error[SHK-B001]: unsupported WASI Process.run: WASI cannot start a process
```

Two limits of the language on WASI are older than this change and are not
host operations: `await` of a program's own async method and an async closure
with parameters. Each is SHK-B001 at the expression. Use an async function
instead. `fs.glob` was a third until `String.to_lower` reached Wasm
([ADR 0357](0357-wasm-compute-provider-policy.md), #643).

wasip1 accepted a program with imports only through Stage 2. It now takes the
package route of wasip2 with `--pipeline core`, or when it uses an operation
that the bundled runner lacks.

An HTTP handler (`wasi:http/proxy`) has no files, environment or standard
input. These operations stay SHK-B001 there. Sockets and HTTP belong to #649.

## Errors

A file error names its cause and path as in the interpreter, for example
`file not found: missing`, `permission denied: a`, `not a directory: a/b`,
`file already exists: a` or `expected a regular file`. The former text
`file operation failed: Fs.read_text` is gone. Any other errno reads
`a: I/O error (WASI errno 29)`, because WASI has no text for it. A missing
grant is still `permission denied: Fs.read_text`.

`Cli.stderr` ends its text with a newline, as
[ADR 0209](0209-native-cli-and-environment.md) requires.

## Authority

The policy keys of ADR 0312 keep their meaning. These are new, with the
interpreter's names and bounds:

| Key | Guest setting |
| --- | --- |
| `files.temp` | `SHIKI_WASI_TEMP`, a relative path in `files.root` |
| `file_limit` | `SHIKI_WASI_FILE_LIMIT`, 1 to 64 MiB, default 4 MiB |
| `timeout_ms` | `SHIKI_WASI_TIMEOUT`, bounds `Task.sleep` |
| `system` | `SHIKI_WASI_PLATFORM`, only `"platform"` is a known fact |

`Env.get` cannot name a setting: a granted key reaches the guest as
`SHIKI_VALUE_K`, and every other key is `permission denied`. The value
`SHIKI_VALUE_K=2` stands for a value over 64 KiB and `3` for one that is not
UTF-8, so the program gets the interpreter's error instead of `None`.

An operation first checks its grant, then the text of the path, then calls
WASI. `Fs.replace_text` and `Fs.replace_bytes` check the path first, as in the
interpreter. A path is rejected if it is empty, absolute, or contains `..`, a
backslash, a colon or a NUL, on every host. Preopens confine what remains:

* A link in the middle of a path that leaves the root is `permission denied`.
  A link that stays inside the root is followed.
* The last component is never followed, except by `Fs.list`, which lists the
  target of a directory link that stays inside the root. Reading, appending or replacing a
  link is `expected a regular file`, creating over one is
  `file already exists`, and `Fs.metadata` reports `symlink`.
* A trailing `/` or `/.` asks for a directory, and follows a link to one inside
  the root, so `Fs.metadata` reports `directory` there. If the entry is a file,
  the error is `not a directory`, also for `Fs.exists` and when a file is
  renamed to such a name.
* `Fs.remove` and `Fs.rename` do not follow a link given as the entry to remove
  or rename, and refuse it: by its bare name it is `expected a regular file or
  directory`, and with a trailing `/` `not a directory`, or `file not found` if
  its target is missing. A link with a trailing `/` as the destination of
  `Fs.rename` is `not a directory`. By its bare name the destination follows
  POSIX: a file replaces the link itself, not its target, and a directory is
  `not a directory`.
* No file is created or replaced under a name that asks for a directory. With a
  trailing `/` the error is `is a directory`, even if the name is a file or
  missing, so `Fs.replace_text("f.txt/", s)` says so too. If the parent is
  missing or a file, creating reports that instead. With `/.` a file is `not a
  directory` and a missing name `file not found`. The interpreter checks all
  this before it changes anything. On WASI the package checks only
  `Fs.replace_text` and `Fs.replace_bytes` with a trailing `/`, and leaves the
  rest to the WASI runtime and its host. These results were compared on Linux.
* On Windows a directory junction behaves like a link, except that Wasmtime
  does not follow it even if its target is inside the root.
* A temporary area that is a link out of the root is `permission denied`.
  Removing a temporary tree unlinks the links in it without following them.

Without a policy, every operation that needs a grant is denied. A policy
without `clock` denies the clock on WASI. The interpreter allows it unless
`clock` is `false`.

## Differences from the interpreter

* WASM GC has no finalizer, so dropping the last reference to a writer does
  not flush it. The runtime flushes the open writers before an operation that
  looks at a path, and at the end. A reader can therefore see text that the
  interpreter still holds in the buffer of a live writer. A flush that fails
  this way is reported by the next operation on the writer.
* `Fs.replace_text` cannot copy the permissions of the replaced file.
* `Cli.color` gives no spelling suggestion for an unknown color.
* On Windows, `Fs.replace_text` and `Fs.replace_bytes` over a file that the
  program still has open are `permission denied`. Close the stream first.
* Text from standard input that is not UTF-8 is SHK-R011 at the call. The
  interpreter's driver reads the input first and reports SHK-I005. Every
  later `Cli.stdin` returns the same error.
* `Cli.stdin` after a line was read returns the rest of the input. The
  interpreter's driver holds the whole input and returns all of it. WASI does
  not keep the lines a program has read, so a stream of any length can be
  read line by line.

## Verification

[wasi_host.rs](../crates/shiki-cli/tests/wasi_host.rs) runs each program on
the interpreter, wasip1 and wasip2 at once and compares the output, exit
status and resulting files. It covers causes, partial reads and writes, end
of input, limits, denied grants, `..` and absolute paths, links and
junctions, cleanup after a trap, `Err` and exit, more opened files than a
Unix process may hold, `std.fs` through both pipelines, and the position of
each unsupported operation.

The self-compiled compiler has 4,343 Core functions, within the limit of
8,192.
