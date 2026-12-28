---
title: HTTP Responses, Servers, and Clients
description: Test routing and middleware as pure functions, and serve HTTP/1.1, HTTP/2, WASI 0.2, and same-port WebSockets with configurable limits, timeouts, and graceful shutdown.
---

## Testing responses without a network

`std.http`'s `Request` and `Response` are plain values. The `app` below returns `200` only for `GET /items`. `http.route` compares the HTTP method and the path before the first `?` for an exact match, while passing the original path (including the query string) to the handler. Middleware passed to `http.wrap` can inspect requests before calling `next`, short-circuit with an early response, or attach shared headers to responses.

[Test without a network in the Playground](../../playground/?example=http)

```shiki title="examples/http.shiki"
import std.http
import std.bytes

fn missing(_req: http.Request) -> http.Response {
  http.json(404, "{\"error\":\"missing\"}").unwrap_or(http.empty(500))
}

fn ok(req: http.Request) -> http.Response {
  http.text(200, req.path).unwrap_or(http.empty(500))
}

fn stamp(req: http.Request, next: fn(http.Request) -> http.Response) -> http.Response {
  http.with_header(next(req), "x-example", "shiki")
}

fn app(req: http.Request) -> http.Response {
  let route = http.route("GET", "/items", ok, missing)
  let handler = http.wrap(route, stamp)
  handler(req)
}

fn main() effects { Console } {
  let reply = app(http.request("GET", "/items?n=2"))
  assert reply.status == 200
  assert http.header_values(reply.headers, "X-Example") == ["shiki"]
  let error = app(http.request("GET", "/absent"))
  println(error.status)
  println(bytes.from_utf8(error.body))
}
```

```text title="Output"
404
Ok("{\"error\":\"missing\"}")
```

`http.json` attaches a JSON `Content-Type` header to a JSON string; serialize and parse typed values with `Json` or `std.serde` (`serde.parse_json`, `val.to_json()`). Repeated headers are stored in `Array[(String, String)]` and looked up case-insensitively with `reply.header("x-example")` or `reply.header_values("X-Example")`. For new code, prefer the builder method style such as `req.with_header(...)` or `reply.with_header(...).with_cors_options(http.cors_options("https://example.com"))?`. Bodies are `Array[Int]` byte arrays, so binary payloads such as images work directly.

Instead of raw status integers, you can also use the `http.StatusCode` enum—covering 62 named standard status variants (`http.StatusOk`, `http.StatusCreated`, `http.StatusNoContent`, `http.StatusNotFound`, `http.StatusInternalServerError`, and more) plus `http.StatusCustom(Int)`. Build responses with `http.StatusOk.text("hello")?`, `http.StatusNotFound.empty()`, or `http.StatusSeeOther.redirect("/notes")?`, and branch on `reply.status_code()?` with `match`.

## Publishing a handler on WASI 0.2

To serve behind a WASI Preview 2 HTTP proxy host (`wasi:http/proxy`, such as Wasmtime 51), export a public `handle` function and omit `main`. Because the host accepts connections, the guest never calls `Http.listen`. You can build directly with the standard CLI.

```shiki title="handler.shiki"
import std.http

pub fn handle(req: http.Request) -> http.Response {
  if req.method == "POST" && req.path == "/echo" {
    return http.Response { status: 201, headers: [("x-mode", "echo")], body: req.body }
  }
  http.empty(404)
}
```

```sh
shiki build handler.shiki --target wasip2 -o handler.wasm
wasmtime serve -S cli=n --addr 127.0.0.1:8080 handler.wasm
```

Running `curl -i --data-binary 'snow' http://127.0.0.1:8080/echo` from another terminal returns status `201`, header `x-mode: echo`, and body `snow`. Because `req.path` includes the query string, `/echo?x=1` returns `404` in this example.

When a WASI 0.2 handler forwards requests to upstream services, declare `pub async fn handle(...) -> Result[http.Response, String] effects { Async, Network }` and embed an outbound policy at build time with `--policy policy.json` (for example, `{"network":["127.0.0.1:9000"]}` or `http` / `https_hosts` grants). Without a policy, all outbound destinations are denied. See [WASI 0.2 HTTP handlers](../../reference/http/#wasi-02-http-handlers) for buffered and streaming proxy details.

## Running a server with the same function

On the standard interpreter (and Native Core executables), use `std.web` with `effects { Async, Network }` and a runtime policy. From the repository root, start the [server](https://github.com/ks250206/shiki-lang/blob/main/examples/web/server.shiki):

```sh
shiki run examples/web/server.shiki --policy examples/web/server.json
```

In a second terminal, run the [client](https://github.com/ks250206/shiki-lang/blob/main/examples/web/client.shiki), which opens a connection with `Http.connect`, sends two requests via `web.send`, and closes it with `Http.disconnect`:

```sh
shiki run examples/web/client.shiki --policy examples/web/client.json
```

```text title="Client output"
200
["shiki"]
/items?n=2
404
{"error":"missing"}
```

- `await web.serve(server, app, 2)` returns after handling 2 requests; pass `0` as the third argument to keep serving indefinitely. Handlers run sequentially, and unsendable responses are replaced with `500` without stopping the listener.
- To perform async work per request manually, loop on `await web.accept(server)`: it returns `Ok(None)` after 1 second of idle wait, or `Ok(Some(item))` so you can inspect `item.request` and reply once within the response timeout via `await web.respond(item, reply)`. On shutdown, `await Http.close(server)` stops accepting new connections and waits up to 2 seconds for in-flight connections.
- To stop cleanly on Ctrl-C or `SIGTERM` after finishing in-flight requests, use `web.serve_until_signal` or `Http.shutdown` (see [Graceful shutdown](#graceful-shutdown) below).
- For one-shot client requests, use `await web.request(address, req)` or `await web.https(name, address, req)`. Received `404` and `500` responses still return `Ok(response)` so you inspect `response.status`; transport and encoding failures return `Err`.
- When you need redirect following, gzip auto-decompression, a cookie jar, or an explicit HTTP proxy, use the [Configurable HTTP client](#configurable-http-client) below.

## Configurable HTTP client

`web.request`, `web.https`, and `web.send` remain low-level single-round-trip APIs. To opt into redirects, gzip decompression, an in-memory cookie jar, or an explicit HTTP proxy, construct a client with `web.client(web.ClientOptions { ... })`—every feature defaults to disabled ([ADR 0384](https://github.com/ks250206/shiki-lang/blob/main/specification/0384-http-client-extensions.md)).

```shiki
import std.bytes
import std.http
import std.web

async fn fetch_example() -> Result[String, String] effects { Async, Clock, Network } {
  let c = web.client(web.ClientOptions {
    max_redirects: 5,
    auto_decompress: true,
    max_response_bytes: 65536,
    use_cookies: true,
    proxy: None,
  })?
  let first = await web.fetch(c, "https://localhost:8443/login", http.post("/").with_text_body("u=a")?)?
  let second = await web.fetch(first.client, "https://localhost:8443/me", http.get("/"))?
  bytes.from_utf8(second.response.body)
}
```

- **Calling forms**: Use `web.fetch(client, url, req)` for URLs, `web.client_request(client, address, req)` for numeric addresses, and `web.client_https(client, name, address, req)` for separate TLS hostname and numeric address. Deterministic `*_at(..., now_ms)` variants avoid `Clock` altogether.
- **Redirects (`max_redirects`: default `0`, cap `20`)**: Follows `301`/`302` (`POST` switches to `GET` and drops the body), `303` (non-`GET`/`HEAD` switches to `GET`), and `307`/`308` (preserves method and body). Every hop is re-checked against policy (`network`, `tls`, `dns`). Unsupported schemes, HTTPS-to-HTTP downgrades, loops, and exceeding `max_redirects` return `Err` (policy-authorized HTTP-to-HTTPS upgrades are allowed). Cross-origin hops automatically strip `Authorization`, `Proxy-Authorization`, `Cookie`, and `Host`.
- **Auto-decompression (`auto_decompress`: default `false`)**: Sends `Accept-Encoding: gzip` and decompresses `Content-Encoding: gzip` (or `x-gzip`) up to `max_response_bytes` (default 64 KiB, cap 512 KiB). The limit applies to the decompressed output, stopping decompression bombs safely.
- **Cookie jar (`use_cookies`: default `false`, `http.CookieJar`)**: Parses `Domain`, `Path`, `Secure`, `Max-Age`, and `Expires` from `Set-Cookie`, returning the updated jar in `FetchResult.client`. Without a public suffix list, `Domain` is accepted only when it matches the issuing host exactly. `http.CookieJar` is a pure value type and can be unit-tested offline.
- **HTTP proxy (`proxy`: default `None`)**: Used only when explicitly configured (such as `Some("http://127.0.0.1:8888")`); `HTTP_PROXY` and `HTTPS_PROXY` environment variables are never read. Both the proxy endpoint and every target hop are validated against `dns` and `network` policies (bare numeric IP targets and `https://` targets are rejected over plaintext proxies).

## Terminating TLS and connecting over HTTP/2

<span id="tls-を終端して-http2-で接続する"></span>

Replace `Http.listen` with `Https.listen("127.0.0.1:8443")` and configure `tls_listen` in your policy. Certificate and PKCS#8 private key paths are DER files resolved relative to the policy file. List any intermediate certificates in `intermediates` from leaf-adjacent outward. Keys are loaded by the host at startup.

```json title="policy.json"
{
  "listen": ["127.0.0.1:8443"],
  "tls_listen": [{
    "address": "127.0.0.1:8443",
    "certificate": "server.der",
    "key": "server.pk8",
    "intermediates": []
  }]
}
```

On the client side, grant [`network` and `tls`](../concurrency/#using-dns-https-and-tcp) with the certificate hostname and numeric address. `Https.connect(name, address)` negotiates HTTP/2 or HTTP/1.1 via ALPN, while `Http2.connect(name, address)` requires HTTP/2. Multiple `web.send` calls can run concurrently over a single HTTP/2 connection.

## Request and response limits

- Supported methods are `GET`, `HEAD`, `POST`, `PUT`, `PATCH`, `DELETE`, and `OPTIONS`. Client paths must begin with `/` and omit URL fragments. `web.request`, `web.https`, and `web.send` do not follow redirects automatically (use `web.client` and `web.fetch` for redirects, gzip, cookies, or proxies).
- Status codes must be `200..=599`; responses with status `204`, `205`, or `304` must have empty bodies. At most 100 UTF-8 headers totaling up to 64 KiB are allowed. Body sizes are governed by `body_limit` (`1` byte to `1` MiB) for server receive/send and client send; when omitted, server receive uses `receive_limit` (64 KiB default) and server send uses 64 KiB. Oversized requests receive `413`; oversized responses turn into `500`. Connection and framing headers such as `Host` and `Content-Length` are managed by the runtime.
- A policy with only `listen` restricts binding and peers to loopback. Add [`http_clients`](../concurrency/#restricting-http-client-sources) with explicit CIDR ranges to accept other hosts. Default server limits are 32 concurrent connections, 16 HTTP/2 streams per connection, 32 concurrent handlers, and a 10-second response timeout—all configurable via policy and `web.ServeOptions` (see [Connection limits, timeouts, client IP, and WebSocket upgrades](#connection-limits-timeouts-client-ip-and-websocket-upgrades)).
- For bodies larger than 1 MiB or Server-Sent Events (SSE), use [HTTP Streaming & Server-Sent Events](../http-streaming/).

The same server builds into a [standalone native executable](../build/) with `shiki build --target native --pipeline core`.

## Reading files inside a handler

`web.serve_async` accepts an `async fn` or an [async closure](#passing-state-to-handlers). The example below reads a file on every request and returns its current contents. Save it as `message.shiki`:

```shiki title="message.shiki"
import std.http
import std.web

async fn message(req: http.Request) -> Result[http.Response, String] effects { Async, FileSystem } {
  if req.method != "GET" || req.path != "/message" {
    return Ok(http.empty(404))
  }
  let body = await Fs.read_text("message.txt")?
  http.text(200, body)
}

async fn serve() -> Result[Unit, String] effects { Async, Network, FileSystem } {
  let server = await Http.listen("127.0.0.1:8080")?
  defer { let closed = await Http.close(server) }
  await web.serve_async(server, message, 1)
}

async fn main() effects { Async, Console, Network, FileSystem } {
  println(await serve())
}
```

`message` returns `Result[http.Response, String]`. The caller of `web.serve_async` must declare all effects used by the handler—here both `Network` and `FileSystem`—and the runtime policy must grant each separately:

```json title="message.json"
{"listen":["127.0.0.1:8080"], "files":{"root":"content","allow":["read"]}}
```

```sh
mkdir -p content
printf 'hello\n' > content/message.txt
shiki run message.shiki --policy message.json
```

Fetching `curl http://127.0.0.1:8080/message` from another terminal prints `hello` and exits after handling 1 request. Pass `0` for `count` to keep serving indefinitely; negative counts are rejected before accepting any request.

If a handler returns `Err`, the server sends an empty `500` response (never leaking internal error text to the client) and keeps serving. Invalid responses (such as a `204` with a non-empty body) are also replaced with `500`. When a positive request `count` is given, `serve_async` returns the first handler `Err` once `count` requests finish; with `count: 0`, it continues serving until closed.

## Handling multiple requests concurrently

`web.serve_async` handles one request at a time, so a slow request delays later ones. `web.serve_concurrent` runs up to `limit` handlers in parallel:

```shiki
import std.http
import std.web

async fn slow(req: http.Request) -> Result[http.Response, String] effects { Async, Clock } {
  if req.path == "/slow" { await Task.sleep(2000)? }
  http.text(200, "done " + req.path)
}

async fn serve() -> Result[Unit, String] effects { Async, Network, Clock } {
  let server = await Http.listen("127.0.0.1:8080")?
  let options = web.ServeOptions { count: 0, limit: 4, .. }
  await web.serve_concurrent(server, slow, options)
}
```

While `/slow` is sleeping, `curl http://127.0.0.1:8080/fast` immediately returns `done /fast`.

- `web.serve_options()` returns the defaults (`count: 0`, `limit: 8`, `max_connections`/`max_h2_streams`/`response_timeout_ms: None`). `limit` must be in `1..=http_max_handlers` (default `32`) and `count >= 0`; out-of-range values return `Err` before accepting requests.
- Workers created by outer `Task.join` or `Task.select` groups count toward the shared worker budget. Lower `limit` if your handler spawns additional nested tasks; exceeding the worker limit causes `serve_concurrent` to return `Err`.
- Calling `Http.close(server)` from another task cancels both the accept loop and in-flight handlers, causing `serve_concurrent` to return `Err("HTTP server closed")`.
- Each idle worker slot immediately picks up the next request. Error handling matches `serve_async` (clients receive `500`, serving continues, and bounded counts report the first error on exit).
- Because handlers execute concurrently, share mutable state through `Mutex`, `Atomic`, `Channel`, or an event store as shown next.

## Passing state to handlers

<span id="ハンドラーに状態を渡す"></span>

Pass configuration or shared counters to a handler by writing it as an [async closure](../concurrency/#async-closures-and-nested-async-functions). The closure copies immutable values at creation time and captures handles to `Atomic`, `Mutex`, or `Channel` so concurrent handlers share the same state.

```shiki
import std.http
import std.web

struct Config {
  greeting: String,
}

async fn serve(config: Config) -> Result[Unit, String] effects { Async, Network } {
  let hits = (await Atomic.new(0))?
  let seen: Mutex[Array[String]] = (await Mutex.new([]))?
  let handler = async fn(req: http.Request) -> Result[http.Response, String] effects { Async } {
    let count = (await Atomic.fetch_add(hits, 1))? + 1
    (await Mutex.with(seen, fn(paths: Array[String]) { (paths.push(req.path), ()) }))?
    http.text(200, config.greeting + " #" + count.to_string())
  }
  let server = (await Http.listen("127.0.0.1:8080"))?
  await web.serve_concurrent(server, handler, web.ServeOptions { count: 0, limit: 4, .. })
}
```

- Captured values must satisfy [`Send`](../../../guide/transfer/). Capturing `Cell` or a synchronous function fails with `SHK-T007`.
- List every effect used inside the handler in `effects { Async, ... }` and on the enclosing `serve` function.
- Because plain values are captured by copy, mutating `config` later does not affect the handler; wrap changing state in `Atomic` or `Mutex`.

## Async routing, typed handlers, and fallible middleware

`http.route_async(req, method, path, handle, fallback)` matches routes like `http.route` and awaits either `handle(req)` or `fallback(req)`. `http.route_params_async(req, method, pattern, handle, fallback)` extracts path parameters into `Array[(String, String)]`. `http.wrap_async(req, before, handle, after)` passes `handle`'s response to `after` when `before` returns `Ok(req)`, or passes the early response directly to `after` when `before` returns `Err(res)`. Use `http.proceed` and `http.unchanged` for no-op `before` / `after` stages.

```shiki
import std.http

struct Config {
  prefix: String,
  token: String,
}

async fn list(req: http.Request) -> Result[http.Response, String] effects { Async, Console } {
  println("list " + req.path)
  http.text(200, "notes")
}

async fn missing(req: http.Request) -> Result[http.Response, String] effects { Async } {
  Ok(http.empty(404))
}

async fn main() -> Result[Unit, String] effects { Async, Console } {
  let config = Config { prefix: "/api", token: "secret" }
  let app = async fn(req: http.Request) -> Result[http.Response, String] effects { Async, Console } {
    await http.route_async(req, "GET", config.prefix + "/notes", list, missing)
  }
  let auth = async fn(req: http.Request) -> Result[http.Request, http.Response] effects { Async } {
    match req.header("authorization") {
      Some(value) if value == "Bearer " + config.token => Ok(req.with_header("x-user", "admin")),
      _ => Err(http.empty(401)),
    }
  }
  let stamp = async fn(req: http.Request, res: http.Response) -> http.Response effects { Async } {
    res.with_header("x-user", req.header("x-user").unwrap_or("none"))
  }
  let signed = fn(path: String) -> http.Request { http.get(path).with_header("authorization", "Bearer secret") }
  for req in [signed("/api/notes?page=2"), signed("/api/other"), http.get("/api/notes")] {
    let res = (await http.wrap_async(req, auth, app, stamp))?
    println((res.status, res.header("x-user")))
  }
  Ok(())
}
```

```text title="Output"
list /api/notes?page=2
(200, Some("admin"))
(404, Some("admin"))
(401, Some("none"))
```

- Unlike synchronous `http.route` (which returns a handler closure), `route_async` takes `req` directly; chain routes by passing the next route as `fallback`, and pass the resulting async function or closure directly to `web.serve_async` or `web.serve_concurrent`.
- `after` runs even when `before` short-circuits with `Err(res)`. If `handle` returns `Err(msg)`, that `Err` propagates directly.
- For flat routers and fallible middleware that propagate errors with `?`, use `http.try_route_async`, `http.try_route_params_async`, and `http.try_wrap_async` with `http.Middleware` (`Continue` / `Respond`), `http.pass`, and `http.keep` (see [Flat Async HTTP Routing & Fallible Middleware](../async/#flat-async-http-routing--fallible-middleware-stdhttp)).
- To register typed JSON handlers backed by `[T: Codec]` (`post_json[T]`, `put_json[T]`, `patch_json[T]`), see [Registering typed JSON handlers](../async/#registering-typed-json-handlers).
- `route_async` and `wrap_async` behave identically across the interpreter, native, WASI, and JavaScript; `route_params_async` (like `route_params`) is unavailable on JavaScript ([ADR 0201](https://github.com/ks250206/shiki-lang/blob/main/specification/0201-async-routes-and-handler-state.md)).

## Path parameters and query strings

`http.route_params("GET", "/items/{id}", handle, fallback)` extracts path variables into `Array[(String, String)]` and passes them as the second argument to `handle`. Non-matching methods or paths invoke `fallback`; invalid percent-encoding returns `400`. You can perform the same matching directly with `http.path_params(pattern, req)?`, which returns `None` when the pattern does not match. `http.route` remains exact-match only.

For `/items/A+B?tag=a+b&tag=c%2Bd`, path parameters decode to `[("id", "A+B")]` and `http.query(req)?` decodes to `[("tag", "a b"), ("tag", "c+d")]`. Splitting happens before UTF-8 decoding so duplicate keys and empty values are preserved. Request targets are limited to 8,192 bytes, with up to 256 path parameters and 256 query pairs.

## Graceful shutdown

`web.serve_until_signal(server, handle, options, grace_ms)` serves requests like `web.serve_concurrent` and stops accepting new connections upon receiving `interrupt` (Ctrl-C / `SIGINT`) or `terminate` (`SIGTERM`), waiting up to `grace_ms` (`0..=600000`) for in-flight requests to finish. It returns `Ok(Some(signal_name))` when drained in time, `Ok(None)` when `options.count` requests finish first, or `Err` if the grace period expires (cancelling remaining handlers) or a handler failed. The server is always closed on exit.

```shiki
import std.http
import std.sys
import std.web

async fn hello(req: http.Request) -> Result[http.Response, String] effects { Async } {
  http.text(200, "hello " + req.path)
}

async fn serve() -> Result[Option[String], String] effects { Async, Clock, Network, Process } {
  let server = await Http.listen("127.0.0.1:8080")?
  await web.serve_until_signal(server, hello, web.serve_options(), 5000)
}

async fn main() effects { Async, Clock, Console, Network, Process } {
  match await serve() {
    Ok(Some(name)) => await Cli.exit(sys.exit_status(name)),
    Ok(None) => println("served all requests"),
    Err(e) => println(e),
  }
}
```

```text title="Output"
permission denied: Http.listen
```

```json title="policy.json"
{"listen": ["127.0.0.1:8080"], "signals": ["interrupt", "terminate"]}
```

- For manual shutdown control, call `await Http.shutdown(server)` to close the listening socket immediately (freeing the port for reuse) while continuing to serve already-accepted requests via `Http.accept` until none remain, then call `await Http.drain(server, ms)` (`0..=10000` ms) to wait for in-flight requests (idle keep-alive connections are not counted) before `Http.close(server)`.
- Without a `signals` grant in the policy, `web.serve_until_signal` returns `Err("permission denied: Signal.listen")` before accepting requests. See also [OS Info, Temp Files & Signals (Japanese)](../../../guide/system/#http-サーバーを段階的に止める).

## Connection limits, timeouts, client IP, and WebSocket upgrades

[ADR 0392](https://github.com/ks250206/shiki-lang/blob/main/specification/0392-http-server-extensions.md) provides the following four extensions on both the reference interpreter and Native Core (`--pipeline core`).

### Client remote address (`remote_addr`)

`web.Incoming` (from `web.accept`) and `web.StreamIncoming` (from `web.accept_stream` / `web.serve_stream`) expose `item.remote_addr: String`, formatted as `"127.0.0.1:54321"` for IPv4 (and canonicalized IPv4-mapped IPv6) or `"[::1]:54321"` for IPv6. When using raw `Http.accept`, call `await web.remote_addr(exchange)?`.

Pure `http.Request` stays unchanged (`{ method, path, headers, body }`), so unit tests constructing `http.Request` directly continue to work without modification.

### Same-port HTTP to WebSocket upgrade

HTTP and HTTPS servers (`Http.listen` / `Https.listen`, `web.listen_stream` / `web.listen_stream_tls`) can serve regular HTTP routes and upgrade `Upgrade: websocket` requests to standard `WebSocket` handles on the same port:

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

- For `web.Incoming`, use `web.upgrade_websocket(item)` or `web.upgrade_websocket_with_headers(item, extra_headers)`.
- For `web.StreamIncoming`, use `web.upgrade_stream_websocket(item)` or `web.upgrade_stream_websocket_with_headers(item, extra_headers)`.
- The host enforces RFC 6455 §4.2.1 strictly (`HTTP/1.1`, `GET`, empty body, `Upgrade: websocket`, `Connection: Upgrade`, `Sec-WebSocket-Version: 13`, and a valid 16-byte base64 `Sec-WebSocket-Key`), sends `101 Switching Protocols` with `Sec-WebSocket-Accept`, and blocks reserved hop-by-hop headers (plus `Sec-WebSocket-Accept`) from user-supplied extra headers.
- HTTP/2 requests return `Err("WebSocket upgrade requires HTTP/1.1")` cleanly without disrupting the HTTP/2 connection. Non-WebSocket `Upgrade` headers (such as `h2c`) remain rejected with `405 Method Not Allowed`.
- Validation errors leave the `HttpExchange` unanswered so handlers can still send a `400` or `426` HTTP response.

### Concurrency limits and response timeout

Configure upper bounds in `policy.json` and per-server settings in `web.ServeOptions` (passed to `web.serve_concurrent`, `web.serve_until_signal`, `web.serve_stream`, `web.serve_stream_until_signal`, `web.configure_server`, `web.listen_with`, or `web.listen_tls_with`):

| Policy key | Default | Allowed range | `web.ServeOptions` field |
| --- | --- | --- | --- |
| `http_max_connections` | `32` | `1..=1024` | `max_connections: Option[Int]` (`None` uses policy value) |
| `http_max_h2_streams` | `16` | `1..=256` | `max_h2_streams: Option[Int]` (`None` uses policy value) |
| `http_max_handlers` | `32` | `1..=256` | `limit: Int` (default `8`, range `1..=http_max_handlers`) |
| `http_response_timeout_ms` | `timeout_ms` (`10000`) | `1..=600000` | `response_timeout_ms: Option[Int]` (`None` uses policy value) |

Zero, negative, or over-cap values are rejected fail-closed rather than silently clamped. `web.listen_with` and `web.listen_tls_with` apply validated limits before starting the accept loop so the very first connection observes them, and `response_timeout_ms` is measured from `accept` / `accept_stream` to `respond` rather than while queued.

> **Migration note (`web.ServeOptions` struct literals)**: In Shiki, struct literals with defaulted fields require a trailing `..` whenever optional fields are omitted. Update existing two-field literals like `web.ServeOptions { count: 0, limit: 4 }` to `web.ServeOptions { count: 0, limit: 4, .. }` (or `web.ServeOptions { limit: 4, ..web.serve_options() }`). Pure `http.Request` is unchanged.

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
