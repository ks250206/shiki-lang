# ADR 0383 — Streamed HTTP bodies and server-sent events

Accepted for [#705](https://github.com/ks250206/shiki-lang/issues/705), 2026-12-24.

`Http.*` and `std.web` held every body as one `Array[Int]`. A body was
therefore bounded by `receive_limit` (512 KiB) or `body_limit` (1 MiB,
[ADR 0069](0069-http-server-concurrency.md)), and nothing arrived before all
of it did. This decision adds bodies that are read and written while they
travel, over HTTP/1.1 and HTTP/2. The buffered API, its limits and its errors
do not change.

## The value of a streamed body is a `TcpStream`

A body is a `TcpStream` handle whose far end is an HTTP message instead of a
socket. That type is already a `Reader` and a `Writer` with the `Network`
effect ([ADR 0082](0082-io-udp-glob.md)), so `Io.read`, `Io.read_line`,
`Io.read_until`, `Io.write`, `Io.flush`, `Io.close` and all of `std.io` work,
and `io.copy` takes a `FileReader` on one side and a response on the other.

A type of its own would have been clearer. The types that implement `Reader`
and `Writer` are listed in the checker of the frozen Stage 0
([ADR 0310](0310-stage2-primary-pipeline-and-frozen-stage0-seed.md)), which this change may not touch. A
new type can replace the handle when the seed is next renewed.

`Io` is the interface. `Tcp.write` and `Tcp.close` are the same operations as
`Io.write` and `Io.close`. The reading forms of `Tcp` answer
`use Io on an HTTP stream`, since an HTTP body has none of the resumable reads
that they promise. Reading a body that is written, or the reverse, is an error
that leaves the stream open.

## Operations

| Function of `std.web` | What it does |
| --- | --- |
| `send_stream`, `request_stream`, `https_stream` | Send a buffered request. Return the status and headers as soon as they are here, and the body as a reader |
| `start_upload`, `finish_upload`, `upload` | Send a request body through a writer, or from any `Reader`. `finish_upload` ends it and waits for the response head |
| `listen_stream`, `listen_stream_tls`, `accept_stream` | A server that hands out a request when its headers are here, with the body as a reader |
| `respond_stream`, `respond_events` | Send the status and headers now. The result is the writer of the body |
| `respond_whole`, `read_request` | The buffered forms for a handler of such a server |
| `serve_stream`, `serve_stream_until_signal` | The loops of ADR 0069 and [ADR 0081](0081-os-system-signals.md) for these handlers |
| `abort_stream` | Reset a body in either direction, also while another task uses it |
| `event_source`, `next_event`, `send_event` | Server-sent events |

`accept_stream` also accepts from a server of `Http.listen`. The request is
complete then and only the response is streamed. `web.accept` on a server of
`listen_stream` is an error, because it would have to buffer without a bound.

`std.web` declares nine private transport functions named `native_stream_*`,
whose bodies return `streaming HTTP is not available on this target`. The
interpreter runs its host operation in place of each. The provider module of
Native Core replaces the calls by `Http.stream_*`, which Stage 2 lowers to the
host entries of the same name. Other targets run the bodies. No builtin name
was added to the frozen checker.

Host ABI v2 grows by nine entries (`shiki_host_v2_http_stream_*` and
`shiki_host_v2_https_stream_listen`). Every structure keeps its layout. A
request answers two handles: the exchange in `handle` and the body in
`number`, which an accepted request did not use. The interpreter and the
provider compile the same `http_stream.rs`, so limits, waits and error texts
are one implementation.

## Limits and time

| Policy key | Default | Range | Applies to |
| --- | --- | --- | --- |
| `stream_limit` | 64 MiB | 1 byte to 1 GiB | The bytes of one streamed body, each direction on its own |
| `idle_timeout_ms` | 30000 | 1 to 600000 | One step of a streamed body: the next bytes arriving, or the peer taking more |
| `timeout_ms` | 10000 | 1 to 600000 | As before, connecting and the arrival of a response head. For an upload the wait for the head begins once the transport took the last chunk |

`StreamOptions { limit, idle_ms }` lowers the two stream values for one body.
Zero stands for the policy's value. A larger one is an error, not a silent
cut. `stream_limit` bounds traffic, not memory: at any time a stream holds one
chunk of at most 64 KiB and what its connection buffers.

* Exactly `limit` bytes are delivered. The read after them reports
  `HTTP stream exceeds N bytes`. So the count does not depend on how the
  network cut the body. A write that would pass the limit fails and aborts the
  message.
* `timeout_ms` does not bound a body. A response of an hour is fine while
  something arrives every `idle_timeout_ms`. A server of events sends
  `http.format_comment` when it has nothing to say.
* The time a program takes between two operations is not idle time. The other
  side's reader bounds it.
* `finish_upload` waits twice, one after the other. The peer has
  `idle_timeout_ms` to take the rest of the body, as for every write. It then
  has `timeout_ms` to send the response head. A slow receiver therefore does
  not use up the time of the response.
* A streaming server answers 504 when a handler neither read its request nor
  answered for `timeout_ms`. A read counts from its start to its end, also while
  it waits for the client and while it hands out bytes that were buffered. So
  only `idle_timeout_ms` bounds a handler that waits for a slow upload, and
  `timeout_ms` starts again when the read returns. A buffered server keeps its
  deadline for the whole exchange.
* The tasks that accept from one server wait independently. Each has the whole
  `timeout_ms`, and an idle one does not hold up or fail another.
* `receive_limit` still bounds one `Io.read`, a line and a `read_until`.
* An event of `event_source` is held until it is complete. It has a bound of
  its own, 64 KiB unless `event_source_limit` names another.

## Which requests can stream a body

`start_upload` and `upload` refuse GET and HEAD with
`HTTP GET cannot stream a request body`, before anything is sent and over both
versions. [RFC 9110](https://www.rfc-editor.org/rfc/rfc9110.html#section-9.3.1)
gives content in these requests no meaning, and an HTTP/1.1 client does not
announce a body of unknown length for them: hyper sends the head without
`Transfer-Encoding` and loses the body. POST, PUT, PATCH, DELETE and OPTIONS
stream alike over both versions. CONNECT and TRACE stay
`unsupported HTTP method`, as for a buffered request. A buffered GET with a
body, whose length is known, works as before.

An upload is half-duplex for the program: `finish_upload` returns the response
and its reader, and nothing returns them earlier. A server may answer while it
still reads, and the transport buffers that answer only up to its flow-control
window (over HTTP/1.1, up to the socket buffers). If both bodies are larger
than these windows, the server stops reading because nobody takes its answer,
both sides wait, and the idle timeout of either ends the exchange with an
error. A program must not rely on large bodies that travel in both directions
at once. It can send the body in several requests, or use a WebSocket.

## An upload of known length

Added for [#1128](https://github.com/ks250206/shiki-lang/issues/1128), v0.14.3.
A server that accepts no chunked body, such as an object store behind a signed
URL, needs `content-length`. `StreamOptions { length: Some(n), .. }` declares it
for `start_upload` and `upload`. A program cannot send the header itself: it
stays a `reserved HTTP header`, as the transport and not the program has to
keep the promise.

| Case | Result |
| --- | --- |
| `length: Some(n)` | HTTP/1.1 sends `content-length: n` and no `transfer-encoding`. HTTP/2 sends the header beside its frames |
| `length: None`, the default | As before, chunks over HTTP/1.1 |
| A write that passes `n` | `HTTP stream exceeds n bytes`. Nothing of that write is sent, and the request is reset |
| `finish_upload` before `n` | `HTTP upload ended after k of n bytes`, and the request is reset. The same for `upload` when its source ends early |
| `Io.close` before `n` | The same error and reset |
| `n` below 0 | `expected an HTTP upload length of 0 or more`, before anything is sent |
| `n` above `limit` or `stream_limit` | `HTTP stream exceeds N bytes` with that limit, before anything is sent |
| `length` for a response, a listener or a buffered request | `StreamOptions.length applies to uploads only` |

A request that is short of its length is never presented as complete: HTTP/1.1
closes the connection, and HTTP/2 resets the stream. The declared size is a
number only. The body still travels in chunks of at most 64 KiB, and `idle_ms`
bounds each step.

A server may answer and close as soon as the last declared byte is there. The
body is complete then, so `finish_upload` does not report a lost connection
for the end that the peer no longer reads.

The nine host entries keep their layout. `limit` never exceeds 1 GiB, so the
length travels beside it in one 64-bit number: the limit in the low half, the
length plus one in the high half, and zero there for none.

`length` is a new field of a public struct. A literal that names `limit` and
`idle_ms` now ends with `..`, as after [ADR 0392](0392-http-server-extensions.md)
added fields. `web.stream_options()` stays as it is.

## After the headers have left

A status that was sent cannot be taken back. A response that cannot be
completed is therefore **reset, and never finished**: HTTP/1.1 closes the
connection before the last chunk marker, and HTTP/2 sends `RST_STREAM`. The
receiver reads what arrived and then `HTTP stream interrupted`. No 500 and no
error text enters the body.

This happens when

* a handler of `serve_stream` returns `Err` after `respond_stream`,
* the writer is dropped without `Io.close`, at once and even if the handler
  still uses the request,
* a handler returns while the writer is still open, wherever it was kept,
* `abort_stream` is called,
* a write passes the limit, waits longer than the idle timeout, or is
  cancelled by `Task.timeout`, `Task.select` or a closing server.

A handler that fails before it responds is answered with 500, as is one that
returns `Ok` without responding.

**Only `Io.close` completes a response.** A handler that returns `Ok` and left
its response unfinished has forgotten to close it, or gave up the writer in a
branch. Completing it would present a partial body as a whole one, so the
serving loop resets it and records `HTTP response was not completed` as that
handler's failure. A response that the handler ended with `abort_stream` is
reset too, but it is no failure, since the program asked for it.

A dropped writer resets its response when the value goes away. The interpreter
keeps a local value until its scope ends, and Native Core drops it after its
last use, so a response that nobody will close may be reset earlier there. The
outcome is the same, and a handler that closes its response later is not
affected, because that close is a use.

An abort ends the response for the server as well. The body of an aborted
response no longer counts for `Http.drain`.

The same rules hold for a request body. `upload` resets the request when its
source fails. A reset may overtake a request that is still queued, which the
server then never sees. It may equally overtake the last bytes of a response,
or over HTTP/2 even its head. The client's request then fails itself.

A peer that stopped reading keeps the transport from noticing an abort. The
connection of HTTP/1.1, or the one stream of HTTP/2, is dropped 200 ms later.

As for a TCP stream, an operation that fails or is cancelled leaves an unknown
position and closes the body. Later operations answer `stream closed`.
`Io.close` on a closed body does nothing.

## Connections and flow control

* A client connection of HTTP/1.1 takes its next request once the response
  body was read to its end. Closing or dropping it earlier closes the
  connection, and the client then fails. Reading an unwanted rest could take
  up to `stream_limit`, and the connection is cheaper to replace.
* HTTP/2 resets only that stream. The connection and its other streams go on.
* A request waits for `timeout_ms` when it is sent on an HTTP/1.1 client whose
  last response is still being read.
* A body keeps its client alive. `Http.disconnect` stops new requests, ends an
  HTTP/1.1 body, and lets the open streams of HTTP/2 finish.
* Nothing reads ahead of the program. The window of an HTTP/2 stream grows
  only when its data is taken, and an HTTP/1.1 socket is not read meanwhile, so
  a slow reader slows its sender. `Io.write` returns when the transport has
  taken the chunk before it, and waits while the peer's window is closed.
* A server that answers without reading the request ends an HTTP/1.1
  connection after the response. The client gets that answer if it arrives
  before the connection is lost, and otherwise `HTTP stream interrupted`.

## Shutdown

A streamed response counts for `Http.drain` until its last byte was handed to
the connection, and its handler until the writer is closed. So
`serve_stream_until_signal` waits for running streams, for up to `grace_ms`,
and then closes the server. `Http.close` leaves open connections 2 seconds, as
before, and resets what is left. A stream of events has no end of its own:
the handler should end it, or the grace period is spent in full.

A streamed response does not hold one of the 64 slots for requests in
progress. It is bounded by 32 connections, 16 streams on each, and the
`limit` of the serving loop.

## Server-sent events

`http.ServerEvent`, `format_event`, `format_comment` and the incremental
`parse_events` are pure and work on every target. They follow the
[HTML standard](https://html.spec.whatwg.org/multipage/server-sent-events.html):
LF, CR and CRLF end a line, one leading BOM and one space after the colon are
dropped, data lines are joined by LF, an `id` with NUL is ignored, `retry`
takes digits only, and an event that the end of the stream cuts off is not an
event. Two points differ:

* Invalid UTF-8 is an error instead of U+FFFD, as everywhere in Shiki. This
  covers every line, also a comment and a field with an unknown name.
* The bytes of one event are bounded.

The bound counts the bytes as they were received: field names, comments,
ignored fields, a BOM and the line endings, up to and including the blank line
that ends the event. An event of exactly the limit is accepted, and one byte
more is `event exceeds N bytes`. A CR ends its line at once, since the LF that
may follow it can be in a later chunk. The LF of a CRLF therefore counts after
its line, and the LF of the ending blank line belongs to the next event. The
count is the same however the text was cut.

`retry` is accepted from 0 to the largest `Int`, with any number of leading
zeros. A value above it is ignored, as is one that is not all digits. It never
wraps.

A chunk may end anywhere, also between CR and LF or inside a character. The
parser of `Ai.stream` ([ADR 0082](0082-io-udp-glob.md)) stays as it is:
it is a service protocol with a policy of its own.

The client does not reconnect by itself. `last_event_id` and `retry` are there
for a program that does. `last_event_id` is the id that was in force at the
event `next_event` returned last. One chunk may hold several events, and the
ids of those that were parsed but not returned yet do not count: a program
that reconnects then would never see them. An `id` in a block without data
sets the cursor once the event after it was returned.

## Targets

| Target | Streamed bodies | SSE text functions |
| --- | --- | --- |
| Interpreter, Native (`--pipeline core`) | HTTP/1.1 and HTTP/2, the same results | yes |
| WASI 0.2 component | no, see below | yes |
| WASI P1, Wasm-GC, JavaScript, browser | no | where `std.http` works |

HTTP/3 is not covered. `Http3.request` stays buffered.

The WASI 0.2 command and handler targets have no `Http.stream_*`. The streams
of `wasi:http` 0.2 (`outgoing-body.write`, `incoming-body.stream` and
`outgoing-body.finish`) fit this design: finishing without trailers completes
a message and dropping the body aborts it, and `blocking-write-and-flush`
gives the same backpressure. That work belongs to
[#649](https://github.com/ks250206/shiki-lang/issues/649), which owns the
host-parity matrix. It should put `wasi:http` behind the same nine functions
and keep the error texts above. Until then the target reports that streaming
is unavailable and never buffers in silence.

## Rejected

* **A larger `body_limit`.** An `Array[Int]` takes 8 bytes for each byte, and
  events could still not arrive early.
* **A callback for each chunk.** Backpressure and early exit would need a
  protocol between caller and callback that `Reader` already is.
* **Draining an unread response to reuse its connection.** See above.
* **An error trailer.** Few clients read trailers, and the body would look
  complete to the others.
