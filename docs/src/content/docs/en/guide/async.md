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

## Waiting and cancellation on Core VM and WasmGC

Run either command from the repository root. Both print `Some("A")`, `Some("B")`, then `None`.

```sh
shiki run examples/concurrency.shiki --pipeline core
shiki run examples/concurrency.shiki --target wasm-gc
```

The compiler expands straight-line async functions into at most 32 frames and 128 temporary slots. It supports direct await, join, select, timeout, Channel.new with a literal capacity of 1–1024 and `?`, send, recv and close. Structured calls start children. There is no standalone Task.spawn. An empty channel with a waiting peer transfers directly and marks both frames ready together. Zero capacity remains outside this subset. Cancellation removes pending waits and runs registered defer and errdefer actions in reverse order.

| Proposal | Executable today | Remaining work |
| --- | --- | --- |
| #328 | timeout around join, select or a direct call | Type checking for deeper direct nesting, Mutex.with release and Clock.handle integration |
| #329 | Console and logical sleep/timeout deadlines. Time advances to the next deadline when all tasks wait. | JS and WasmGC host effect handlers and a timer shared with Clock.handle |
| #330 | Saved await continuations and locals | Stream, yield and cursor .next() syntax, types and resumption |
| #445 | FIFO buffering, direct handoff and Task.select loser cancellation | Nonblocking operations, fair selection and subscription state for Watch and Broadcast |

Use the default interpreter (auto) for wall-clock waits. Explicit Core and WasmGC reject unsupported syntax before execution. See [ADR 0289](https://github.com/ks250206/shiki-lang/blob/main/specification/0289-async-await-and-channel-state-machines.md).
