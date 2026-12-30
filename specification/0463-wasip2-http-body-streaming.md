# ADR 0463 — Streaming HTTP bodies in WASI 0.2

Accepted for [#832](https://github.com/ks250206/shiki-lang/issues/832), v0.14.0 (14.9c).
This implements the client and body operations of
[ADR 0383](0383-http-streaming-and-sse.md) on the
[HTTP adapter](../crates/shiki-cli/src/backend/wasip2/http.wat).
The authority checks and virtual clients of
[ADR 0459](0459-wasip2-hostname-https-and-web-client.md) still apply.

## Two worlds

A command and an incoming handler can both use `web.request_stream`,
`send_stream`, `start_upload`, `upload`, `finish_upload` and `abort_stream`.
Pass a name such as `https://api.test` to `Http.connect` or
`web.request_stream` under an `https_hosts` grant. A one-shot request
disconnects the temporary virtual client in a defer. The body owns its
exchange independently of that client. GET and HEAD cannot begin an upload.
A streamed upload is half duplex. After `web.start_upload`, always call
`web.finish_upload` to obtain the response head and reader, or
`web.abort_stream` to discard the exchange. On an upload writer, `Io.close`
finishes only the outgoing body. Repeated closes are harmless and keep
the row and response future available to `web.finish_upload`. For early
exits, defer `web.abort_stream` immediately after starting the upload.
`web.upload` does this internally so cancellation while waiting for the
source also releases its hidden writer. On success the new reader has a
different generation and the deferred abort has no effect.

The `wasip2:http` world accepts this additional entry signature.

```shiki
import std.io
import std.web

pub async fn handle(req: web.StreamIncoming) -> Result[Unit, String] effects { Async, Network } {
  let writer = await web.respond_stream(req, 200, [], web.stream_options())?
  let _ = await io.copy(req.body, writer, 67108864)?
  await Io.close(writer)
}
```

The entry may also take scheme and authority strings and may return Unit.
The host supplies no remote address. The guest can read the incoming body
before, during or after publishing its response head. The request exchange
is valid for this invocation only. Publishing consumes the outparam once.
`Io.close` finishes a response. Returning with an unfinished response, an
error or an explicit abort resets it. Returning without sending a head
produces 500. The original `handle(http.Request) -> http.Response` forms
retain their buffered contract.

`web.event_source`, `event_source_limit` and `next_event` use the incremental
parser from ADR 0383. A complete event can arrive while the connection
remains open. The proxy can use `respond_events` and `send_event`.
The existing `Io` reader and writer operations and generic `std.io` functions
use the same `TcpStream` representation. The compiler specializes them after
resolving the receiver type. The [adapter](../crates/shiki-cli/src/backend/wasip2/stream-io.wat)
dispatches keys with a low byte below 128 to the TCP table. Its reads use
the socket cursor, including any pending UTF-8 prefix. A socket-only command
needs no HTTP imports. Socket closes use the deferred reaper of ADR 0458.
A `Tcp.read` on a body reports `use Io on an HTTP stream`. Use `Io.close`
or `web.abort_stream` to release a body reader early. Wasm GC has no
deterministic last-use finalizer for this handle.

Preview 1 has no HTTP streams. Listeners, including `web.listen_stream*`,
remain unsupported, as do accept and serving loops, socket TLS, IP-pinned
HTTPS and HTTP/3. A proxy uses the host's listener. WIT library exports do
not gain these operations.

## Ownership and deadlines

The [builder](../crates/shiki-cli/src/backend/wasip2.rs) generates 32 rows
of scalar globals for [HTTP bodies](../crates/shiki-cli/src/backend/wasip2/http-streams.wat).
A key contains a nonwrapping 56-bit generation and a low byte in 128–159.
This disjoint range keeps socket aliases out of the table. Each row holds
the key, direction/state, total limit, byte count, idle interval, absolute
deadline, EOF sequence number, pollable, two streams, two bodies, future
and response. At EOF the reader releases all host resources. Its row keeps
returning `Ok(None)` for reads and `web.next_event` until explicitly closed
or reclaimed. Allocation uses a free (zero-key) row first. Only when all
32 rows are occupied does it reclaim the reader that reached EOF earliest.
That reader then reports `stream closed`. If every row is live, allocation
fails with `HTTP stream limit`. An upload changes
generation before exposing its response. A stale alias cannot operate on
the new occupant. The proxy exchange has its own lifetime even if the
request reader closes first.

A nonzero deadline leases the row to one operation. The existing 14 saved
words of [the executor](../compiler/wasm_io.shiki) carry its key and handles
between steps. No pointer into the canonical arena is saved. The row mirrors
ownership for abort and cleanup. Resume and cancellation validate the key
before touching resources. Release drops a pollable before its stream.
Closing the input at EOF finishes the incoming body and releases the trailers
future. Closing a writer drops its output stream before finishing the body.
Abort drops an unfinished body. The incoming response and its future are
released last. The adapter sweeps remaining rows on command exit and handler
return. After a hard trap the host must discard the instance.

[ADR 0458](0458-wasip2-tcp-connect-handles.md) defers TCP output drops
because a socket write can still be running. Wasmtime 51.0.2's HTTP
`BodyWriteStream` is a bounded channel sender. It reserves credit in
`check-write` and enqueues synchronously. Dropping a full sender does not
wait for the receiver. The tests withhold credit during a timed upload
and a proxy response. Deferring HTTP drops until credit returned would
retain a stalled exchange indefinitely. The separate TCP reaper is unchanged.

| Setting | Default | Maximum | Scope |
| --- | ---: | ---: | --- |
| `stream_limit` | 64 MiB | 1 GiB | Per direction |
| `idle_timeout_ms` | 30,000 | 600,000 | Waiting for the next bytes or write credit |
| `timeout_ms` | 10,000 | 600,000 | Response head, after finishing an upload |
| `receive_limit` (alias `max_bytes`) | 65,536 | 524,288 | Individual read or scan |

Policy values start at one. Zero in `StreamOptions.limit` or `idle_ms`
selects the policy setting. A larger value is an error. Reads deliver the
permitted prefix and probe for EOF at the limit. One more byte produces
`HTTP stream exceeds N bytes`. An overflowing write aborts before sending
the chunk. Idle expiry returns `HTTP stream idle timeout`, head expiry
`timeout or cancellation`. The executor polls the earliest applicable
deadline with task timers and socket deadlines. The overdue sentinel wakes
waiters even on nonblocking turns while siblings are runnable.

## Declared length of an upload

`StreamOptions.length` of ADR 0383 also works here (#1128). The adapter sets
`content-length` on the outgoing headers before it hands over the request, and
the host then sends no `transfer-encoding`. It counts the written bytes itself.
A write past the length aborts the request before the chunk is sent. A host may
stop taking the body once the last declared byte is there. The adapter treats
such a body as flushed.

Two texts differ from the interpreter and Native, because the compiler holds
the texts of this target and does not change for this. The outcome is the same.

| Case | Interpreter, Native | WASI 0.2 |
| --- | --- | --- |
| Ended short of the length | `HTTP upload ended after k of n bytes` | `HTTP stream interrupted` |
| Length above the policy's `stream_limit` | `HTTP stream exceeds N bytes` | `expected an HTTP stream limit of 0..N` |

## Memory and verification

One write takes at most 64 KiB. The nonblocking output pump observes the
host's credit and flushes before returning. A body read asks for at most
32 KiB and returns on the first nonempty read. Scans stop at their delimiter.
The GC operation collects only the current read or scan. Neither the
request nor response total is used as an allocation size. Buffered
`Http.request` and `web.fetch` keep the 16 MiB boundary.

The [tests](../crates/shiki-cli/tests/wasip2/https.rs) use the
[loopback TLS host](../crates/shiki-wasip2-https-test-host/src/main.rs)
with 40 resources and 40 component handles. Streaming runs cap guest
linear memory at 8 MiB. A client in each world writes 320 × 65,536 bytes
over chunked HTTP/1.1 and reads a 20 MiB reply. The server verifies the
upload frame by frame and produces 16 KiB frames without a size hint.
The proxy also relays a 20 MiB incoming request to a streamed response
twice on one instance, interleaved with SSE and aborted responses.
The host checks the table is empty after each invocation. The linear
memory cap rules out a contiguous 16 MiB adapter allocation. The bound on
GC payloads follows separately from the per-operation chunk sizes.

## Compiler budget and integration

The single Linux x86-64 release capture of Stage 2 for
`compiler/main.shiki` contains **6,599 Core functions** (the length of
`core.functions` in `core.json`). This is **+6** over #831 (6,593), within
the +5 to +15 budget, and **+15** over v0.13.0 (6,584). There are 401
functions left before the 7,000 warning threshold.
The frozen Stage 0 inventory, Provider ABI v1, Host ABI v2 and Runtime
and Slot ABI v4 are unchanged.

Wave 3 should update `docs/src/target-support.mjs`, both HTTP references
(`reference/http.md`) and `tests/wasm-matrix/baseline/` together. Cover
outgoing HTTP and HTTPS, SSE, the new proxy entry and P1 refusals separately.
Keep the listener and pinned HTTPS exclusions. Pass both streaming policy
keys through the matrix policy generator. This branch does not update
the matrix baselines or required entries.
