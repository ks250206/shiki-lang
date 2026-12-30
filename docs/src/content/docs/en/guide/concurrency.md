---
title: Channels, Synchronization & Networking
description: Pass values between tasks with bounded channels, coordinate work with Task combinators, Mutex, Semaphore, Atomic, Watch, Broadcast and Once, handle cancellation and deadlocks, and run local HTTP, DNS, HTTPS and TCP endpoints.
---

[HTTP & Networking Reference](../../reference/http/)

This guide continues from [Async, Concurrency & Flat HTTP Routing](../async/). Examples run on the standard CLI interpreter (and across native, WASI, JavaScript, and Playground targets as noted below). Inter-task coordination requires the `Async` effect; network I/O additionally requires `Network` and an explicit runtime policy grant for each peer or listener.

## Separating senders and receivers (Bounded channels)

`Channel.new(1)` creates a bounded queue that holds one string. When a sender tries to send a second item while the queue is full, it waits until a receiver takes the first item. This applies natural backpressure so producers run at the consumer's pace.

```shiki title="examples/concurrency.shiki"
async fn send(out: Channel) -> Result[Unit, String] effects { Async } {
  await Channel.send(out, "A")?
  (await Channel.send(out, "B"))?
  await Channel.close(out)
}

async fn receive(input: Channel) -> Result[Unit, String] effects { Async, Console } {
  println(await Channel.recv(input)?)
  println(await Channel.recv(input)?)
  println(await Channel.recv(input)?)
  Ok(())
}

async fn main() -> Result[Unit, String] effects { Async, Console } {
  let queue = await Channel.new(1)?
  let jobs = await Task.join(send(queue), receive(queue))
  jobs[0]?
  jobs[1]
}
```

```text title="Output"
Some("A")
Some("B")
None
```

Capacities range from `0` to `1024`, and the total size of strings stored in a queue is capped at 64 KiB of UTF-8. After `Channel.close`, receivers continue draining any remaining items in send order; once the queue is empty, `Channel.recv` returns `Ok(None)` and further sends return `Err`.

`Channel.new(0)` creates an unbuffered rendezvous channel. `Channel.send` waits until a receiver accepts the message, so completion guarantees handoff. `Channel.try_send` succeeds only when a receiver is already waiting, and `Channel.try_recv` succeeds when a sender is already waiting. If a receiver is cancelled after being handed a value but before returning it, that value stays in the channel and is delivered to the next receiver even if the sender is no longer waiting.

## Sending structs and enums directly

Use `Channel.new[T](capacity)` to create a typed `Channel[T]`. The example below sends both a measurement record and an end-of-stream sentinel through a single enum type.

```shiki title="examples/typed-channels.shiki"
struct Reading { station: String, value: Int }
enum Event { Sample(Reading), Stop }

async fn publish(out: Channel[Event]) -> Result[Unit, String] effects { Async } {
  await Channel.send(out, Sample(Reading { station: "North", value: 21 }))?
  await Channel.send(out, Stop)
}

async fn collect(input: Channel[Event]) -> Result[Unit, String] effects { Async, Console } {
  while true {
    match await Channel.recv(input)? {
      Some(Sample(reading)) => {
        println(reading.station)
        println(reading.value)
      },
      Some(Stop) => break,
      None => break,
    }
  }
  Ok(())
}

async fn main() -> Result[Unit, String] effects { Async, Console } {
  let events = await Channel.new[Event](1)?
  let jobs = await Task.join(publish(events), collect(events))
  jobs[0]?
  jobs[1]
}
```

```text title="Output"
North
21
```

`Channel` is an alias for `Channel[String]`, and `Channel.new(1)` remains a string channel. `Channel.send` yields `Unit` on success and `Channel.recv` returns `Option[T]`. Sending a value of the wrong type is a compile-time error.

The element type must satisfy [`Send`](../../../guide/transfer/), meaning it can move safely between tasks (for example, `async fn send_one[T: Send](q: Channel[T], x: T)`). Functions, iterators, and values containing managed-heap handles cannot be sent. Sending an `affine` value moves ownership so the sender cannot use it again.

Typed channels share the same 64 KiB total queue limit. Strings count their UTF-8 byte length, scalars and handles count 8 bytes each, and arrays/structs add 1 byte per element or field on top of their contents. A single message exceeding 64 KiB returns `Err`. Nesting channels or value-holding locks in a cycle or past the depth limit also returns `Err`.

## Non-blocking operations and subscriptions

On an open channel, `await Channel.try_send(ch, value)` returns `Ok(false)` when full, and `await Channel.try_recv(ch)` returns `Ok(None)` when empty. Ownership of `value` moves whether `try_send` succeeds or not. After closing, `try_recv` still drains buffered items and then returns `Err("channel closed")`. `Channel.len` and `Channel.is_closed` inspect the queue at the moment of the call.

To poll multiple channels fairly in round-robin order, pass the previously selected index plus one as `start` to `Channel.select_from(channels, start)` (it wraps around after the last channel).

When consumers only need the latest state, use `Watch`: `Watch.get` reads the current value without waiting, `Watch.send` publishes a new generation, and `Watch.changed(w, seen)` waits for a generation newer than `seen`, returning `Ok(Some((gen, value)))` (pass `gen` as the next `seen`) or `Ok(None)` once the watch closes without a newer generation. When every subscriber must observe every update in order, call `Broadcast.subscribe(bus)` per subscriber; if a slow subscriber falls behind and the ring buffer overwrites unread items, it receives `Lagged(k)` showing how many messages were missed before reading the next retained item.

## Waiting for a dynamic number of tasks

<span id="件数が実行時に決まるタスクをまとめて待つ"></span>

`Task.join` runs a fixed number of tasks written at the call site (2 to 32 tasks of the same result type, returning an `Array` in argument order), and `Task.zip` does the same for heterogeneous result types (returning a tuple in argument order). When the number of items is only known at runtime, use `await Task.all(items, limit, worker)`. `worker` is a unary named `async fn`, an [async closure](#async-closures-and-nested-async-functions), or an inline single-call closure described below. `limit` caps concurrent workers per batch from `1` to `32`; out-of-range limits fail at runtime with `SHK-R005`.

```shiki
async fn fetch_size(id: Int) -> Result[Int, String] effects { Async, Clock } {
  await Task.sleep(5 * (4 - id))?
  if id == 2 { Err("not found") } else { Ok(id * 100) }
}

async fn main() effects { Async, Clock, Console } {
  let sizes = await Task.all([1, 2, 3], 2, fetch_size)
  for size in sizes {
    println(size)
  }
  println(await Task.all([], 4, fetch_size))
}
```

```text title="Output"
Ok(100)
Err("not found")
Ok(300)
[]
```

Items execute in batches of up to `limit`, waiting for each batch to finish before starting the next. Regardless of completion order, both return values and standard output appear in input order. An empty input array yields an empty array.

- `Err` results are collected as ordinary values without cancelling sibling items.
- If any item traps (for example, an assertion failure), sibling tasks are cancelled and the group fails with the same diagnostic.
- Effects used by the worker (such as `Clock` above) must also be declared by the caller.
- Wrap the call in `await Task.timeout(5000, Task.all(ids, 4, fetch_size))` to apply a deadline across the whole batch.

`Task.all` works on the interpreter, native AOT, WASI, Playground, and JavaScript targets.

### Writing workers as closures

<span id="ワーカーをクロージャーで書く"></span>

To pass extra arguments alongside each element, write a closure directly in the `worker` position whose body is a single async call. The closure may capture outer variables.

```shiki
async fn scale(n: Int, factor: Int) -> Int effects { Async, Console } {
  println(n)
  n * factor
}

async fn main() effects { Async, Console } {
  let factor = 10
  println(await Task.all([1, 2, 3], 2, fn(n) { scale(n, factor) }))
  println(await Task.all([4, 5], 1, fn(n: Int) { scale(n + 1, factor) }))
}
```

```text title="Output"
1
2
3
[10, 20, 30]
5
6
[50, 60]
```

- For each batch, the closure runs in element order right before the batch starts to evaluate the call arguments in the awaiting task—just as `Task.join` evaluates its arguments before launching child tasks.
- Declare the callee's effects on the caller; do not write an `effects` clause on this wrapper closure.
- When elements are tuples or structs, you can destructure them in the parameter pattern, such as `fn((id, size)) { fetch(id, size) }` ([ADR 0223](https://github.com/ks250206/shiki-lang/blob/main/specification/0223-task-all-worker-patterns.md)).
- The body must be a single task expression acceptable to `Task.join`. Multiple statements, synchronous calls, `await`, `?`, or `return` are rejected with `SHK-E002` or `SHK-T005`; move pre-processing into the called `async fn`.
- Captured values must be [`Send`](../../../guide/transfer/) (functions and `Cell` cannot be captured).
- This wrapper closure cannot be stored in a variable because pending tasks are not first-class values ([ADR 0170](https://github.com/ks250206/shiki-lang/blob/main/specification/0170-task-all-worker-closures.md)). For reusable or multi-statement workers, use an [async closure](#async-closures-and-nested-async-functions).

| Goal | Operation |
| --- | --- |
| Run a fixed set of same-typed tasks and wait for all | `Task.join(f(), g())` |
| Run a fixed set of differently-typed tasks into a tuple | `Task.zip(f(), g())` |
| Map a dynamic array with bounded concurrency | `Task.all(items, limit, worker)` |
| Keep the first branch to finish and cancel the rest | `Task.select(f(), g())` |

[Building CLI Tools](../cli-tools/#dynamic-batch-concurrency) also uses `Task.all` for batch command-line workloads.

## Async closures and nested async functions

<span id="値を取り込む非同期の関数"></span>

`async fn(params) -> ReturnType effects { Async, ... } { ... }` creates an async closure. Its body may contain `await`, `?`, `return`, and `defer`, and may capture outer variables. You can pass it to parameters typed `async fn(Int) -> Int effects { Async }`, to `Task.all`, or as an [HTTP server handler](../http-server/#passing-state-to-handlers). You can also declare nested named `async fn` items inside a function.

```shiki
async fn twice(f: async fn(Int) -> Int effects { Async }, n: Int) -> Int effects { Async } {
  let a = await f(n)
  await f(a)
}

async fn main() -> Result[Unit, String] effects { Async, Console } {
  let mut step = 3
  let add = async fn(x: Int) -> Int effects { Async } { x + step }
  step = 1000
  println(await add(1))
  println(await twice(add, 1))
  let calls = (await Atomic.new(0))?
  let checked = async fn(n: Int) -> Result[Int, String] effects { Async } {
    let _ = (await Atomic.fetch_add(calls, 1))?
    if n < 0 {
      return Err("negative")
    }
    Ok(n * 10)
  }
  println(await Task.all([1, -2, 3], 2, checked))
  println(await Task.join(checked(4), checked(5)))
  println((await Atomic.load(calls))?)
  println(await countdown(3))

  async fn countdown(n: Int) -> Int effects { Async } {
    if n == 0 { 0 } else { n + await countdown(n - 1) }
  }
  Ok(())
}
```

```text title="Output"
4
7
[Ok(10), Err("negative"), Ok(30)]
[Ok(40), Ok(50)]
5
6
```

- The `effects` clause is mandatory and must include `Async` along with any other effects used in the body (such as `Console`).
- Captures copy values at closure creation time, just like synchronous closures (`add` keeps adding `3` even after `step` changes). Captured `let mut` variables cannot be mutated directly.
- Captured values must be [`Send`](../../../guide/transfer/). Share mutable state through `Atomic`, `Mutex`, or `Channel` handles.
- Calling `add(1)` produces a pending task: immediately `await` it or pass it directly to `Task.join` / `Task.select` / `Task.timeout`. Storing it in a variable fails with `SHK-E002`.
- Nested named `async fn` items do not capture local variables, may be called before their declaration in the block, and may call themselves recursively.

## Async methods and trait methods

<span id="メソッドを非同期にする"></span>

Inherent `impl` methods, associated functions, and `trait` methods can all be declared `async fn`. Call them directly with `await store.find(1)` or pass them to `Task.join`, `Task.select`, and `Task.timeout`.

```shiki
struct Store {
  items: Array[String],
}

impl Store {
  async fn open(items: Array[String]) -> Store effects { Async } {
    Store { items: items }
  }

  async fn find(self: Self, id: Int) -> Result[String, String] effects { Async } {
    match self.items.get(id) {
      Some(item) => Ok(item),
      None => Err("missing " + id.to_string()),
    }
  }
}

trait Repository {
  async fn load(self: Self, id: Int) -> Option[String] effects { Async }
}

impl Repository for Store {
  async fn load(self: Self, id: Int) -> Option[String] effects { Async } {
    self.items.get(id)
  }
}

struct Fixed {
  value: String,
}

impl Repository for Fixed {
  async fn load(self: Self, id: Int) -> Option[String] effects { Async } {
    Some(self.value + id.to_string())
  }
}

async fn main() effects { Async, Console } {
  let store = await Store.open(["a", "b"])
  println(await Task.join(store.find(1), store.find(5)))
  let repos: Array[dyn Repository] = [store, Fixed { value: "test" }]
  for repo in repos {
    println(await repo.load(0))
  }
}
```

```text title="Output"
[Ok("b"), Err("missing 5")]
Some("a")
Some("test0")
```

- Trait implementations write `async fn` matching the trait declaration and may use fewer effects than declared. Default method bodies are supported and can `await` other methods on `self`.
- Both generic bounds (`[R: Repository]`) and dynamic trait objects (`dyn Repository`) are supported, making it easy to swap in fixed test doubles.
- Traits cannot declare associated `async fn` items without `self`; put constructors on inherent `impl` blocks.

Async closures, nested async functions, and async methods work across the interpreter, native AOT, WASI, Playground, and JavaScript ([ADR 0199](https://github.com/ks250206/shiki-lang/blob/main/specification/0199-async-closures-and-nested-async-functions.md), [ADR 0200](https://github.com/ks250206/shiki-lang/blob/main/specification/0200-async-methods.md)).

## Selecting one result from multiple inputs

`Channel.select` takes an array of 1 to 32 channels of the same type, checks them from index 0, and receives at most one item. For example, passing `Array[Channel[Event]]` returns `Result[(Int, Option[Event]), String]`, where the first tuple element is the 0-based channel index. Once a closed channel yields `None`, remove it before the next select.

```shiki
async fn main() -> Result[Unit, String] effects { Async, Console } {
  let a = await Channel.new(1)?
  let b = await Channel.new(1)?
  (await Channel.send(b, "ready"))?
  println(await Channel.select([a, b]))
  println(await Task.timeout(10, Channel.recv(a)))
  Ok(())
}
```

```text title="Output"
Ok((1, Some("ready")))
Err("timeout")
```

`Task.select(f(), g())` takes 2 to 32 tasks with the same return type and returns `(index, value)` for the winner. Under [ADR 0462](https://github.com/ks250206/shiki-lang/blob/main/specification/0462-select-order.md), branch selection is deterministic when branches complete immediately:

- **Argument-order preference for immediately completing branches**: Branches begin in argument order. The next branch starts only when the preceding branch completes, enters a genuine wait, or hits the runtime's long-computation yield limit (on targets that yield during computation—interpreter, native, JavaScript, and Playground—so an infinite compute loop cannot starve a fast branch; on Wasm, tight computations without suspension points cannot be interrupted). If a branch finishes without ever waiting—including immediately satisfied channel/lock operations, permission denials, or `Task.sleep(0)`—the earliest such branch in argument order wins and later branches do not even start.
- **Racing waiting branches**: Once branches have entered a genuine wait (a timer, channel, lock, or external I/O), they run concurrently and whichever finishes first wins.
- **Cancellation of losers**: Losing branches are cancelled and the parent waits for their cleanup before returning. Already-completed sends or writes cannot be undone. Racing `Channel.recv` inside `Task.select` can therefore pull values from more than one channel; use `Channel.select` when you must consume only one message.

## Structured cancellation and cleanup

Shiki concurrency is structured: a parent waiting on `Task.join`, `Task.zip`, `Task.all`, `Task.select`, or `Task.timeout` never resumes until every child task has finished or completed its cancellation cleanup. Registered `defer` blocks run in reverse order on normal exit, `?` early return, and cancellation; `errdefer` runs on `Err` returns and cancellation.

```shiki
async fn worker(log: Channel[String]) -> Result[Unit, String] effects { Async, Clock } {
  defer {
    let _ = await Channel.try_send(log, "cleaned up")
  }
  await Task.sleep(500)?
  Ok(())
}

async fn main() -> Result[Unit, String] effects { Async, Clock, Console } {
  let log = await Channel.new[String](1)?
  println(await Task.timeout(10, worker(log)))
  println(await Channel.try_recv(log))
  Ok(())
}
```

```text title="Output"
Err("timeout")
Ok(Some("cleaned up"))
```

Note that on `--target native --pipeline core`, `defer` and `errdefer` bodies must not suspend (calling `await` inside `defer` reports `SHK-B001`; see [Native through the Core pipeline](../async/#native-through-the-core-pipeline)).

## Limiting concurrency on shared work

`Mutex.with` serializes tasks sharing the same lock, while `Semaphore.with` allows up to `n` tasks concurrently. The protected region is the second argument's task body; its call arguments are evaluated before acquiring the lock or permit.

```shiki
async fn count(n: Atomic) -> Result[Unit, String] effects { Async } {
  let _ = await Atomic.fetch_add(n, 1)?
  Ok(())
}

async fn main() -> Result[Unit, String] effects { Async, Console } {
  let n = await Atomic.new(0)?
  let gate = await Semaphore.new(2)?
  let jobs = await Task.join(
    Semaphore.with(gate, count(n)),
    Semaphore.with(gate, count(n)),
    Semaphore.with(gate, count(n))
  )
  for job in jobs { job?? }
  println(await Atomic.load(n))
  Ok(())
}
```

```text title="Output"
Ok(3)
```

Because `with` can itself fail while waiting (for example, on timeout or deadlock), wrapping a `Result`-returning task produces a nested `Result`. Locks and permits are always released on success, `Err`, or cancellation. Waiting defaults to a 10-second limit; use `Task.timeout(ms, Mutex.with(lock, work()))` for a shorter deadline.

| Operation | Success value |
| --- | --- |
| `await Mutex.new()` | Mutual-exclusion lock for one task at a time |
| `await Mutex.new(initial)` | Value-holding `Mutex[T]` initialized to `initial` |
| `await Semaphore.new(n)` | Semaphore with `n` permits (`1..=1024`) |
| `await Atomic.new(n)` | Shared atomic `Int`, `Bool`, or `F64` |
| `await Atomic.store(counter, value)` | Stores `value` and returns `Unit` |
| `await Atomic.load(counter)` | Current value |
| `await Atomic.fetch_add(counter, delta)` | `Int` only; returns previous value, or `Err` without mutating on overflow |
| `await Atomic.compare_exchange(counter, old, next)` | `true` if the value equaled `old` and was replaced with `next` |

Standard wrappers in `std.sync` mirror these primitives: `channel`, `send`, `recv`, `close`, `select`, `try_send`, `try_recv`, `mutex`, `mutex_update`, `semaphore`, `atomic_int`, `atomic_bool`, `atomic_f64`, atomic helpers, plus `once`, `once_get_or_init`, and `once_get_or_try_init`.

## Locking and updating shared values

On a `Mutex[T]` created with `Mutex.new(initial)`, `Mutex.with(m, update)` passes the current value to a pure function `update` returning `(next_state, return_value)`. This lets you update state and return the previous (or derived) value atomically.

```shiki
async fn main() -> Result[Unit, String] effects { Async, Console } {
  let total: Mutex[Int] = await Mutex.new(10)?
  let add = 3
  println(await Mutex.with(total, fn(n: Int) { (n + add, n) }))
  println(await Mutex.with(total, fn(n: Int) { (n, n) }))
  let ready = await Atomic.new(false)?
  println(await Atomic.compare_exchange(ready, false, true))
  let scale: Atomic[F64] = await Atomic.new(1.0)?
  (await Atomic.store(scale, 1.25))?
  println(await Atomic.load(scale))
  Ok(())
}
```

```text title="Output"
Ok(10)
Ok(13)
Ok(true)
Ok(1.25)
```

When `update` has type `fn(T) -> (T, R)`, `await Mutex.with(m, update)` returns `Result[R, String]`. The protected type `T` must be a reusable `Send` type subject to the same 64 KiB size limit as a channel message. If `update` aborts, the original state is preserved. Directly under `Task.join` or `Task.select`, pass a named function or inline closure whose captures are shareable across tasks.

`Atomic` is shorthand for `Atomic[Int]`. Every atomic operation is sequentially consistent. `Atomic[F64]` `compare_exchange` compares bit patterns, so `0.0` and `-0.0` are distinct.

## Initialize once

<span id="1回だけ初期化する"></span>

`sync.once[T]()` creates a `sync.Once[T]`. `sync.once_get_or_try_init(once, init)` runs `init` at most once when it succeeds, stores the `Ok` value, and returns that same value to every concurrent or later caller. Unlike `Mutex.with`, whose update callback is synchronous and pure, `init` has type `async fn() -> Result[T, String] effects { Async | e }` and may perform effects such as `Task.sleep`, file I/O, or `Console` output. `sync.once_get_or_init` is the variant whose initializer returns `T` directly.

```shiki
import std.sync

async fn load(calls: Atomic) -> Result[Int, String] effects { Async, Clock, Console } {
  let n = (await Atomic.fetch_add(calls, 1))?
  await Task.sleep(20)?
  println("read once")
  Ok(42)
}

async fn get(o: sync.Once[Int], calls: Atomic, _i: Int) -> Result[Int, String] effects { Async, Clock, Console } {
  await sync.once_get_or_try_init(o, async fn() -> Result[Int, String] effects { Async, Clock, Console } {
    await load(calls)
  })
}

async fn main() -> Result[Unit, String] effects { Async, Clock, Console } {
  let o = (await sync.once[Int]())?
  let calls = (await Atomic.new(0))?
  println(await Task.all([1, 2, 3, 4], 4, fn(i: Int) { get(o, calls, i) }))
  println(await Atomic.load(calls))
  Ok(())
}
```

```text title="Output"
read once
[Ok(42), Ok(42), Ok(42), Ok(42)]
Ok(1)
```

- **Failure**: If `get_or_try_init` returns `Err`, the error is not cached. Waiting tasks take turns retrying initialization, and subsequent callers can retry as well. Publication failure—such as exceeding the 64 KiB storage limit—also leaves the `Once` uninitialized and retryable.
- **Cancellation**: Initialization runs inside a one-permit gate. If the initializing task is cancelled by `Task.timeout` or by losing `Task.select`, the gate is released and a waiting task takes over. A branch cancelled before committing a value (including a losing `Task.select` branch) does not store anything; a value committed before cancellation remains cached. A cancelled waiter leaves the queue without consuming a permit.
- **Re-entrancy**: Requesting the same `Once` from inside its own initializer—including from a child task spawned by `Task.all`—returns `Err("once: re-entrant initialization")` immediately without waiting for deadlock detection, and the `Once` remains retryable afterward. An unrelated waiter blocked on the gate while the initializer stalls elsewhere receives the genuine deadlock error rather than a false re-entrancy error.
- **Limits**: `T` must be `Send + Sync`. Because the stored value is wrapped in `Mutex[Option[T]]` as `Some(v)`, the `Option` tag adds 1 byte to the 64 KiB ownership limit: a `String` of 65,535 bytes succeeds and 65,536 bytes returns `Err("message exceeds 64 KiB")`. Once committed, the value stays cached for all future calls.

## Mapping other languages' synchronization features

| Other language feature | Shiki equivalent | When to use it |
| --- | --- | --- |
| `sync.Once` / `OnceLock` | `sync.once` with `sync.once_get_or_try_init` / `sync.once_get_or_init` | Run an async, effectful initializer once and share its value across tasks |
| `RwLock` | Read-mostly shared state: `Watch` and `Watch.get`; coordinated reads and updates: `Mutex[T]` and `Mutex.with` | Shiki intentionally omits a dedicated `RwLock` for now; see [ADR 0386](https://github.com/ks250206/shiki-lang/blob/main/specification/0386-sync-once-and-rwlock.md) |
| `WaitGroup` | `Task.all(items, limit, worker)` or `Task.join(...)` | Wait for a structured group of child tasks and their cleanup |
| `Condvar` | `Channel.send` / `Channel.recv`; latest-value waits with `Watch.changed(w, seen)` | Wait for a condition with explicit state and notifications |

For read-mostly data, publishing immutable snapshots through `Watch` lets readers call `Watch.get` without taking a lock while writers publish via `Watch.send`. Use `Mutex[T]` and `Mutex.with` when multiple fields must update consistently or reads and writes must exclude each other. A dedicated `RwLock` will be revisited if multi-core reader contention on `Mutex` becomes a measured bottleneck or if a use case cannot be expressed with versioned snapshots ([ADR 0386](https://github.com/ks250206/shiki-lang/blob/main/specification/0386-sync-once-and-rwlock.md)).

## Wait limits and deadlocks

<span id="待ち時間の上限とデッドロック"></span>

Waits on `Channel.send`, `Channel.recv`, `Channel.select`, `Mutex`, `Semaphore`, and `Task.sleep` are bounded. The default ceiling is 10 seconds; raising `timeout_ms` in the runtime policy ([Async, Concurrency & Flat HTTP Routing](../async/#実行時間と受信量を調整する)) above `10000` extends this ceiling up to `600000` ms. Setting `timeout_ms` below `10000` tightens network and subprocess waits while leaving the channel/lock ceiling at 10 seconds. Exceeding the wait ceiling returns `Err("timeout or cancellation")`, and a `Task.sleep` longer than the ceiling fails immediately with an error reflecting the configured ceiling (by default, `Err("duration exceeds 10 seconds; raise timeout_ms in the policy")`). An explicit `Task.timeout(ms, task)` expiry returns its own outer `Err("timeout")`.

Discarding the result, as in `let _ = await Task.sleep(ms)` or a bare `await Task.sleep(ms)` statement, hides a sleep above the ceiling that ended without waiting. `shiki lint` reports it as `SHK-W012` (`discarded_sleep`). For a constant duration above 10000, the warning adds that the sleep returns `Err` at once unless the policy raises `timeout_ms`. Pass the error on with `await Task.sleep(ms)?` or handle it with `match`. If a failed sleep does not matter, write `// shiki-allow SHK-W012 <reason>` on the line before.

When no task can make progress—every task is waiting on a channel, a lock, or child tasks and no transfer or release succeeds for roughly 0.2 seconds—all waiting operations return `Err("deadlock: every task is waiting on a channel or lock")` instead of hanging until timeout. Tasks that are sleeping, computing, or waiting inside a `Task.timeout` are considered able to make progress, as are tasks newly woken by a send or lock release until they block again. Which blocked task reports the deadlock error first is unspecified.

```shiki
async fn main() -> Result[Unit, String] effects { Async, Console } {
  let c = await Channel.new[Int](1)?
  println(await Channel.recv(c))
  Ok(())
}
```

```text title="Output"
Err("deadlock: every task is waiting on a channel or lock")
```

Channels, `Watch`, `Broadcast`, `Mutex`, `Semaphore`, `Atomic`, and `std.sync` `Once` work on the CLI interpreter, native AOT, WASI, JavaScript output, and the Playground with matching semantics ([ADR 0186](https://github.com/ks250206/shiki-lang/blob/main/specification/0186-aot-locks-and-atomics.md), [ADR 0386](https://github.com/ks250206/shiki-lang/blob/main/specification/0386-sync-once-and-rwlock.md)). JavaScript respects `--policy` `timeout_ms` and reports the same deadlock error; Wasm and Playground cap `Task.sleep` at 10 seconds.

Executables built with `shiki build --target native --pipeline core` schedule tasks across multiple OS threads. Channel and lock waits have no 10-second implicit ceiling, and deadlocks are reported immediately without a grace delay; use `Task.timeout` to bound waits, and configure worker concurrency via `SHIKI_ASYNC_WORKERS` (see [Native through the Core pipeline](../async/#native-through-the-core-pipeline) and [ADR 0352](https://github.com/ks250206/shiki-lang/blob/main/specification/0352-native-task-executor.md)).

## Serving a single local HTTP request

The server below accepts one HTTP/1.1 request on loopback and exits after replying. The handler is a pure function receiving the method, path (including query string), and body as UTF-8 text (capped at 64 KiB each way by default).

```shiki title="examples/http-server.shiki"
fn respond(method: String, path: String, body: String) -> String {
  if path == "/echo" { body } else { method + " " + path }
}

async fn main() effects { Async, Network, Console } {
  println(await Http.serve_once("127.0.0.1:8080", respond))
}
```

```text title="Output"
Err("permission denied: Http.serve_once")
```

Listening is denied by default. The repository's `examples/loopback.json` grants only `{"listen":["127.0.0.1:8080"]}`. Start the server in one terminal:

```sh
shiki run examples/http-server.shiki --policy examples/loopback.json
```

Within 10 seconds, send a request from another terminal to receive `hello`:

```sh
curl --data 'hello' http://127.0.0.1:8080/echo
```

`Http.serve_once` accepts `GET` and `POST`. When only `listen` is granted, listening is restricted to loopback addresses (remember that other local processes on the same machine can still connect).

## Restricting HTTP client sources

To accept connections from other hosts on a LAN, grant both the listen address and the allowed client CIDRs. For example, if the server listens on `192.0.2.10:8080` and only accepts peers from the same subnet, save `host.json` with your actual addresses:

```json title="host.json"
{
  "listen": ["192.0.2.10:8080"],
  "http_clients": [
    {"address": "192.0.2.10:8080", "allow": ["192.0.2.0/24"]}
  ]
}
```

- The address passed to `Http.serve_once`, `Http.listen`, or `Https.listen` must match both `listen` and `http_clients[].address`, including the port. HTTPS also requires [TLS listener configuration](../http-server/#terminating-tls-and-connecting-over-http2).
- `allow` lists IPv4 or IPv6 CIDRs (for a single host, use `/32` or `/128`, such as `192.0.2.25/32` or `2001:db8::25/128`). Loopback is not added automatically.
- Access checks use the direct peer IP address (or the reverse proxy's address if behind a proxy), never forwarded HTTP headers. This rule does not apply to WebSocket listeners or outbound connections.

## Using DNS, HTTPS, and TCP

The policy below authorizes a local development server on port 8443 presenting a certificate for `localhost`:

```json title="policy.json"
{
  "dns": ["localhost"],
  "network": ["127.0.0.1:8443"],
  "tls": [{ "name": "localhost", "address": "127.0.0.1:8443" }]
}
```

- `await Dns.resolve("localhost", 8443)` uses the OS resolver and returns only addresses that are also allowed in `network` as `Array[String]`; if none match, it returns `Err`.
- `await Https.get("localhost", "127.0.0.1:8443", "/")` connects directly to the numeric address and verifies both certificate trust and hostname. By default it trusts WebPKI roots; for a custom development CA, specify `ca_der` (DER bytes of the CA certificate) in the `tls` entry, which trusts only that CA for that connection. Redirects are not followed automatically.
- `await Tcp.connect(addr)` opens a plaintext TCP connection to an address granted in `network` and returns a `TcpStream` reusable until closed.

## Reading TCP in chunks

Restart the single-request HTTP server from earlier, save `{"network":["127.0.0.1:8080"]}` as `client.json`, and run the client in a second terminal:

```sh
shiki run examples/tcp-chunks.shiki --policy client.json
```

`Tcp.chunks` creates an async chunk iterator `TcpChunks`. Each `Tcp.next` call reads up to 1024 bytes and returns `Ok(None)` once the peer finishes sending. The example counts the total received bytes, including HTTP headers.

```shiki title="examples/tcp-chunks.shiki"
async fn download(addr: String) -> Result[Int, String] effects { Async, Network } {
  let socket = await Tcp.connect(addr)?
  defer {
    let _ = await Tcp.close(socket)
  }
  let chunks = await Tcp.chunks(socket, 1024)?
  (await Tcp.send(socket, "GET / HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n"))?
  let mut total = 0
  while true {
    match await Tcp.next(chunks)? {
      Some(data) => { total += data.len() },
      None => break,
    }
  }
  Ok(total)
}

async fn main() effects { Async, Network, Console } {
  println(await download("127.0.0.1:8080"))
}
```

`Tcp.send` accepts either a UTF-8 string or an `Array[Int]` of bytes (`0..=255`), up to 64 KiB per send. For direct reads, use `Tcp.recv(socket, n)` or `Tcp.recv_text(socket, n)` (which avoids splitting multi-byte UTF-8 characters; omit `n` to use `receive_limit`, 64 KiB by default, and use at least `4` for multi-byte text such as Japanese or emoji).

Because TCP is a byte stream, a single send may arrive split across reads or coalesced with another send. Use explicit length prefixes or delimiters for message framing, or use [WebSocket](../websocket/).

`Tcp.close` closes the connection for all aliases and iterators sharing it. A timeout or cancellation during `send`, `recv`, `recv_text`, or `next` also closes the connection (already-transmitted bytes cannot be retracted). The legacy `Tcp.read(socket, n)` returns an empty array at EOF and keeps the socket open across read timeouts.

## Building a TCP server

<span id="tcp-サーバーを作る"></span>

`Tcp.listen` opens a listening socket and `Tcp.accept` accepts one connection at a time, returning a `TcpStream` usable just like `Tcp.connect`. The server below reads a single 4-byte length-prefixed message and sends its bytes back in reverse order.

```shiki title="tcp-server.shiki"
import std.net

fn frame(body: Array[Int]) -> Array[Int] {
  let n = body.len()
  [n / 16777216 % 256, n / 65536 % 256, n / 256 % 256, n % 256].concat(body)
}

async fn message(s: TcpStream) -> Result[Array[Int], String] effects { Async, Network } {
  let head = await Tcp.read_exact(s, 4)?
  await Tcp.read_exact(s, head.iter().fold(0, fn(n: Int, b: Int) { n * 256 + b }))
}

async fn serve(l: TcpListener) -> Result[Unit, String] effects { Async, Network } {
  let s = await Tcp.accept(l)?
  defer {
    let _ = await Tcp.close(s)
  }
  let request = await message(s)?
  await Tcp.write(s, frame(request.reverse()))
}

async fn run() -> Result[Unit, String] effects { Async, Console, Network } {
  let l = await Tcp.listen("127.0.0.1:0")?
  println(await net.tcp_local_port(l)?)
  let served = await serve(l)
  (await Tcp.close(l))?
  served
}

async fn main() effects { Async, Console, Network } {
  println(await run())
}
```

```json title="policy.json"
{"tcp_listen":[{"address":"127.0.0.1:0"}],"timeout_ms":60000}
```

```sh
shiki run tcp-server.shiki --policy policy.json
```

Binding port `0` asks the OS to pick an ephemeral port; inspect the assigned port with `net.tcp_local_port(l)` or the full address with `Tcp.local_address(l)`. Connect from another terminal, substituting the printed port for `PORT`:

```sh
python3 -c 'import socket, sys
s = socket.create_connection(("127.0.0.1", int(sys.argv[1])))
s.sendall(bytes([0, 0, 0, 3, 1, 2, 3]))
print(list(s.recv(16)))' PORT
```

```text
[0, 0, 0, 3, 3, 2, 1]
```

`Tcp.read_exact(s, n)` waits until exactly `n` bytes (`0..=16_777_216`) arrive regardless of packet boundaries. Early disconnect returns an error showing how many bytes arrived (for example, `Err("unexpected end of stream: 3 of 8 bytes")`). Disconnects, timeouts, and cancellations discard partial bytes and close the stream. For files and other readers, use `io.read_exact(r, n)` in `std.io`.

TCP listeners require a `tcp_listen` grant, separate from HTTP's `listen` and outbound `network`. Unlisted addresses return `Err("permission denied: Tcp.listen")`. To accept non-loopback peers, list their CIDR ranges in `allow`; disallowed peers are disconnected before reaching your program.

```json
{
  "tcp_listen": [
    {"address": "0.0.0.0:31415", "allow": ["10.1.0.0/16"], "max_connections": 8}
  ]
}
```

- `Tcp.accept` waits up to `timeout_ms` (10 seconds by default) and returns `Err("timeout or cancellation")`, and can also be bounded with `Task.timeout` or `Task.select`. In all cases the listener stays open for subsequent `Tcp.accept` calls.
- Each listener permits up to `max_connections` simultaneous streams (default `32`, max `1024`). At capacity, `Tcp.accept` returns `Err("TCP connection limit exceeded")` immediately. A program may hold up to 16 listeners.
- `Tcp.close(l)` closes only the listener: pending `Tcp.accept` calls fail with `Err("listener closed")` while already-accepted streams remain usable. Any unclosed listeners or streams are closed when their last reference is dropped.

TCP servers are supported in the interpreter and `--target native --pipeline core`; other targets report `SHK-B001`. Traffic is unencrypted, so use TCP servers only on trusted networks. Full rules are specified in [ADR 0377](https://github.com/ks250206/shiki-lang/blob/main/specification/0377-tcp-server-listen-accept.md).
