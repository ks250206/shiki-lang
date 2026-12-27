# ADR 0458 — Persistent outbound TCP streams in WASI 0.2

Accepted for #830 (v0.14.0, 14.9a). This extends
[ADR 0337](0337-wasi-http-and-sockets-components.md) and uses the
[ADR 0367 executor](0367-wasm-core-lowering-and-ownership.md).

## Operations and worlds

A `wasip2` command or HTTP handler can await `Tcp.connect(address)` with
`Async` and `Network`. The result holds a `TcpStream`. A write flushes its
bytes and leaves the send side open. The existing `Tcp.exchange` still
shuts down its send side and reads through EOF.

| Operation | Stream contract |
| --- | --- |
| `write`, `send_binary`, `send_text`, `send` | Up to 64 KiB per call. Text uses UTF-8. Array elements must be bytes. |
| `read` | A positive bound is required. EOF returns an empty array. |
| `recv`, `recv_binary`, `recv_text` | An optional positive bound limits bytes. EOF returns `None`. A short text buffer leaves the incomplete scalar for the next text or binary read. Invalid UTF-8 closes the stream. |
| `read_exact` | Zero through 16 MiB, in reads bounded by the receive limit. Premature EOF closes the stream. |
| `chunks`, `next` | A fixed read size and the same cursor as the stream. |
| `close` | Idempotent. Subsequent reads and writes through any alias fail with `stream closed`. A zero-byte exact read always succeeds. |

Handlers add socket imports outside the minimal proxy world. As with
`Tcp.exchange`, Wasmtime serve needs `-S cli,inherit-network`. Preview 1
(`wasm`) reports a positioned `SHK-B001` for network operations. The
WASI adapter also rejects TLS, listen, accept and listener address queries
at the call site. The `Io` operations on a socket and WIT library exports
remain outside this change.

## Capabilities and limits

The build reads one validated policy snapshot. Only a byte-for-byte match
for a canonical numeric IP and nonzero port in `network` authorizes a
connect. The socket family and address come from that very record before
any socket import runs. DNS and HTTP grants cannot authorize a TCP stream.
An absent grant returns `Err("permission denied: Tcp.connect")`, even under
a host with ambient network access. Rebuild to change the grants.

```json
{"network":["127.0.0.1:9000"],"timeout_ms":1000,"receive_limit":4096,"max_connections":4}
```

The adapter embeds the per-operation `timeout_ms` (default 10,000, maximum
600,000), `receive_limit` (alias `max_bytes`, default 65,536, maximum 524,288)
and `max_connections` (default and maximum 32 persistent connections per
instance, including pending connects). Each minimum is one. The last two
settings apply to persistent TCP streams. An omitted receive size selects
the limit. An explicit out-of-range size fails before reading.

## Ownership and scheduling

The [adapter builder](../crates/shiki-cli/src/backend/wasip2.rs) generates
one bounded table of scalar globals. The component encoder disallows
private adapter memory and Wasm tables. Each row contains the stream key,
socket, input and output handles, two busy bits, up to three pending UTF-8
bytes and their length, and a pollable and absolute deadline per direction.
A synchronous call loads one row into working globals and saves any changes
before yielding. No pointer into scratch survives a suspension.

The low eight bits of a handle select a row. Bits 8–27 hold the chunk
size for a `TcpChunks` alias. The high 36 bits are a monotonically increasing
generation. Zero marks a vacant row. Exhaustion refuses new connections
without wrapping. Every resume, cancellation and close validates the row
and generation before touching its resources.

One reader and one writer can run concurrently. A second operation in
the same direction returns `TCP reader busy` or `TCP writer busy`. Connect
uses the reader subscription until `finish-connect` returns its two streams.
The executor polls ready tokens together with the shorter of the next task
timer and the earliest applicable socket deadline. A retry keeps its
original deadline. A policy timeout returns `Err("timeout")`.

Cancellation by `Task.timeout`, a losing `Task.select` arm or a failed sibling
abandons the pending operation before running `defer`. A cancelled raw
`read` relinquishes its reader and keeps the stream. A cancelled connect,
receive, exact read or write closes the row because ownership or the byte
position may be uncertain. A deferred `Tcp.close` is safe in all cases.
The executor wakes other waiters to recheck their generations. The
[stream adapter](../crates/shiki-cli/src/backend/wasip2/tcp-streams.wat)
drops pollables first, then input and output streams, then the TCP socket.
It also sweeps unclosed rows at command return, process exit and handler
return. The generated proxy wrapper sweeps before rethrowing a Shiki
exception. A hard engine trap cannot run guest code. The host must discard
the failed instance as required by ADR 0337.

## Verification and Wave 3 handoff

The [Wasmtime tests](../crates/shiki-cli/tests/wasip2/tcp.rs) exercise
commands and reused handlers with at most 40 resources and component
handles. The peer observes disconnects, including after handler failures.
The [Preview 1 suite](../crates/shiki-cli/tests/wasip2_interruptible_net.rs)
checks rejection before publishing a module.

One Linux x86-64 release build of Stage 2 produced **6,589 Core functions**
(**+5** from the v0.13.0 baseline of 6,584). This meets the +5 to +20
budget and leaves 411 before the 7,000 warning threshold. The count comes
from the saved Core JSON. Stage 3 was outside this check. Provider ABI v1,
Host ABI v2 and Runtime/Slot ABI v4 stay unchanged.

During Wave 3 integration, mark the outbound stream subset of `std.net`
as supported in `docs/src/target-support.mjs` for commands and socket-enabled
proxies. Keep the TLS and listener restrictions. Regenerate and review
`tests/wasm-matrix/baseline/` together with the required entries on the
integration branch, including changes from compile-time refusal to guest
policy denial. Keep Preview 1 refusals.
