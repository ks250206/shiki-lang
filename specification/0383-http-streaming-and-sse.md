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
| `timeout_ms` | 10000 | 1 to 600000 | As before, connecting and the arrival of a response head |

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
* A streaming server answers 504 when a handler neither read its request nor
  answered for `timeout_ms`. A buffered server keeps its deadline for the whole
  exchange.
* `receive_limit` still bounds one `Io.read`, a line and a `read_until`.
* An event of `event_source` is held until it is complete. It has a bound of
  its own, 64 KiB unless `event_source_limit` names another.

## After the headers have left

A status that was sent cannot be taken back. A response that cannot be
completed is therefore **reset, and never finished**: HTTP/1.1 closes the
connection before the last chunk marker, and HTTP/2 sends `RST_STREAM`. The
receiver reads what arrived and then `HTTP stream interrupted`. No 500 and no
error text enters the body.

This happens when

* a handler of `serve_stream` returns `Err` after `respond_stream`,
* the writer is dropped without `Io.close`,
* `abort_stream` is called,
* a write passes the limit, waits longer than the idle timeout, or is
  cancelled by `Task.timeout`, `Task.select` or a closing server.

A handler that fails before it responds is answered with 500, as is one that
returns `Ok` without responding. `Ok` completes a response that is still open.

The same rules hold for a request body. `upload` resets the request when its
source fails. A reset may overtake a request that is still queued, which the
server then never sees.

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

* Invalid UTF-8 is an error instead of U+FFFD, as everywhere in Shiki.
* The bytes of one event are bounded.

A chunk may end anywhere, also between CR and LF or inside a character. The
parser of `Ai.stream` ([ADR 0082](0082-io-udp-glob.md)) stays as it is:
it is a service protocol with a policy of its own.

The client does not reconnect by itself. `last_event_id` and `retry` are there
for a program that does.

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
