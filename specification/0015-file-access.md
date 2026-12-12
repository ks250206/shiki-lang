# ADR 0015 — CLI input and directory access

The native interpreter uses the existing task and effect model. `Cli` tasks require Console, `Fs` tasks require FileSystem and both require Async. A returned `Err` from an async entry point with signature `Result[Unit, String]` is diagnostic SHK-R011 (exit 1). CLI input errors before execution are SHK-I005.

Only `run` can opt into a UTF-8 stdin snapshot with `--stdin` and pass arguments after `--`. Reading the snapshot multiple times returns the same value. Guest stderr is disabled in JSON diagnostic mode. File access requires separate optional read and create roots in a trusted policy. Open them relative to that policy, resolve guest paths via directory handles, reject absolute and parent components, and create files exclusively. No overwrite, delete or metadata update API is provided. Files and stdin have a 4 MiB limit per value. Directory listing returns sorted direct names up to 16,384 entries. A failed write can leave a partial file.

Use dedicated directories on trusted local filesystems. A policy does not isolate a process or impose a total disk quota. File operations may block. Cancellation does not roll back a write. The CLI compiled targets and browser interpreter do not implement these host tasks.

String concatenation requires two strings. Finite F64 parsing, decimal formatting, string paths, line splitting, joining and Option/Result conversion are portable. See [the guide](../docs/src/content/docs/guide/files.md) and [portable test](../tests/conformance/formatting.shiki).
