# ADR 0311 — Direct WASI Preview 1 binary emission

Decision for #532, following ADRs 0298, 0309 and 0310.

## Compiler boundary

For `--target wasm`, Stage 2 checks the package and lowers reachable Core
functions. It retries with the bundled prelude for collection and library
methods. The Shiki WasmGC encoder emits a command module and sends the
hexadecimal bytes through the artifact service. The service decodes and
publishes those bytes. Running invokes Wasmtime 51 or later with GC,
function references and exceptions enabled. Neither operation needs Rust
source generation, Cargo, rustc, Node or a JavaScript host.

The existing `wasm-gc` target retains its JavaScript imports and main ABI.
Unsupported Core operations can request the ADR 0310 host handoff before
execution. Standalone Stage 2 reports SHK-B001. The frozen Stage 0 seed
retains its own backend.

## Memory and imports

Records, enum payloads, byte strings, arrays, closures and persistent AVL
nodes use the existing GC layout. Only the Preview 1 boundary uses the
exported linear memory. It begins at one 64 KiB page and grows in whole
pages. The first 128 bytes hold the iovec, transfer counts, cursor, trap
state, clock result and number formatting scratch. Variable-length data
starts at byte 128. The guest copies incoming bytes into GC arrays before
reusing scratch. Output retries short writes until the entire buffer has
been transferred. A failed or zero-progress write terminates the command.

All imports belong to `wasi_snapshot_preview1`. The diagnostic path uses
`fd_write`, `proc_exit`, `environ_sizes_get` and `environ_get`. Reachable
effects select additional imports for stdin, argv, clock and random data.
The argv adapter drops the command name. Sequential await lowering uses
a separate WASI operation list to preserve the compiler bridge ABI.
The CLI keeps its existing policy validation and passes no ambient
environment to the guest. As in ADR 0188, Random.bytes requires an
explicit random grant and accepts counts from 0 through 65536. The CLI
translates the validated grant into `--env=SHIKI_WASI_RANDOM=1`. Standalone
Wasmtime users can pass that same option. Further capability enforcement
belongs to #533.

## Command and diagnostics

The exported `_start: () -> ()` calls the entry function. Unit, Some and
Ok return normally. A single-Int ExitCode record and awaited Cli.exit or
Process.exit use proc_exit. Err and None report SHK-R011. The outer
try_table catches the Shiki exception tag after cleanup. The encoder
resolves source byte offsets to logical paths and line and column positions
at build time. Passive data segments contain the text and schema version 1
JSON diagnostics. The guest combines these with computed assertion, error
or bounds values, writes stderr and exits with status 1.

For JSON, the guest reads `SHIKI_DIAGNOSTIC_FORMAT=json`. The CLI supplies
that setting for `--format=json`. The equivalent standalone command is

```sh
wasmtime run -W gc=y,function-references=y,exceptions=y --env=SHIKI_DIAGNOSTIC_FORMAT=json out.wasm
```

Omit the environment option for text. Runtime math uses Wasm instructions,
range reduction and finite series. Scalar transcendental functions have
finite precision. The implementation does not guarantee correct rounding or
identical last digits across backends. Decimal output is exact since #645:
it prints the shortest decimal that converts back, as the interpreter does.
Values from 0.0001 up to 10^15 with at most 15 digits use F64 arithmetic,
which is correctly rounded there. The rest use exact integers.

## Reproducibility

Function, syscall and diagnostic indices follow deterministic Core traversal
order. No timestamp or compiler temporary directory enters the guest.
The selfhost_wasmgc integration test compares independent builds and checks
the standalone guest against CLI execution with unavailable Rust tools.
The separate bootstrap gate requires 16 conformance cases at each of four
stages and byte equality between Stage 2 and Stage 3 for all five artifacts
defined by the bootstrap script.
