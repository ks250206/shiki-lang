---
title: HTTP Responses, Servers, and Clients
description: Test routing and middleware as pure functions, and serve HTTP/1.1, HTTP/2, and same-port WebSockets with configurable limits and timeouts.
---

## Testing Handlers Without a Network

`std.http`'s `Request` and `Response` are plain values. Pure handlers, routers
(`http.route`, `http.route_params`, `http.wrap`), and async routers
(`http.route_async`, `http.try_route_async`, `http.wrap_async`,
`http.try_wrap_async`) can be unit-tested without opening any socket.

```shiki title="examples/http.shiki"
import std.http
import std.bytes

fn ok(req: http.Request) -> http.Response {
  http.text(200, req.path).unwrap_or(http.empty(500))
}

fn missing(_req: http.Request) -> http.Response {
  http.empty(404)
}

fn main() effects { Console } {
  let app = http.route("GET", "/items", ok, missing)
  let reply = app(http.request("GET", "/items?n=2"))
  assert reply.status == 200
  println(bytes.from_utf8(reply.body))
}
```

## Running HTTP & HTTPS Servers

Use `Http.listen` or `Https.listen` together with `std.web` (`web.serve`,
`web.serve_async`, `web.serve_concurrent`, `web.serve_until_signal`,
`web.serve_stream`, `web.accept`, `web.respond`). Both the reference
interpreter and standalone Native Core binaries (`shiki build --target native --pipeline core`)
share the same server behavior and policy enforcement.

```shiki
import std.http
import std.web

async fn handler(req: http.Request) -> Result[http.Response, String] effects { Async } {
  http.text(200, "hello " + req.path)
}

async fn serve() -> Result[Unit, String] effects { Async, Network } {
  let server = (await Http.listen("127.0.0.1:8080"))?
  defer { let _ = await Http.close(server) }
  await web.serve_concurrent(server, handler, web.ServeOptions { count: 0, limit: 8, .. })
}
```

```json title="policy.json"
{"listen": ["127.0.0.1:8080"]}
```

- Listeners with only `listen` are restricted to loopback addresses and loopback
  peers. Add `http_clients` with explicit CIDR ranges to accept non-loopback
  clients, and `tls_listen` for TLS termination and HTTP/2 ALPN.
- For bodies larger than 1 MiB or Server-Sent Events (SSE), see
  [HTTP Streaming & Server-Sent Events](../http-streaming/).

## Client Remote Address (`remote_addr`)

`web.Incoming` (from `web.accept`) and `web.StreamIncoming` (from
`web.accept_stream` / `web.serve_stream`) expose `item.remote_addr: String`,
formatted as `"ip:port"` for IPv4 (and canonicalized IPv4-mapped IPv6) or
`"[ipv6]:port"` for IPv6. When using raw `Http.accept`, call
`await web.remote_addr(exchange)?`.

Pure `http.Request` stays unchanged (`{ method, path, headers, body }`) so unit
tests constructing `http.Request` directly continue to work without modification.

## Same-Port HTTP → WebSocket Upgrade

HTTP and HTTPS servers can inspect incoming `Upgrade: websocket` requests per
route and upgrade them to standard `WebSocket` handles on the same port as
normal HTTP routes ([ADR 0392](https://github.com/ks250206/shiki-lang/blob/main/specification/0392-http-server-extensions.md)):

```shiki
import std.http
import std.web

async fn handle(item: web.StreamIncoming) -> Result[Unit, String] effects { Async, Network } {
  if item.path == "/ws" && item.is_websocket_upgrade() {
    let ws = (await web.upgrade_stream_websocket(item))?
    while let Some(msg) = (await WebSocket.recv_text(ws))? {
      (await WebSocket.send_text(ws, "echo:" + msg))?
    }
    return await WebSocket.close(ws)
  }
  await web.respond_whole(item, http.text(200, "peer=" + item.remote_addr)?)
}
```

- For `web.Incoming`, use `web.upgrade_websocket(item)` or
  `web.upgrade_websocket_with_headers(item, extra_headers)`.
- For `web.StreamIncoming`, use `web.upgrade_stream_websocket(item)` or
  `web.upgrade_stream_websocket_with_headers(item, extra_headers)`.
- The host enforces RFC 6455 §4.2.1 strictly (`HTTP/1.1`, `GET`, empty body,
  `Upgrade: websocket`, `Connection: Upgrade`, `Sec-WebSocket-Version: 13`, and
  a valid 16-byte base64 `Sec-WebSocket-Key`), sends `101 Switching Protocols`
  with `Sec-WebSocket-Accept`, and blocks reserved hop-by-hop headers (plus
  `Sec-WebSocket-Accept`) from user-supplied extra headers.
- HTTP/2 requests return `Err("WebSocket upgrade requires HTTP/1.1")` cleanly
  without disrupting the HTTP/2 connection. Non-WebSocket `Upgrade` headers
  (such as `h2c`) remain rejected with `405 Method Not Allowed`.
- Validation errors leave the `HttpExchange` unanswered so handlers can still
  send a `400` or `426` HTTP response.

## Configurable Concurrency Limits & Response Timeout

Configure upper bounds in `policy.json` and per-server settings in
`web.ServeOptions` (passed to `web.serve_concurrent`, `web.serve_until_signal`,
`web.serve_stream`, `web.serve_stream_until_signal`, `web.configure_server`,
`web.listen_with`, or `web.listen_tls_with`):

| Policy key | Default | Allowed range | `web.ServeOptions` field |
| --- | --- | --- | --- |
| `http_max_connections` | `32` | `1..=1024` | `max_connections: Option[Int]` (`None` uses policy value) |
| `http_max_h2_streams` | `16` | `1..=256` | `max_h2_streams: Option[Int]` (`None` uses policy value) |
| `http_max_handlers` | `32` | `1..=256` | `limit: Int` (default `8`, range `1..=http_max_handlers`) |
| `http_response_timeout_ms` | `timeout_ms` (`10000`) | `1..=600000` | `response_timeout_ms: Option[Int]` (`None` uses policy value) |

Zero, negative, or over-cap values are rejected fail-closed rather than
silently clamped. `web.listen_with` and `web.listen_tls_with` apply the
validated limits before starting the accept loop so the very first connection
observes them, and `response_timeout_ms` is measured from `accept` /
`accept_stream` to `respond` rather than while queued.

> **Migration note (`web.ServeOptions` struct literals)**: In Shiki, struct
> literals with defaulted fields require a trailing `..` whenever optional
> fields are omitted. Update existing two-field literals like
> `web.ServeOptions { count: 0, limit: 4 }` to
> `web.ServeOptions { count: 0, limit: 4, .. }` (or
> `web.ServeOptions { limit: 4, ..web.serve_options() }`). Pure `http.Request`
> is completely unchanged.

```shiki
import std.web

async fn open() -> Result[HttpServer, String] effects { Async, Network } {
  let options = web.ServeOptions {
    count: 0,
    limit: 16,
    max_connections: Some(64),
    max_h2_streams: Some(32),
    response_timeout_ms: Some(30000),
  }
  await web.listen_with("127.0.0.1:8080", options)
}
```

```json title="policy.json"
{
  "listen": ["127.0.0.1:8080"],
  "http_max_connections": 64,
  "http_max_h2_streams": 32,
  "http_max_handlers": 64,
  "http_response_timeout_ms": 30000
}
```

See also: [HTTP & Networking Reference](../../reference/http/) · [WebSocket Guide](../websocket/)
