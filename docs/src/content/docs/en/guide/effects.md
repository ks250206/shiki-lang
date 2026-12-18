---
title: Effects, Handlers & Runtime Policies
description: Track side effects explicitly in function signatures, swap host operations in tests with handlers, and enforce least-privilege policy.json grants.
---

Every Shiki function is **pure by default**. Any operation that touches the outside world declares its effect in `effects { ... }`:

| Effect | Operations | Policy Required? |
| :--- | :--- | :---: |
| `Console` | `print`, `println`, `eprintln`, `Cli.stderr` | No |
| `State` | `Cell.get`, `Cell.set`, `Cell.update`, `Cell.replace` | No |
| `Async` | `await`, `Task.*`, `Channel`, `Mutex`, `Semaphore` | No |
| `Clock` | `Clock.now_millis`, `Clock.monotonic_nanos`, `std.time` | No |
| `Random` | `Random.bytes`, `Uuid.v4` | No |
| `FileSystem` | `Fs.*`, `std.fs`, file `Io` | Yes (`files`) |
| `Network` | `Http.*`, `Https.*`, `Tcp.*`, `Dns.*`, `WebSocket.*`, `Smtp.*` | Yes (`network`) |
| `Database` | `Sql.*`, `Db.*`, `std.eventstore` | Yes (`databases`) |
| `Environment` | `Env.get`, `Env.list` | Yes (`environment`) |
| `Process` | `Process.*`, `std.process` | Yes (`spawns`) |

## Polymorphic Effects

Row variables (`effects { | e }`) propagate callback effects to the caller while keeping pure callbacks pure:

```shiki
fn twice[T](f: fn(T) -> T effects { | e }, x: T) -> T effects { | e } {
  f(f(x))
}

fn main() effects { Console } {
  let pure_ans = twice(fn(n: Int) { n + 1 }, 40)
  println(pure_ans)
}
```

```text title="Output"
42
```

## User-Defined Effects & Testable Handlers

Define custom effects and swap implementations cleanly with `.handle`. Because closures capture locals by value, shared mutable state uses `Cell` (`State` effect):

```shiki
effect Log(msg: String)

fn work() effects { Log } {
  Log("step 1")
  Log("step 2")
}

fn main() effects { Console, State } {
  let count = Cell.new(0)
  Log.handle(fn() effects { Log } { work() }, fn(msg: String) effects { Console, State } {
    let n = count.get() + 1
    count.set(n)
    println("[" + n.to_string() + "] " + msg)
  })
}
```

```text title="Output"
[1] step 1
[2] step 2
```

See [Effects & Capabilities Reference](../../reference/effects/) for the complete list of built-in handlers and policy fields.

## Flattening Handlers & Scoped Callbacks with `use`

`use x <- f(arg)` desugars the remainder of the current block into `f(arg, fn(x) { ... })`. When a handler takes the body callback in a non-final position (such as `Op.handle(body, handler)`), place `_` at the callback slot:

```shiki
effect Trace(msg: String)

fn main() effects { Console } {
  let (ans, captured) = {
    use <- Console.capture()
    use <- Trace.handle(_, fn(m: String) effects { Console } { println("trace:" + m) })
    Trace("a")
    Trace("b")
    42
  }
  println((ans, captured))
}
```

```text title="Output"
(42, "trace:a\ntrace:b\n")
```

