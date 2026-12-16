---
title: Async, Concurrency & Flat HTTP Routing
description: Structured concurrency with async/await, async closures, Task combinators, witnessed generic async functions, and std.http flat routing & fallible middleware.
---

## Structured Async Concurrency (`Task`)

<span id="実行時間と受信量を調整する"></span>

Shiki supports `async fn`, `async fn(...)` closures, async trait/impl methods, witnessed generic async functions (`async fn fetch[T: Codec](...)`), and structured task combinators:

- `Task.join(a, b)` — run tasks concurrently and wait for all
- `Task.zip(a, b)` — run concurrently and return tuple
- `Task.select(a, b)` — race and cancel the losing branch
- `Task.all(items, concurrency, async fn(x) effects { Async } { ... })` — bounded parallel map
- `Task.timeout(ms, task)` — enforce a deadline with cooperative cancellation

## Flat Async HTTP Routing & Fallible Middleware (`std.http`)

Use `http.try_route_async`, `http.try_route_params_async`, and `http.try_wrap_async` with `http.Middleware` (`Continue` / `Respond`) to write flat routers and middleware that propagate errors with `?`:

```shiki
import std.http

async fn health(req: http.Request) -> Result[http.Response, String] effects { Async } {
  http.text(200, "ok")
}

async fn get_item(req: http.Request, params: Array[(String, String)]) -> Result[http.Response, String] effects { Async } {
  http.text(200, "item:" + params[0].1)
}

async fn router(req: http.Request) -> Result[http.Response, String] effects { Async } {
  if let Some(res) = (await http.try_route_async(req, "GET", "/health", health))? {
    return Ok(res)
  }
  if let Some(res) = (await http.try_route_params_async(req, "GET", "/items/{id}", get_item))? {
    return Ok(res)
  }
  Ok(http.empty(404))
}

async fn add_tag(req: http.Request, res: http.Response) -> Result[http.Response, String] effects { Async } {
  Ok(http.with_header(res, "x-app", "shiki"))
}

async fn main() -> Result[Unit, String] effects { Async, Console } {
  let r1 = (await http.try_wrap_async(http.request("GET", "/health?v=1"), http.pass, router, add_tag))?
  let r2 = (await http.try_wrap_async(http.request("GET", "/items/42"), http.pass, router, add_tag))?
  let r3 = (await http.try_wrap_async(http.request("GET", "/missing"), http.pass, router, add_tag))?
  println((r1.status, r2.status, r3.status, http.header(r1.headers, "x-app")))
  Ok(())
}
```

```text title="Output"
(200, 200, 404, Some("shiki"))
```

See [HTTP & Networking Reference](../../reference/http/) and [`std.http` API Reference](../../reference/std/http/).
