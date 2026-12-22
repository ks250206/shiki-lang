# ADR 0312 — Capability checks and benchmarks for direct WASI

Issue #533 extends the Preview 1 command ABI in ADR 0311. Stage 2 builds a
portable module without embedding environment values, host paths or grants.
A policy on build validates the deployment configuration. Run and bench
require their own grants. Invalid policies report SHK-I005 at the policy
path. A denied operation returns Err with the operation name. Propagating
that error out of main produces SHK-R011.

## Authority

The host resolves read_root, create_root and modify_root relative to the
policy file. The alternative files object names one root and a nonempty
allow list using read, create and modify. Each granted operation class
receives a separate Wasmtime preopen, in this order starting at fd 3.
SHIKI_WASI_READ, SHIKI_WASI_CREATE and SHIKI_WASI_MODIFY identify these
descriptors. Wasmtime confines path resolution to the preopen. The
generated module checks the operation class and requests minimal rights
when opening files. Wasmtime CLI preopens themselves have broader rights.
Only run modules produced by the trusted compiler with these grants.

Fs.read_text uses path_open and fd_read with a 4 MiB limit. Fs.write_text
uses exclusive creation and retries short fd_write transfers. Fs.list
uses fd_readdir with a bounded buffer. All three close the descriptor.
Fs.exists and Fs.metadata use path_filestat_get. Fs.create_dir uses
path_create_directory and Fs.rename uses path_rename within the modify
root. The runtime copies strings between GC and linear memory.

The environment array grants individual names. The host encodes a granted
key K as SHIKI_VALUE_K with a leading 1 followed by its value, or 0 for an
unset key. The prefix separates user data from runtime controls. Neither
the ambient environment nor control variables are exposed by Env.get.
The boolean clock and random grants map to SHIKI_WASI_CLOCK=1 and
SHIKI_WASI_RANDOM=1. Clock reads use clock_time_get and entropy uses
random_get. Arguments after -- use args_get without the command name.

## Measurement and verification

The comparison driver requests a fresh Stage 2 command for each selected
Core benchmark. The guest warms up, calibrates a batch unless iterations
were specified, and times ten batches using a private monotonic timer.
This timer grants no clock access to user operations. Wasmtime startup and
compilation occur outside the measured interval. The driver consumes the
batch size and ten durations using the common statistics and baseline code.

Run scripts/conformance.py without migration flags with a Stage 2 CLI or
SHIKI_STAGE2_BIN. Set RUSTC and CARGO to nonexistent paths to detect
toolchain dependencies. The direct suite compares the Python oracle, Core
fixtures across interpreter, native, WASI and JS. It builds each WASI
command and runs it under Wasmtime. A separate decimal case covers the
interpreter, WASI and JS. Native user objects reject F64 intrinsics, so
the legacy native decimal comparison still requires Rust.
The historical --backends-only route accounting suite deliberately selects
the Stage 0 driver via --pipeline. It remains a separate compatibility test.

## Addendum: host operations of #648

[ADR 0358](0358-wasi-host-operations.md) replaces the file paragraph above.
The operations now run in the shared runtime of `compiler/wasi_host.shiki`,
report the cause of a file error, and take `files.temp`, `file_limit`,
`timeout_ms` and `system` from the policy.
