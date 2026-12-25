# ADR 0392 — HTTP Server Extensions: Same-Port WebSocket Upgrade, Remote Address, Configurable Limits, and Response Timeout

Accepted for [#763](https://github.com/ks250206/shiki-lang/issues/763), 2026-12-25.

Builds on [ADR 0069](0069-http-server-concurrency.md), [ADR 0081](0081-os-system-signals.md),
and [ADR 0383](0383-http-streaming-and-sse.md).

## Context

Prior to this decision, `std.web` HTTP/HTTPS servers (`Http.listen`, `Https.listen`,
`web.listen_stream`, `web.listen_stream_tls`) had four practical limitations:

1. **No same-port WebSocket upgrade**: `dispatch` unconditionally rejected any
   request carrying an `Upgrade` header with `405 Method Not Allowed`, forcing
   applications to run `WebSocket.accept` on a separate port (one connection per
   accept) instead of coexisting with HTTP routes on a single port.
2. **No client peer address**: handlers had no way to inspect the connecting
   client's IP address and port (for logging, allowlists, or rate limiting)
   without altering the pure `http.Request` value type.
3. **Hardcoded concurrency ceilings**: `max_connections` (32), HTTP/2
   `max_concurrent_streams` (16), and `ServeOptions.limit` / handler concurrency
   (32) were fixed constants that could neither be lowered for strict resource
   isolation nor raised for higher-throughput servers.
4. **Fixed response timeout**: the `accept` → `respond` deadline was tied
   directly to the general `timeout_ms` policy key (default 10 seconds) with no
   per-server or HTTP-specific override.

## Decision

### 1. Frozen Stage 0 & Host ABI v2 Compatibility

Following [ADR 0383](0383-http-streaming-and-sse.md), no builtin names are added
to the frozen Stage 0 checker (`specification/stage0-seed.json`), and all Host
ABI v2 additions are strictly additive with zero struct layout changes:

- `std.web` declares five private transport functions whose fallback bodies
  return `Err("HTTP server extensions are not available on this target")` on
  targets without a server host:
  - `native_remote_addr(exchange: HttpExchange) -> Result[String, String]`
  - `native_server_configure(server: HttpServer, limit: Int, max_connections: Int, max_h2_streams: Int, response_timeout_ms: Int) -> Result[Unit, String]`
  - `native_listen_with(address: String, limit: Int, max_connections: Int, max_h2_streams: Int, response_timeout_ms: Int) -> Result[HttpServer, String]`
  - `native_listen_tls_with(address: String, limit: Int, max_connections: Int, max_h2_streams: Int, response_timeout_ms: Int) -> Result[HttpServer, String]`
  - `native_upgrade_websocket(exchange: HttpExchange, headers: Array[(String, String)]) -> Result[WebSocket, String]`
- The reference interpreter (`crates/shiki-interpreter`) intercepts these names
  and dispatches them to `Http.remote_addr`, `Http.configure_server`,
  `Http.listen_with`, `Https.listen_with`, and `Http.upgrade_websocket`.
- Native Core (`--pipeline core`) rewrites the calls in `std.web` to those five
  operations, lowers them via `compiler/` and `native_codegen/net.rs`, and binds
  them to five strictly additive Host ABI v2 entry points:
  - `shiki_host_v2_http_remote_addr`
  - `shiki_host_v2_http_configure_server`
  - `shiki_host_v2_http_listen_with`
  - `shiki_host_v2_https_listen_with`
  - `shiki_host_v2_http_upgrade_websocket`
- Both runtimes compile the shared `http_stream.rs` validation and `ServerLimits`
  implementation so bounds, error messages, and RFC 6455 checks match verbatim.

### 2. Same-Port HTTP/1.1 → WebSocket Upgrade

- `dispatch` permits incoming requests whose `Upgrade` header contains the token
  `websocket` (ASCII case-insensitive, comma-separated per RFC 9110 §7.8) to
  reach the application handler. Requests with any other `Upgrade` value (e.g.,
  `Upgrade: h2c`) continue to be rejected with `405 Method Not Allowed`.
- HTTP/1.1 server connections enable Hyper upgrades (`.with_upgrades()`) and
  capture `hyper::upgrade::on(&mut request)` when `Upgrade: websocket` is
  present on an HTTP/1.1 request.
- `std.web` exposes:
  - `web.is_websocket_upgrade(req: http.Request) -> Bool`, plus
    `Incoming::is_websocket_upgrade` and `StreamIncoming::is_websocket_upgrade`
  - `web.upgrade_websocket(item: Incoming) -> Result[WebSocket, String]`
  - `web.upgrade_websocket_with_headers(item: Incoming, headers: Array[(String, String)]) -> Result[WebSocket, String]`
  - `web.upgrade_stream_websocket(item: StreamIncoming) -> Result[WebSocket, String]`
  - `web.upgrade_stream_websocket_with_headers(item: StreamIncoming, headers: Array[(String, String)]) -> Result[WebSocket, String]`
- **Strict RFC 6455 §4.2.1 validation**: `Http.upgrade_websocket` verifies:
  1. HTTP version is `HTTP/1.1` (HTTP/2 requests fail cleanly with
     `"WebSocket upgrade requires HTTP/1.1"` without disrupting the HTTP/2
     connection).
  2. Method is `GET` and the request carries no body.
  3. `Upgrade` contains `websocket` and `Connection` contains `upgrade`.
  4. `Sec-WebSocket-Version` has a single value equal to `13`.
  5. `Sec-WebSocket-Key` has a single value that is canonical RFC 4648 base64
     encoding of exactly 16 bytes (24 ASCII bytes ending in `==` with zeroed
     trailing pad bits).
  6. Any caller-supplied extra response headers pass the existing hop-by-hop
     reserved header blocklist (`host`, `content-length`, `transfer-encoding`,
     `connection`, `proxy-connection`, `upgrade`, `keep-alive`, `te`, `trailer`,
     `expect`) plus `sec-websocket-accept`.
- On any validation failure, the `HttpExchange` remains unanswered so the
  handler can return a normal HTTP error response (such as `400` or `426`).
- On success, the host acquires a WebSocket connection slot (quota
  `max(32, http_max_connections)`), sends `101 Switching Protocols` with
  `Upgrade: websocket`, `Connection: Upgrade`, and `Sec-WebSocket-Accept`
  derived via SHA-1 + Base64 (RFC 6455 §4.2.2), awaits Hyper's `OnUpgrade`,
  wraps the upgraded I/O with `WebSocketStream::from_raw_socket(..., Role::Server, ...)`,
  and returns a standard `WebSocket` handle usable with all existing `WebSocket.*`
  APIs (`send`, `send_text`, `send_binary`, `recv`, `recv_text`, `recv_binary`,
  `messages`, `next`, `close`).
- Policy enforcement inherits the listener's `listen`, `http_clients`, and
  `tls_listen` grants, the WebSocket slot quota, and `receive_limit` on frame
  and message sizes.

### 3. Client Remote Address (`remote_addr`)

- Pure `http.Request` (`{ method, path, headers, body }`) is **unchanged**, so
  all unit tests and pure routers constructing `http.Request` directly remain
  100% compatible.
- Every accepted connection records its canonicalized peer `SocketAddr`
  (`IPv4:port`, IPv4-mapped IPv6 canonicalized to `IPv4:port`, and
  `[IPv6]:port`, matching `Udp.recv_from` / `Tcp.local_address`).
- `web.Incoming` and `web.StreamIncoming` gain `pub remote_addr: String = ""`,
  populated by `web.accept` and `web.accept_stream`.
- `web.remote_addr(exchange: HttpExchange) -> Result[String, String]` is also
  exposed for callers working directly with `Http.accept`.

### 4. Configurable Connection, Stream, Handler Limits & Response Timeout

#### Policy Upper Bounds (`policy.json`)

| Policy key | Default | Allowed range (fail-closed) | Purpose |
| --- | --- | --- | --- |
| `http_max_connections` | `32` | `1..=1024` | Max concurrent TCP connections per HTTP/HTTPS server |
| `http_max_h2_streams` | `16` | `1..=256` | Max concurrent HTTP/2 streams per connection |
| `http_max_handlers` | `32` | `1..=256` | Max concurrent handler tasks per serving loop |
| `http_response_timeout_ms` | `timeout_ms` (default `10000`) | `1..=600000` (optional) | Max `accept` → `respond` deadline in milliseconds |

Zero, negative, non-integer, or out-of-range values fail policy loading
fail-closed in both the interpreter and native host policy parsers.

#### Per-Server Configuration (`web.ServeOptions`)

`web.ServeOptions` gains three optional fields defaulting to `None`:

```shiki
pub struct ServeOptions {
  pub count: Int = 0,
  pub limit: Int = 8,
  pub max_connections: Option[Int] = None,
  pub max_h2_streams: Option[Int] = None,
  pub response_timeout_ms: Option[Int] = None,
}
```

- `None` preserves the policy default (`32`, `16`, and `http_response_timeout_ms`
  or `timeout_ms` = 10s).
- `Some(0)`, negative values, `limit < 1`, or any value exceeding the policy cap
  is rejected fail-closed with a diagnostic error (no silent clamping).
- `web.serve_concurrent`, `web.serve_until_signal`, `web.serve_stream`, and
  `web.serve_stream_until_signal` apply `options` to `server` via
  `web.configure_server(server, options)` before serving.
- `web.listen_with(address, options)` and `web.listen_tls_with(address, options)`
  validate options and install `ServerLimits` **before** binding the socket and
  spawning the accept loop, so the very first TCP / TLS / HTTP/2 connection
  observes the configured limits with no startup race. `web.configure_server`
  remains available for servers created via `Http.listen` / `Https.listen`.
- **Migration note (`ServeOptions` struct literals)**: Shiki struct literals
  with defaulted fields require a trailing `..` whenever optional fields are
  omitted. Existing two-field literals such as
  `web.ServeOptions { count: 0, limit: 4 }` must add `..`
  (`web.ServeOptions { count: 0, limit: 4, .. }` or
  `web.ServeOptions { limit: 4, ..web.serve_options() }`). Pure `http.Request`
  is unchanged and requires no migration.
- In-flight request slot capacity (`max(64, max(conns, handlers, h2_streams) * 2)`)
  and pending accept queue capacity (`max(32, max(conns, handlers))`) scale with
  configured server limits while keeping exact historical defaults (`64` / `32`)
  when unspecified.
- When `http_max_handlers > 32`, `Http.while_open` and `Http.worker_limit`
  extend the server's structured worker budget up to `http_max_handlers` (with
  power-of-two binary tree headroom inside `Http.while_open`), and `lanes` /
  `stream_lanes` bound concurrency once up front and split `half = n / 2` /
  `n - half` so non-power-of-two counts (such as 37 or 40) spawn every lane
  without truncation. When unspecified, the default budget remains `32`.
- Request header and buffered body reads remain bounded by `timeout_ms`. The
  `response_timeout_ms` timer starts **after** `web.accept` / `web.accept_stream`
  dequeues the exchange (signaled via a per-request acceptance channel), so
  queue dwell time is not charged against `accept` → `respond`, while handler
  delays past `response_timeout_ms` after acceptance return `504 Gateway Timeout`
  and close the exchange.

## Targets

| Target | Same-port WS upgrade | `remote_addr` | Configurable limits & timeout |
| --- | --- | --- | --- |
| Interpreter | HTTP/1.1 & HTTPS (ALPN `http/1.1`); HTTP/2 rejected cleanly | yes | yes |
| Native Core (`--pipeline core`) | HTTP/1.1 & HTTPS (ALPN `http/1.1`); HTTP/2 rejected cleanly | yes | yes |
| WASI 0.2 / WASI P1 / Wasm-GC / JS | `is_websocket_upgrade` pure helper available; host ops return unavailable error | no | no |
