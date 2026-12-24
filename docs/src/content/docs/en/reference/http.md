---
title: HTTP & Networking Reference
description: Pure HTTP helpers (std.http), persistent servers & clients (std.web), TCP/DNS/WebSocket (std.net), and flat async routing.
---

## Module Split

- **[`std.http`](../std/http/) (Pure)**: Request/Response construction, headers, status codes, JSON/HTML/redirect builders, query/cookie/form decoding, in-memory `CookieJar` & RFC 9110 `parse_http_date`, flat async routing (`try_route_async`, `try_route_params_async`, `matches`, `path_only`), and fallible middleware (`Middleware`, `try_wrap_async`, `pass`, `keep`).
- **[`std.web`](../std/web/) (Host Network)**: Persistent HTTP/1.1 & HTTP/2 servers and clients (`web.request`, `web.https`, `web.send`), plus the configurable HTTP client (`web.client`, `web.ClientOptions`, `web.fetch`, `web.client_request`, `web.client_https`) with opt-in redirects, gzip auto-decompression, cookie jar, and explicit HTTP proxy (Interpreter & Native Core `--pipeline core` + `--policy`).
- **[`std.net`](../std/net/) (Host Network)**: Policy-gated DNS resolution, TCP streams, TLS, and WebSocket connections (CLI interpreter + `--policy`).
- **[`std.url`](../std/url/) / [`std.mime`](../std/mime/) / [`std.ip`](../std/ip/) / [`std.cache`](../std/cache/) / [`std.session`](../std/session/)**: Supporting web primitives.

## Flat Async Router Pattern

```shiki
import std.http

async fn ping(req: http.Request) -> Result[http.Response, String] effects { Async } {
  http.text(200, "pong")
}

async fn handle(req: http.Request) -> Result[http.Response, String] effects { Async } {
  if let Some(res) = (await http.try_route_async(req, "GET", "/ping", ping))? {
    return Ok(res)
  }
  Ok(http.empty(404))
}

async fn main() -> Result[Unit, String] effects { Async, Console } {
  let res = (await handle(http.request("GET", "/ping")))?
  println(res.status)
  Ok(())
}
```

```text title="Output"
200
```

## Configurable HTTP Client

`web.request`, `web.https`, and `web.send` remain single-round-trip low-level operations with no automatic redirects, decompression, cookies, or proxy handling. For higher-level client workflows, construct a `web.Client` with `web.ClientOptions` where each capability is independent and disabled by default ([ADR 0384](https://github.com/ks250206/shiki-lang/blob/main/specification/0384-http-client-extensions.md)):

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

| Capability | Option (default) | Behavior & Security Invariants |
| --- | --- | --- |
| Redirects | `max_redirects: Int` (`0`, range `0..=20`) | Follows `301`/`302` (`POST` -> `GET`, drops body), `303` (non-`GET`/`HEAD` -> `GET`, drops body), and `307`/`308` (preserves method and body). Re-checks every hop against `Policy` (`network`/`tls`/`dns`), preserves the URL authority in `Host` for direct HTTP, strips `Authorization`, `Proxy-Authorization`, `Cookie`, and `Host` on cross-origin hops, rejects `https` -> `http` downgrades, and returns `Err` on loops or exceeding `max_redirects`. |
| Auto-decompression | `auto_decompress: Bool` (`false`), `max_response_bytes: Int` (`65536`, range `1..=524288`) | Sends `Accept-Encoding: gzip` when not set by caller and decodes `Content-Encoding: gzip` / `x-gzip`. Enforces `max_response_bytes` on the **decompressed** output so small compressed responses expanding past the cap fail cleanly without OOM. |
| Cookie Jar | `use_cookies: Bool` (`false`), pure `http.CookieJar` | Honors `Domain`, `Path`, `Secure`, `Max-Age`, and `Expires` (and returns updated state in `FetchResult.client`), refreshing the clock per hop on `fetch`/`client_request`/`client_https`. Without a public suffix list, `Domain` is restricted strictly to the issuing host; `__Host-` requires an explicit `Path=/`. Combined outgoing `Cookie` headers are capped at 8,192 bytes. Use `*_at(..., now_ms)` variants for deterministic single-timestamp tests without `Clock`. |
| HTTP Proxy | `proxy: Option[String]` (`None`) | Explicit `http://host:port` only; **never** reads `HTTP_PROXY` / `HTTPS_PROXY` environment variables. Authorizes **both** the proxy endpoint (`network`/`dns`) and every target destination hop (`dns` + `network`, rejecting bare numeric IPs) against `Policy`. Plaintext HTTP proxies reject `https://` targets rather than falling back to cleartext. |

All four capabilities produce identical outputs and errors on both the reference Interpreter and Native Core (`shiki build --target native --pipeline core`).

## WASI 0.2 HTTP handlers

[Build a handler](../../guide/build/#serve-an-http-handler-with-wasmtime) with `--target wasip2`. A public `handle(req: http.Request)` can also take `scheme: String, authority: String` after the request. Missing values become empty strings. Return `http.Response` or `Result[http.Response, String]`. An `Err` produces an empty 500. Header values must be UTF-8. The adapter buffers up to 16 MiB of input, subject to host memory limits. It writes the response byte array to the host stream as fast as the client takes it. An async handler can run several requests at once and limit them with `Task.timeout`. Only the host can limit the time to receive the request body and to send the response body.

For example, run an HTTP upstream on port 9000 and forward the method, path with query and body. This handler deliberately omits the original headers.

```shiki title="relay.shiki"
import std.http

pub async fn handle(req: http.Request) -> Result[http.Response, String] effects { Async, Network } {
  let (status, headers, body) = await Http.request("127.0.0.1:9000", req.method, req.path, [], req.body)?
  Ok(http.Response { status: status, headers: [], body: body })
}
```

```json title="policy.json"
{"network":["127.0.0.1:9000"]}
```

```sh
shiki build relay.shiki --target wasip2 --policy policy.json -o relay.wasm
wasmtime serve -S common --addr 127.0.0.1:8080 relay.wasm
```

Outbound calls require `await` and both `Async` and `Network`. The component checks the destinations embedded by `build --policy` or `run --policy`. Rebuild to change them. Omitting the policy denies all destinations. A denial returns `Err("permission denied: Http.request")` or the corresponding operation name.

- `Http.get(address, path)` returns UTF-8 text. `Http.request(address, method, path, headers, body)` and `Http.post(address, path, headers, body)` return status, header pairs and bytes. These calls use plain HTTP without automatic redirects. The HTTP-only grant `{"http":["api.example.org:80"]}` trusts the host resolver for that exact authority.
- `Tcp.exchange(address, text)` sends up to 64 KiB, closes the write side and reads until EOF. TCP and HTTP accept exact numeric `network` entries including the port. `Dns.resolve(name, port)` also requires a `dns` entry such as `"localhost"` and only returns addresses in `network`.
- `Udp.bind(address)`, `Udp.send_to(socket, peer, bytes)`, `Udp.recv_from(socket)` and `Udp.close(socket)` use a separate grant such as `{"udp":[{"bind":"127.0.0.1:0","peers":["127.0.0.1:9001"]}]}`. Port zero selects a free local port. Only one binding can be active per instance. Datagrams from unlisted peers are discarded.

Socket imports extend the HTTP proxy world. For trusted output using sockets and DNS, enable them with `wasmtime serve -S common,inherit-network,allow-ip-name-lookup`. See [target support](../targets/) for command components.
