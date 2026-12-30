---
title: HTTP Streaming & Server-Sent Events
description: Send and receive large bodies in pieces, and handle server-sent events as they arrive.
---

`web.send` and `web.serve_async` collect a whole body in an `Array[Int]` first. Use streaming to

- send or receive files larger than 1 MiB,
- work on a response before it ends,
- report progress or notifications with server-sent events (SSE).

The same functions work over HTTP/1.1 and HTTP/2, in the interpreter and in programs built with `shiki build --target native --pipeline core`.

## Server

`web.listen_stream` opens a server that hands out a request once its headers are here. The handler takes a `web.StreamIncoming`, reads `item.body` and answers the request itself.

```shiki title="server.shiki"
import std.http
import std.io
import std.web

async fn handle(item: web.StreamIncoming) -> Result[Unit, String] effects { Async, Clock, FileSystem, Network } {
  match item.path {
    "/big.bin" => {
      let source = await Fs.open_reader("public/big.bin")?
      let headers = [("content-type", "application/octet-stream")]
      let out = await web.respond_stream(item, 200, headers, web.stream_options())?
      (await io.copy(source, out, 67108864))?
      await Io.close(out)
    },
    "/size" => {
      let mut size = 0
      while let Some(chunk) = await Io.read(item.body, 65536)? { size += chunk.len() }
      await web.respond_whole(item, http.text(200, size.to_string())?)
    },
    "/ticks" => {
      let out = await web.respond_events(item, web.stream_options())?
      for i in 1..=3 {
        await web.send_event(out, http.ServerEvent { event: "tick", data: i.to_string(), .. })?
        (await Task.sleep(500))?
      }
      await Io.close(out)
    },
    _ => await web.respond_whole(item, http.empty(404)),
  }
}

async fn serve() -> Result[Unit, String] effects { Async, Clock, FileSystem, Network } {
  let server = await web.listen_stream("127.0.0.1:8080", web.stream_options())?
  await web.serve_stream(server, handle, web.serve_options())
}

async fn main() effects { Async, Clock, Console, FileSystem, Network } {
  println(await serve())
}
```

```json title="server.json"
{
  "listen": ["127.0.0.1:8080"],
  "clock": true,
  "files": {"root": ".", "allow": ["read"]},
  "file_limit": 67108864
}
```

- `web.respond_stream` sends the status and headers at once and returns the writer of the body. Write with `Io.write`, `Io.flush` or `io.copy`. Only `Io.close` completes the response.
- `web.respond_whole` sends a complete response, and `web.read_request(item, limit)` receives a complete request.
- `web.serve_stream` runs up to `limit` handlers at a time, like `web.serve_concurrent`. `web.serve_stream_until_signal` also stops on a signal. It waits up to `grace_ms` for the last byte of the responses still being sent.
- `web.listen_stream_tls` listens with TLS and HTTP/2. Its certificate comes from `tls_listen` in the policy.

## Client

`web.send_stream` returns once the status and headers are here. `reply.body` is a `TcpStream`. Read it with `Io.read` or `Io.read_line`, or pass it to any function that takes a `Reader`, such as `io.copy`.

```shiki title="client.shiki"
import std.http
import std.io
import std.web

async fn fetch() -> Result[Unit, String] effects { Async, Console, FileSystem, Network } {
  let client = await Http.connect("127.0.0.1:8080")?

  // The body goes to a file while it arrives.
  let reply = await web.send_stream(client, http.get("/big.bin"), web.stream_options())?
  println((reply.status, reply.header("content-type")))
  let file = await Fs.create_writer("copy.bin")?
  println(await io.copy(reply.body, file, 67108864)?)
  (await Io.close(file))?

  // A file is the body of a request.
  let source = await Fs.open_reader("copy.bin")?
  let sent = await web.upload(client, "POST", "/size", [], source, web.stream_options())?
  println(await Io.read_line(sent.body)?)

  // Each event is printed when it arrives.
  let ticks = await web.send_stream(client, http.get("/ticks"), web.stream_options())?
  let mut events = web.event_source(ticks.body)
  while let Some((event, rest)) = await web.next_event(events)? {
    println(event.event + " " + event.data)
    events = rest
  }
  Ok(())
}

async fn main() effects { Async, Console, FileSystem, Network } {
  println(await fetch())
}
```

```json title="client.json"
{
  "network": ["127.0.0.1:8080"],
  "files": {"root": ".", "allow": ["read", "create"]},
  "file_limit": 67108864
}
```

Put a file of 5,000,000 bytes at `public/big.bin` and run the two programs in separate terminals.

```sh
shiki run server.shiki --policy server.json
shiki run client.shiki --policy client.json
```

```text title="Client output"
(200, Some("application/octet-stream"))
5000000
Some("5000000")
tick 1
tick 2
tick 3
Ok(())
```

The `tick` lines appear one by one, half a second apart. `curl -N http://127.0.0.1:8080/ticks` shows the same events.

- `web.upload` sends what a `Reader` holds as the body of a request. To write the body yourself, get its writer from `web.start_upload`. `web.finish_upload` ends the body and waits for the response. GET and HEAD cannot stream a body and are an `Err` before anything is sent.
- When the size is known, declare it with `length` ([below](#declare-the-size-of-an-upload)). Some servers accept nothing else.
- After `web.start_upload`, the response can only be read once `web.finish_upload` has returned. Do not rely on large bodies in both directions at once: if the server sends a large response while it still reads the request, the flow-control windows of both sides fill up, both wait, and the exchange fails after `idle_timeout_ms`.
- For a single request, use `web.request_stream(address, req, options)` or `web.https_stream(name, address, req, options)`.
- An HTTP/1.1 connection takes its next request once the body was read to its end. Closing or dropping the body earlier closes the connection. HTTP/2 ends only that stream.

## Declare the size of an upload

HTTP/1.1 sends an upload in chunks, without a total size. An object store behind a signed URL often refuses that and wants `content-length`. Pass the size as `length`.

```shiki title="put.shiki"
import std.web

async fn put(client: HttpClient, path: String, file: String) -> Result[Int, String] effects { Async, FileSystem, Network } {
  let source = await Fs.open_reader(file)?
  let size = (await Fs.metadata(file)?).size
  let options = web.StreamOptions { length: Some(size), .. }
  let sent = await web.upload(client, "PUT", path, [], source, options)?
  await web.abort_stream(sent.body)?
  Ok(sent.status)
}
```

- HTTP/1.1 then sends `content-length` and no `transfer-encoding`. The body is still read and sent piece by piece.
- A write past the size returns `Err("HTTP stream exceeds N bytes")` and sends nothing of that piece. Ending the body early returns `Err("HTTP upload ended after K of N bytes")`. Both reset the request, so the server never takes it for complete.
- A negative size, and one above `limit` or `stream_limit`, is an `Err` before anything is sent.
- `length` applies to `web.start_upload` and `web.upload`. Elsewhere it is an `Err`. A `content-length` header of your own stays refused.

WASI 0.2 supports it too. It reports a body that ended early as `HTTP stream interrupted`.

## Server-sent events

`web.respond_events` starts a `text/event-stream` response and `web.send_event` sends one `http.ServerEvent`. On the other side `web.next_event` returns each event without waiting for the end of the response.

- An `http.ServerEvent` has the fields `event`, `data`, `id` and `retry`. An event sent without a name arrives as `"message"`.
- While there is nothing to send, write the result of `http.format_comment("wait")?` with `Io.write` now and then. Receivers skip comments, and the data keeps the stream inside its idle timeout.
- The client does not reconnect by itself. Send the request again with `events.last_event_id()` in a `last-event-id` header. It is the id as of the event that `web.next_event` returned last. Events that have arrived but were not returned yet do not count.
- An event may have up to 64 KiB, counted as received, with comments and line endings. `web.event_source_limit(body, limit)` sets another bound.

`http.format_event` and `http.parse_events` convert the text without a connection. `parse_events` takes data that was cut inside a line or a character.

```shiki
import std.bytes
import std.http

fn main() -> Result[Unit, String] effects { Console } {
  let text = http.format_event(http.ServerEvent { event: "note", data: "snow\nmoon", .. })?
  let data = bytes.utf8(text)?
  let (parser, first) = http.parse_events(http.event_parser(1000), data.slice(0, 20).unwrap_or([]))?
  println(first.len())
  let (_, rest) = http.parse_events(parser, data.slice(20, data.len()).unwrap_or([]))?
  println((rest[0].event, rest[0].data))
  Ok(())
}
```

```text title="Output"
0
("note", "snow\nmoon")
```

## Limits and timeouts

| Policy key | Default | Maximum | Bounds |
| --- | --- | --- | --- |
| `stream_limit` | 64 MiB | 1 GiB | The total size of one body, separately for each direction |
| `idle_timeout_ms` | 30000 | 600000 | The wait for the next bytes, or for the peer to take more |
| `timeout_ms` | 10000 | 600000 | Connecting, and the wait for the headers of a response. After an upload it starts when the body was sent |

`web.StreamOptions { limit: 1048576, idle_ms: 5000, .. }` lowers the bounds of one body. `0` stands for the policy's value, and a larger value is an `Err`.

The time for a whole body is not limited: a long response is fine while something arrives within every `idle_timeout_ms`. A slow reader makes the sender's `Io.write` wait. Nothing is read ahead into memory.

A server answers 504 when a handler neither reads the request body nor starts its response for `timeout_ms`. Time spent waiting for the body to arrive does not count.

## Failures in the middle

Once the status and headers have left, a response cannot become a 500. It is cut off when the handler returns `Err`, when its writer is dropped or the handler returns `Ok` without `Io.close`, or when it passes a limit or timeout. HTTP/1.1 closes the connection and HTTP/2 sends `RST_STREAM`. The receiver reads what arrived and then gets `Err("HTTP stream interrupted")`, so it never takes a partial body for a complete one.

| Error | Meaning |
| --- | --- |
| `HTTP stream interrupted` | The peer gave up the body, or the connection was lost |
| `HTTP stream idle timeout` | Nothing moved for `idle_timeout_ms` |
| `HTTP stream exceeds N bytes` | The body is larger than its limit |
| `stream closed` | The body was closed or has failed before |
| `HTTP response was not completed` | A handler returned `Ok` without `Io.close`. `web.serve_stream` records it as a failure |

A handler that returns `Err` before it responds is answered with an empty 500. Cancelling a read or write, for example with `Task.timeout`, closes the body. `web.abort_stream(body)` cuts off a body at once.

HTTP/3 does not support streaming. On WASI 0.2, clients and the HTTP handler can stream, but a program cannot listen by itself. [ADR 0383](https://github.com/ks250206/shiki-lang/blob/main/specification/0383-http-streaming-and-sse.md) explains the design.
