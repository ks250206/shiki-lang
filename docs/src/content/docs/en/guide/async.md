---
title: Async, Concurrency & Flat HTTP Routing
description: Structured concurrency with async/await, async closures, Task combinators, witnessed generic async functions, and std.http flat routing & fallible middleware.
---

## Structured Async Concurrency (`Task`)

<span id="実行時間と受信量を調整する"></span>

Shiki supports `async fn`, `async fn(...)` closures, async trait/impl methods, witnessed generic async functions (`async fn fetch[T: Codec](...)`), and structured task combinators:

- `Task.join(a, b)` — run tasks concurrently and wait for all
- `Task.zip(a, b)` — run concurrently and return tuple
- `Task.select(a, b)` — race and cancel the losing branch. Branches start in argument order, so of several that finish without waiting the first one wins
- `Task.all(items, concurrency, async fn(x) effects { Async } { ... })` — bounded parallel map
- `Task.timeout(ms, task)` — enforce a deadline with cooperative cancellation

## Chaining with Postfix `.await`

<span id="後置の-await-でつなぐ"></span>

You can also write `await` after an expression. `e.await` awaits the chain of calls, members, indexing and `?` before it, so an async call that follows `?` needs no parentheses:

```shiki stage2
struct Wallet { n: Int }

impl Wallet {
  async fn go(self: Self) -> Result[Int, String] effects { Async } { Ok(self.n) }
}

fn make(n: Int) -> Result[Wallet, String] { Ok(Wallet { n }) }

async fn fetch(n: Int) -> Result[Wallet, String] effects { Async } { Ok(Wallet { n }) }

async fn main() -> Result[Unit, String] effects { Async, Console } {
  println(make(1)?.go().await?)
  println(fetch(2).await?.go().await?)
  let n = fetch(3)
    .await?
    .go()
    .await?
  println(-n)
  Ok(())
}
```

```text title="Output"
1
2
-3
```

- `.await` binds as tightly as `?`. `-f().await` means `-(f().await)`, and `?`, `.field`, `.method()` or `[i]` can follow it. It can also begin a line.
- Prefix `await` stops before the first `?`. `await fetch(1)?.go()` means `(await fetch(1))?.go()`. To await `go` too, write `fetch(1).await?.go().await?`.
- One value takes only one form: `await f().await` is `SHK-E002`.
- `shiki fmt` never converts one form to the other. For nested prefixes that need parentheses, such as `await (await fetch(1)?).go()?`, `shiki lint` reports `SHK-W013` with the postfix form, and `--fix` applies it.

## Flat Async HTTP Routing & Fallible Middleware (`std.http`)

<!-- shiki-guide async: Compose async functions and HTTP routing with await -->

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
- `Channel.try_send` and `Channel.try_recv` make one attempt. On an open channel, a full queue gives `Ok(false)` and an empty queue gives `Ok(None)`. A channel of capacity 0 stores nothing: a send ends when a receiver has the message, and `try_send` succeeds only when a receiver already waits. `try_recv` succeeds when a sender already waits, or when a receiver was cancelled before it took a message handed to it: that message stays for the next receive. Pass the previous index plus one to `Channel.select_from(channels, start)` to rotate among ready inputs.
- `Watch.changed(w, seen)` reports the latest generation and value. Each `Broadcast.subscribe(bus)` creates a cursor. A slow subscriber receives `Lagged(k)` before the next retained item if the ring overwrote `k` unread messages.
- [`std.sync` `Once`](../concurrency/#initialize-once) runs an async, effectful initializer once and shares its value across tasks.

## Waiting and cancellation on Core VM and WasmGC

Run either command from the repository root. Both print `Some("A")`, `Some("B")`, then `None`.

```sh
shiki run examples/concurrency.shiki --pipeline core
shiki run examples/concurrency.shiki --target wasm-gc
```

The Core VM expands straight-line async functions into at most 32 frames and 128 temporary slots. Channel capacities must be integer literals from 1 to 1024 ([ADR 0289](https://github.com/ks250206/shiki-lang/blob/main/specification/0289-async-await-and-channel-state-machines.md)). When all tasks wait, its logical clock advances to the next deadline. On WasmGC a sender and receiver can rendezvous on a zero-capacity channel. Cancelling a task removes pending waits and runs registered cleanups in reverse order.

On `wasm-gc`, `await Task.sleep(n)?` waits for a host timer. A timeout alone can advance logical time. Use a direct call to a named async function for portable sleep. Suspending inside an async closure or function value requires JSPI. Clock reads require `Async` and `Clock`. See [WasmGC clocks and async programs](../../reference/targets/#wasmgc-clocks-and-async-programs).

For OS randomness on `wasm-gc`, declare `Async` and `Random`. Run `shiki run examples/crypto.shiki --target wasm-gc --policy policy.json` with `{"random":true}` in the policy. This enables `await Random.bytes(n)` (0–65,536 bytes), `await Uuid.v4()` and `std.nanoid`. For `ulid.new()`, also grant `"clock":true`. An embedder grants `permissions.async` and `permissions.entropy` explicitly. The seeded generator in `std.random` requires neither grant.

## Calling a C library from a native executable

Save this as `total.shiki`. The declaration gives the C result type. A
direct `await` returns `Result[F64, String]` and blocks until C returns.

```shiki
extern "C" fn total(xs: Array[F64], bias: F64) -> F64 effects { Unsafe }

async fn main() effects { Async, Unsafe, Console } {
  println(await total([1.5, 2.0], 0.25))
}
```

Save this as `total.c` and put `policy.json` beside it.

```c
#include <stddef.h>

double total(const double *xs, size_t n, double bias) {
    for (size_t i = 0; i < n; ++i) bias += xs[i];
    return bias;
}
```

```json
{
  "c_functions": {
    "total": { "library": "total.so", "params": ["Array[F64]", "F64"], "result": "F64" }
  }
}
```

On Linux, run these commands to print `Ok(3.75)`.

```sh
cc -shared -fPIC total.c -o total.so
shiki build total.shiki --target native --pipeline core -o total
./total --policy policy.json
```

Shared libraries are selected at runtime. This has been verified on
x86-64 Linux and arm64 macOS. The loader also targets Windows MSVC, with
validation pending. The host grants the local symbol,
exact signature and library path relative to the policy. Without a grant,
the call returns
`Err("permission denied: C.total")`. Arguments after `--` cannot grant access.

For a static build on Linux or macOS, run `cc -fPIC -c total.c -o total.o`
and `ar rcs total.a total.o`. Change the library to `total.a` and pass
`--policy policy.json` to **both** the build and the executable. The
build checks the archive index and reports a missing symbol at the
declaration. The executable compares absolute paths using lexical
normalization (`std::path::absolute`) without reopening the archive.
Use the same path in both grants. A symlink alias or a spelling that
leaves a different normalized path is denied, even for the same file.
The `shiki_` prefix is reserved for internal use. Avoid it in both
import names and archive exports.

Use up to eight parameters and a scalar result. `Int` and `I64` map to
`int64_t` (spell both `Int` in JSON), `Bool` to `uint8_t` (0 or 1), `F32`
to `float`, and `F64` to `double`. A one-dimensional array of these scalars
passes a read-only copy and its `size_t` element count, up to 65,536 by default.
Never dereference an empty input or retain, free or mutate the pointer.
Only grant trusted code with matching prototypes. C runs with process
privileges. Variadic calls, exceptions across the boundary, strings,
raw pointers and void returns are unsupported.
See [ADR 0350](https://github.com/ks250206/shiki-lang/blob/main/specification/0350-user-extern-c-ffi.md).

### Output arrays and status codes

Numeric libraries often fill a buffer of the caller and return an `int`
status. In `std.ffi`, `Out[T]` declares such an output array and `CInt` is
the C type `int`. Build this `forces.c` as `forces.so`.

```c
#include <stddef.h>

int forces(const double *x, size_t n, double *out, size_t m) {
    if (m != n) return 3;
    for (size_t i = 0; i < n; ++i) out[i] = -2.0 * x[i];
    return 0;
}
```

```shiki
import std.ffi as ffi

extern "C" fn forces(x: Array[F64], out: ffi.Out[F64]) -> (ffi.CInt, Array[F64]) effects { Unsafe }

async fn run(x: Array[F64], n: Int) -> Result[Array[F64], String] effects { Async, Unsafe } {
  ffi.success(await forces(x, ffi.out(n))?)
}

async fn main() effects { Async, Unsafe, Console } {
  println(await run([1.5, -2.0], 2))
  println(await run([1.5, -2.0], 3))
}
```

```json
{
  "c_functions": {
    "forces": {
      "library": "forces.so",
      "params": ["Array[F64]", "Out[F64]"],
      "result": "CInt",
      "array_limit": 1000000
    }
  }
}
```

The program prints `Ok([-3, 4])` and `Err("C status 3")`.

- `ffi.out(n)` sets the length. C receives a pointer to `n` elements that
  are all zero (`false` for `Bool`), then `n` itself. Elements that C does
  not write stay zero.
- The declared result is a tuple of the C return value and one array for
  each `Out` parameter, in the same order. The policy's `result` names the
  C return value only.
- `ffi.success` treats 0 as success and turns any other status into
  `Err("C status N")`. Read `status.value` if your library uses another
  convention.
- `ffi.success` takes a pair `(CInt, T)`. With two or more `Out` parameters,
  take the result apart and pack the arrays into one value:
  `let (status, a, b) = await f(...)?`, then
  `let (a, b) = ffi.success((status, (a, b)))?`.
- C receives a copy of each input array, so a stray write never changes the
  original.
- `array_limit` caps the elements of each array. It defaults to 65,536 and
  accepts 1 to 16,777,216.

A negative length, a `CInt` outside the range of `int` and an array over the
limit give `Err` before C runs.

### Objects owned by the C library

Receive the pointer as an `Int` and release it with `defer`. Here the C
function `potential_new` writes the new pointer to the output array as an
`int64_t`.

```shiki
import std.ffi as ffi

extern "C" fn potential_new(k: F64, handle: ffi.Out[Int]) -> (ffi.CInt, Array[Int]) effects { Unsafe }
extern "C" fn potential_eval(handle: Int, x: Array[F64], f: ffi.Out[F64]) -> (ffi.CInt, Array[F64]) effects { Unsafe }
extern "C" fn potential_free(handle: Int) -> ffi.CInt effects { Unsafe }

async fn forces(k: F64, x: Array[F64]) -> Result[Array[F64], String] effects { Async, Unsafe } {
  let handle = ffi.success(await potential_new(k, ffi.out(1))?)?
  let p = handle[0]
  defer {
    let _ = await potential_free(p)
  }
  ffi.success(await potential_eval(p, x, ffi.out(x.len()))?)
}
```

Once the `defer` is registered, `potential_free` runs exactly once: at the
end of the function, after `?` and when `Task.timeout` cancels the call.
Without the `defer` nothing releases the object.

A running C function cannot be interrupted. If the deadline passes inside
`potential_new`, the function still receives the pointer and registers the
`defer`, because an `extern "C"` call and the functions of `std.ffi` are not
cancellation points. Keep it that way: put only `?`, `match`, indexing and
`std.ffi` functions between the constructor and the `defer`. A loop, another
`await` or a call of another function there can end the task first and leak
the object. The same happens if you pass `potential_new(...)` itself to
`Task.timeout`, or create the object in an `async` helper under a deadline.

To hand an object to other functions, wrap the `Int` in
an `affine struct` and release it in a function that consumes
the struct. Closing twice then does not compile. See
[ADR 0375](https://github.com/ks250206/shiki-lang/blob/main/specification/0375-extern-c-output-arrays-and-handles.md).

## Native through the Core pipeline

`shiki build FILE --target native --pipeline core` compiles `async fn`, async closures, `async trait` methods and `generator fn` directly into Core IR state machines. The compiler splits each function at every `await` and `yield`. A frame keeps only the values used after the resume point and the values that `defer` or `errdefer` still needs.

The children of `Task.join`, `zip`, `select`, `timeout` and `all` run concurrently on several threads, up to the number of CPUs. `Channel`, `Watch`, `Broadcast`, `Mutex`, `Semaphore`, `Atomic`, `std.sync` and `std.retry` use the same executor. Set `SHIKI_ASYNC_WORKERS` (1 to 64) to change the limit.

```bash
shiki build main.shiki --target native --pipeline core -o main
SHIKI_ASYNC_WORKERS=4 SHIKI_NATIVE_COUNTS=1 ./main
```

At exit, the second command writes the peak number of concurrently running tasks (`async_workers`), the number of threads created (`async_threads`) and the counts of leftover tasks and waiters to standard error. `par_map` and table aggregations inside a task start more threads only for CPUs that no other task or array operation uses, so the two kinds of parallelism do not multiply. They leave two fifths of the CPUs idle, so that tasks waiting for a timer or I/O can go on without delay. `SHIKI_DATA_THREADS=N` limits one array operation, and all the threads that such operations add, to N.

A parent resumes after all of its children have finished or have completed their cancellation cleanup. The output of `print`, `println` and `Io.write` to `Io.stdout()` in children appears in argument order, whichever child finishes first. `Task.timeout` also stops an infinite loop that never awaits. When no task can make progress, every waiting operation immediately returns `Err("deadlock: every task is waiting on a channel or lock")`. Channel and lock waits have no 10-second limit. Use `Task.timeout` to bound them.

A program with no tasks or synchronization types does not link the executor archive.

A message sent through a channel moves when its type is `affine`. Using the value after `Channel.send` is a compile-time error (`SHK-T013`).

On Native AOT and WASI 0.2, you can call `await h.handle(req)` through a trait object such as `dyn Handler + Send + Sync`. If the method suspends, it resumes with the selected implementation’s frame ([ADR 0411](https://github.com/ks250206/shiki-lang/blob/main/specification/0411-dyn-trait-async-methods-core.md)).

The compiler reports `SHK-B001` if a `defer` or `errdefer` body can suspend or if a cleanup remains registered at a `yield` in a `generator fn`. When an unfinished iterator is dropped, only the interpreter runs that cleanup. The compiler also rejects async functions with `local` parameters and generators that return `Stream` or `AsyncStream`. [ADR 0351](https://github.com/ks250206/shiki-lang/blob/main/specification/0351-native-core-coroutines.md) describes the frames, and [ADR 0352](https://github.com/ks250206/shiki-lang/blob/main/specification/0352-native-task-executor.md) describes the executor and the ownership rules.

<span id="型付き-json-ハンドラーを登録する"></span>

## Registering typed JSON handlers

With Stage 2, a router can accept an async function directly. In this
[complete example](https://github.com/ks250206/shiki-lang/blob/main/crates/shiki-cli/tests/typed_handlers/router.shiki),
`App` defines the registration methods and stores the routes in one array.

```text
let app = app.post_json[Input]("/users", create_user)
let app = app.put_json[Update]("/users", update_user)
let app = app.patch_json[Patch]("/users", patch_user)
```

The first call requires `create_user` to accept `Input`. The shared adapter
calls `ctx.json_body[Input]()` and passes the decoded value to the callback
only on success. A method with `[T: Codec]` can use JSON, TOML and YAML.
A type such as `Map[Int, Int]` fails the bound at the call site.

A field can store `async fn(Input) -> String effects { Async }`. Call it
with `await route.handle(input)`. A closure must capture Send values, and
its effects must match the field. A struct with an async function field
does not qualify as Send or Sync, even when the closure captures nothing.
You cannot send it through a Channel or convert it to `dyn Handler + Send`.

Codec-bound methods run on the Core VM and Native AOT. Use Native AOT
when a stored callback suspends on an operation such as `Task.sleep`.
The Core VM rejects that operation in `shiki run`. The adapter in this
example keeps suspension inside the callback so its dynamic method needs
no suspension frame.
