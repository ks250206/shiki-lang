---
title: HTTP & Networking Reference
description: Pure HTTP helpers (std.http), persistent servers & clients (std.web), TCP/DNS/WebSocket (std.net), and flat async routing.
---

## Module Split

- **[`std.http`](../std/http/) (Pure)**: Request/Response construction, headers, status codes, JSON/HTML/redirect builders, query/cookie/form decoding, flat async routing (`try_route_async`, `try_route_params_async`, `matches`, `path_only`), and fallible middleware (`Middleware`, `try_wrap_async`, `pass`, `keep`).
- **[`std.web`](../std/web/) (Host Network)**: Persistent HTTP/1.1 & HTTP/2 servers and clients (CLI interpreter + `--policy`).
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
