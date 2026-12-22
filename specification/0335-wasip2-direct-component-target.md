# ADR 0335 — Direct WASI 0.2 command components

Accepted for #547, following ADRs 0311–0313 and 0334.

## Target and compiler boundary

`shiki build main.shiki --target wasip2 -o app.wasm` writes a WebAssembly
Component implementing `wasi:cli/command@0.2.0`. Its only public export is
`wasi:cli/run@0.2.0`. A WASI 0.2 host can execute it as a command. The
`component` target continues to expose user-defined WIT library exports.
The ABI report identifies the new command as `wasm32-wasip2`.

Stage 2 selects the same checked, optimized Shiki Core and direct WasmGC
encoder as `--target wasm`. Cache keys include the target. The host artifact
service resolves `shiki:providers` first, then passes the linked module and
the adapter to `wit_component::ComponentEncoder` with validation enabled.
It stages the finished bytes before publishing. The component header is
`00 61 73 6d 0d 00 01 00`. There is no interpreter bundle fallback for
unsupported programs. A source checkout can also run the Shiki emitter
under Stage 0, passing resolved sources, provider facades and an optional
prelude over stdin.

The CLI build assembles the source adapter in
[adapter.wat](../crates/shiki-cli/src/backend/wasip2/adapter.wat) with the
locked `wat` crate. [command.wit](../crates/shiki-cli/src/backend/wasip2/command.wit)
describes its WASI imports. The encoder removes unused adapter functions and
imports. The compiler distribution embeds the adapter and the prebuilt
provider reactor. User builds need neither Cargo nor rustc, a WASI SDK,
wasm-tools, Node, or a downloaded adapter. Running and benchmarking require
Wasmtime 51 or later with GC, function references and exceptions.

## Command and memory

The adapter imports the guest's `memory` and `_start`. Normal return lifts
to `ok`. For a published command, Preview 1 `proc_exit` calls the stable
`wasi:cli/exit.exit` with success for zero and failure otherwise. This ABI
represents two outcomes. Temporary `shiki run` commands instead use
`exit-with-code` and Wasmtime's `-S cli-exit-with-code=y` so the shell
receives the guest's numeric exit status. `--timeout-ms N` supplies a
positive execution deadline via `-W timeout=Nms`. It excludes compilation.

Shiki retains the ADR 0311 scratch area and GC values. The guest records
the highest page it has reserved at byte 120 of memory zero. The adapter
exports `cabi_realloc` for canonical import results. Each synchronous call
starts its result block above that page and reuses the temporary pages
after copying returned values. The allocator aligns each allocation and
checks the wasm32 bounds before growth. No resource handle depends on
the contents of a previous temporary page.

The linked reactor's memory one remains private. The reactor imports
`random_get`, `environ_sizes_get`, `environ_get`, `clock_time_get`, `fd_write`
and `proc_exit`. As in ADR 0313, the linker bridges internal table seeding
through a saved word of memory zero, returns unsupported for libc I/O,
environment and clock requests, and traps on reactor exit. This grants
no Shiki operation access to random bytes or the ambient environment.

## Preview 1 calls and WASI 0.2 services

| Guest calls | Adapter behavior |
| --- | --- |
| `args_sizes_get`, `args_get`, `environ_sizes_get`, `environ_get` | Flatten `wasi:cli/environment` lists into NUL-terminated strings and pointer vectors. The guest removes argv[0]. |
| `fd_read`, `fd_write` on standard streams | Borrow the handles from `wasi:cli/stdin`, `stdout` and `stderr` for blocking `wasi:io/streams` calls. Closed input is EOF. Limit each blocking write and flush to 4096 bytes and return the count for the guest's retry loop. Drop owned handles and errors. |
| `clock_time_get`, `random_get` | Convert `wasi:clocks/wall-clock` datetimes to nanoseconds, use `monotonic-clock.now` for durations, and copy `wasi:random/random.get-random-bytes` into the requested range. |
| `path_open`, file `fd_read`, `fd_write`, `fd_close` | Select the preopen by ordinal from `wasi:filesystem/preopens.get-directories`. Use `wasi:filesystem/types` descriptor methods `open-at`, `read` and `write`. Advance an explicit offset by the transferred count and drop the descriptor on close. |
| `path_filestat_get`, `fd_readdir` | Translate `stat-at` type, size and modification time, preserving no-entry for `Fs.exists`. Convert a directory stream to bounded Preview 1 entries for the guest's sorted `Fs.list`. |
| `path_create_directory`, `path_rename`, `path_remove_directory`, `path_unlink_file` | Use the corresponding descriptor methods. Rename stays within one root. `Fs.remove` uses a no-follow stat and accepts regular files and empty directories. |

This adapter implements the direct emitter's synchronous subset. It uses
one iovec, one open guest file or directory at a time (fd 6), and one
bounded directory listing with cookie zero. It is internal to Shiki.
It does not support arbitrary Preview 1 binaries.

## Authority and testing

The ADR 0312 policy applies independently to every run and benchmark.
Build validates the policy and embeds no grants, paths or secret values.
The guest always checks the operation class. Wasmtime protects the
preopen boundary. A host launching an artifact independently chooses the
grants anew. Only trusted compiler output should receive these preopens,
as Wasmtime's CLI directory grants can be broader than Shiki's operations.

* `read_root`, `create_root` and `modify_root` become preopens in that
  order, starting at fd 3 and skipping absent grants. The host passes
  `SHIKI_WASI_READ`, `SHIKI_WASI_CREATE` and `SHIKI_WASI_MODIFY`.
  `Fs.write_text` creates exclusively. Rename and removal require modify.
  `write_root` is an alias for `modify_root`. The equivalent `files`
  object takes a root and a nonempty allow list.
* `environment` (alias `env`) names individual keys. The host encodes
  a granted value as `SHIKI_VALUE_K=1value` or an absent key as
  `SHIKI_VALUE_K=0`. No user key can set a runtime control.
* `clock` and `random` enable `SHIKI_WASI_CLOCK=1` and
  `SHIKI_WASI_RANDOM=1`. The private monotonic timer for ten benchmark
  samples does not enable the guest's clock operations.

The direct suite in [conformance.py](../scripts/conformance.py) builds
both WASI artifacts and runs them under Wasmtime. The
[wasip2 integration tests](../crates/shiki-cli/tests/wasip2.rs) validate
components with wasmparser, decode the command world and exercise large
streams, exits, timeouts, provider linking, allowed and denied operations
and timed batches with missing Cargo and rustc paths.

## Addendum: host operations of #648

[ADR 0358](0358-wasi-host-operations.md) extends the adapter. It holds no
table of open files: a guest descriptor from 16 up is a component handle plus
16, and the guest passes explicit offsets. Several files can be open at once,
`fd_readdir` continues from its cookie, and `poll_oneoff`, `fd_sync`,
`fd_fdstat_get` and `fd_filestat_get` are available. Each WASI error code maps
to its Preview 1 errno, so the guest can name the cause of a failure.
