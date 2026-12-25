---
title: Channels, Synchronization & Networking
description: Pass values between tasks with bounded channels, share state with Watch, Mutex, Semaphore and Atomic, initialize once, and wait for safety limits and deadlocks.
---

[Async & Task combinators](../async/) introduces `async fn`, `Task.join`, `Task.zip`, `Task.select`, `Task.all` and `Task.timeout`. This guide covers the shared state and message-passing primitives. They require the `Async` effect; host I/O additionally needs the matching effect and runtime policy grant.

## Bounded channels

`Channel.new(1)` creates a queue that holds one message. A sender waits when the queue is full, so the producer runs at the consumer's pace. After `Channel.close`, receivers still drain queued messages, then get `Ok(None)`; later sends return `Err("channel closed")`. Capacities are 1 to 1024, and the total size of queued messages is limited to 64 KiB.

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

Use `Channel.new[T](capacity)` for typed messages. `T` must satisfy `Send`; affine values move on send. `Channel.try_send` and `Channel.try_recv` make one non-blocking attempt. `Channel.select` waits on 1 to 32 channels of the same type and returns `(index, Option[T])`, and `Channel.select_from(channels, start)` rotates the first channel checked.

Keep only the latest value with `Watch`: `Watch.get` reads it without waiting, `Watch.send` publishes a new generation, and `Watch.changed(w, seen)` waits for a version newer than `seen` and returns `Option[(Int, T)]`. Use `Broadcast.subscribe` when every subscriber must receive each update in order; a slow subscriber sees `Lagged(k)` when the ring overwrote unread messages.

## Initialize once

<span id="1回だけ初期化する"></span>

`sync.once[T]()` creates a `sync.Once[T]`. `sync.once_get_or_try_init(once, init)` runs `init` at most once when it succeeds, stores the `Ok` value, and returns that same value to every concurrent or later caller. Unlike `Mutex.with`, whose update callback is synchronous and pure, `init` is an async function that may perform effects such as `Task.sleep`, file I/O, or `Console` output. `sync.once_get_or_init` is the variant whose initializer returns `T` instead of `Result[T, String]`.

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

- **Failure**: If `get_or_try_init` returns `Err`, the error is not cached. The next waiting or later caller retries initialization. Publication failure, such as exceeding the 64 KiB storage limit, also leaves the `Once` uninitialized and retryable.
- **Cancellation**: Initialization runs under a one-permit gate. If the initializing task is cancelled by `Task.timeout` or by losing `Task.select`, the permit is released and one waiting task takes over. A branch cancelled before publication—including a losing `Task.select` branch—does not store a value. A value committed before cancellation stays cached. A queued waiter that is itself cancelled leaves the queue without consuming a permit.
- **Re-entrancy**: Requesting the same `Once` from inside its own initializer, including from a child task started by `Task.all`, returns `Err("once: re-entrant initialization")` immediately, even while a sibling task is sleeping. After a re-entrancy error the same `Once` can be retried and initialized normally. An innocent waiter blocked on the gate while the initializer waits on something else receives the genuine deadlock error rather than a false re-entrancy claim.
- **Limits**: `T` must be `Send + Sync`. The stored value is wrapped in `Option[T]` (`Some(v)`), whose variant tag adds one byte to the 64 KiB ownership limit: a `String` of 65,535 bytes succeeds and 65,536 bytes returns `Err("message exceeds 64 KiB")`, leaving the `Once` uninitialized for retry. A successful value is cached permanently.

## Waiting for a dynamic number of tasks

<span id="ワーカーをクロージャーで書く"></span>
<span id="件数が実行時に決まるタスクをまとめて待つ"></span>
<span id="値を取り込む非同期の関数"></span>
<span id="メソッドを非同期にする"></span>

`Task.all(items, limit, worker)` runs a worker for each array item with at most `limit` (1 to 32) concurrent tasks per batch. `worker` is a unary named `async fn`, an async closure, or a closure whose body is one async call. Results and output keep input order. `Err` values are collected without stopping sibling work; a trap or assertion failure cancels siblings. `Task.join` takes 2 to 32 tasks with the same result type and returns an `Array` in argument order. `Task.zip` takes tasks whose result types may differ and returns a tuple in argument order.

## Limiting and updating shared state

`Mutex.with(m, task)` and `Semaphore.with(sem, task)` run a scoped task under a lock or a permit. A `Mutex[T]` created with an initial value uses the pure update form `Mutex.with(m, fn(state: T) -> (T, R) { ... })`. `Atomic[Int]`, `Atomic[Bool]` and `Atomic[F64]` provide sequentially consistent load, store, `fetch_add` and bitwise `compare_exchange`. A permit is released on success, `Err` and cancellation.

Standard wrappers in `std.sync` mirror these operations: `channel`, `send`, `recv`, `close`, `select`, `try_send`, `try_recv`, `mutex`, `mutex_update`, `semaphore`, `atomic_int`, `atomic_bool`, `atomic_f64`, and the atomic helpers, plus `once`, `once_get_or_init` and `once_get_or_try_init`.

## Mapping other languages' synchronization features

| Other language feature | Shiki equivalent | When to use it |
| --- | --- | --- |
| `sync.Once` / `OnceLock` | `sync.once` with `sync.once_get_or_try_init` / `sync.once_get_or_init` | Run an async, effectful initializer once and share its value |
| `RwLock` | Read-only shared values: `Watch` and `Watch.get`. Reads and updates: `Mutex[T]` and `Mutex.with` | Shiki does not implement a separate `RwLock` yet; see [ADR 0386](https://github.com/ks250206/shiki-lang/blob/main/specification/0386-sync-once-and-rwlock.md) |
| `WaitGroup` | `Task.all(items, limit, worker)` or `Task.join(...)` | Wait for a structured group of child tasks and their cleanup |
| `Condvar` | `Channel.send` / `Channel.recv`; latest-value waits with `Watch.changed(w, seen)` | Wait for a condition while making the state and notification explicit |

For read-mostly state, publish immutable snapshots through `Watch` so readers call `Watch.get` without taking a lock, while writers use `Watch.send`. Use `Mutex[T]` when several fields must be updated consistently or when reads and writes must be mutually exclusive. A real gap that would justify adding `RwLock` is a measured bottleneck from readers contending on `Mutex` under multi-core load, or a requirement that versioned snapshots cannot express; the evaluation and revisit trigger are recorded in [ADR 0386](https://github.com/ks250206/shiki-lang/blob/main/specification/0386-sync-once-and-rwlock.md).

## Wait limits and deadlocks

<span id="待ち時間の上限とデッドロック"></span>

Channel operations, lock waits, `Task.sleep` and `Task.timeout` are bounded. An implicit wait-limit expiry on a channel, lock or `Task.sleep` returns `Err("timeout or cancellation")` after 10 seconds by default, or after `timeout_ms` when the policy raises it (up to 600000 ms). `Task.sleep` longer than the current limit fails immediately with `Err("duration exceeds ...")`. An explicit `Task.timeout(ms, task)` expiry returns its own outer `Err("timeout")`, distinct from the implicit wait-limit error.

When every task is waiting on a channel, a lock or child tasks and no transfer or lock release can make progress, the waits report `Err("deadlock: every task is waiting on a channel or lock")` instead of waiting for the timeout. Tasks sleeping, computing, or waiting inside a `Task.timeout` are considered able to make progress. On `--target native --pipeline core`, tasks run on multiple threads and there is no 10-second wait ceiling; use `Task.timeout` to bound waits, and set `SHIKI_ASYNC_WORKERS` (1 to 64) to control the worker count.

Channels, `Watch`, `Broadcast`, `Mutex`, `Semaphore`, `Atomic`, `std.sync` (including `Once`) and `std.retry` work in the interpreter, native AOT (including `--pipeline core`), native WASI/Wasm builds, JavaScript output, and the Playground. The wait and deadlock rules match the interpreter on each target, except that native Core has no implicit wait timeout as noted above.
