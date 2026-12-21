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

## Deadlines, cursors and subscriptions

In `await Task.timeout(200, Task.timeout(20, work()))`, an inner timeout returns `Ok(Err("timeout"))`. If the outer deadline expires first or both expire together, the result is `Err("timeout")`. Each child of `Task.join` or `Task.zip` can have its own timeout.

Inside `Clock.handle`, a successful `Task.sleep(n)` advances deadlines on that clock by up to `n` milliseconds, stopping at the first deadline. A failed sleep leaves the clock unchanged. JavaScript supports handlers for clocks, randomness, file reads, HTTP and database calls.

- `let (item, rest) = it.next()` reads an iterator snapshot. The original iterator remains reusable. A single-pass `Stream[T]` advances with `s.next()`. An `async generator fn` returns an `AsyncStream[T]` that advances with `await s.next()`. Both return `None` at exhaustion.
- `Channel.try_send` and `Channel.try_recv` make one attempt. On an open channel, a full queue gives `Ok(false)` and an empty queue gives `Ok(None)`. Pass the previous index plus one to `Channel.select_from(channels, start)` to rotate among ready inputs.
- `Watch.changed(w, seen)` reports the latest generation and value. Each `Broadcast.subscribe(bus)` creates a cursor. A slow subscriber receives `Lagged(k)` before the next retained item if the ring overwrote `k` unread messages.

## Waiting and cancellation on Core VM and WasmGC

Run either command from the repository root. Both print `Some("A")`, `Some("B")`, then `None`.

```sh
shiki run examples/concurrency.shiki --pipeline core
shiki run examples/concurrency.shiki --target wasm-gc
```

The compiler expands straight-line async functions into at most 32 frames and 128 temporary slots. It supports direct await, join, select, timeout, Channel.new with a literal capacity of 1–1024 and `?`, send, recv and close. Structured calls start children. There is no standalone Task.spawn. An empty channel with a waiting peer transfers directly and marks both frames ready together. Zero capacity remains outside this subset. Cancellation removes pending waits and runs registered defer and errdefer actions in reverse order.

Core VM and WasmGC support nested timeouts in a closed task tree and synchronization with statically known handles and capacities. Their logical clock advances to the next deadline when all tasks wait. Use the regular CLI for dynamic host handlers and resumable streams.

Use the default interpreter (auto) for wall-clock waits. Explicit Core and WasmGC reject unsupported syntax before execution. See [ADR 0289](https://github.com/ks250206/shiki-lang/blob/main/specification/0289-async-await-and-channel-state-machines.md).

## Native through the Core pipeline

`shiki build FILE --target native --pipeline core` compiles `async fn`, generic `async trait` methods and `generator fn` directly into Core IR state machines. The compiler splits each function at every `await` and `yield`. A frame keeps only the values used after the resume point and the values that `defer` or `errdefer` still needs. `Task.join`, `Task.zip`, `Task.select`, `Task.timeout`, `Task.sleep`, `?` failures and cancellation cleanup run in the same order as in the default interpreter. A sequential driver loop advances a logical clock. If every task keeps waiting, the program stops with `SHK-R012`. Host operations such as `Fs.read_text`, `Io.read`, `Clock.now_millis` and `Cli.args`, and `Task.all` with a pure worker, run directly inside a state machine without becoming a resume point.

The compiler rejects these forms with `SHK-B001`: a `defer` or `errdefer` body that awaits, a combinator written directly as an argument of another combinator (bind it with `let` first), async functions with `ensures` or `local` parameters, and a `defer` or `errdefer` that is still registered at a `yield` of a `generator fn` (the interpreter runs it when an unfinished iterator is dropped, a native frame does not). Inside a task-group child whose output is buffered, `print` and `println` are relayed in argument order, but a synchronous function, method or closure that writes to the console is rejected, because its output would skip the buffer. Channels and the multi-threaded scheduler are not supported yet. A child without an `await` runs to completion on its first poll, so `Task.timeout` cannot stop an infinite loop. If the cleanup of a cancelled task traps, the native program stops with that trap, while the interpreter keeps the cancellation and continues. [ADR 0351](https://github.com/ks250206/shiki-lang/blob/main/specification/0351-native-core-coroutines.md) lists the saved values, the bytes per state and the other rejected forms.
