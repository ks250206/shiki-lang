---
title: Effects, Handlers & Runtime Policies
description: Track side effects explicitly in function signatures, swap host operations in tests with handlers, and enforce least-privilege policy.json grants.
---

Every Shiki function is **pure by default**. Any operation that touches the outside world declares its effect in `effects { ... }`:

| Effect | Operations | Policy Required? |
| :--- | :--- | :---: |
| `Console` | `print`, `println`, `eprintln`, `Cli.stderr`, `Cli.stdin` | No *(use `--stdin` for standard input)* |
| `State` | `Cell.get`, `Cell.set`, `Cell.update`, `Cell.replace` | No |
| `Async` | `await`, `Task.*`, `Channel`, `Mutex`, `Semaphore` | No |
| `Clock` | `Clock.now_millis`, `Clock.monotonic_nanos`, `Task.sleep` | Target-dependent *(clock reads default to allowed on interpreter where `"clock": false` denies them; Native, WASI, and Wasm-GC require explicit `"clock": true` for clock reads; `Task.sleep` is bounded independently by `timeout_ms` and stays allowed even with `"clock": false`)* |
| `Random` | `Random.bytes`, `Uuid.v4` | Yes (`"random": true`) |
| `FileSystem` | `Fs.*`, `std.fs`, file `Io` | Yes (`files`) |
| `Network` | `Http.*`, `Https.*`, `Http2.*`, `Http3.*`, `Tcp.*`, `Udp.*`, `Dns.*`, `WebSocket.*`, `Smtp.*` | Yes (`network`, `listen`, `http_clients`, `tcp_listen`, `tls`, `tls_listen`, `http3`, `dns`, `udp`, `smtp`) |
| `Database` | `Sql.*`, `Db.*`, `std.eventstore` | Yes (`sqlite`, `database`, `databases`, `event_store`) |
| `Environment` | `Env.get`, `Env.list`, `Sys.*` | Yes (`environment`, `system`) |
| `Process` | `Process.*`, `std.process`, `Signal.*` | Yes (`processes`, `spawns`, [`starts`](../process/), `signals`) |
| `Serial` | `Serial.*` | Yes (`serial_ports`) |
| `LLM` | `Ai.*` | Yes (`ai`, `ai_embed`, `ai_rerank`, `ai_stream`, `ai_tools`, plus `network`) |
| `Unsafe` | `C.abs`, `extern "C"`, `Wit.*` | Yes (`c_abs`, `c_functions`, `wit`, `wit_modules`) |

## Polymorphic Effects

<!-- shiki-guide effects: Propagate the effects of a callback -->

A row variable (`effects { | e }`) gives `twice` the effects of its callback. Adding one is pure, so only `main` needs `Console` to print the result.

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

Save this example as `log.shiki` and run `shiki run log.shiki --target native --pipeline core`
with Stage 2. Synchronous handlers use the innermost active binding at the point of
the call, including calls through a function value. Performing the same operation
inside its handler forwards it to the next outer binding. Callback rows such as
`effects { | E }` must resolve at the call site. Native Core keeps shared `Cell`
state in a private record. Its contents must be plain data: scalars, strings, and
arrays, structs or enums built from them. A closure, trait object or nested `Cell`
is rejected, so a cell can never hold itself. To grow a value in a cell, write
`c.update(fn(xs) { xs.push(x) })`. `c.set(c.get().push(x))` copies it each time, because the
cell still holds the value while `push` runs. Task handlers and host substitutions
are outside this synchronous path.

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


## Where execution resumes

When the body of `Ask.handle(body, handler)` calls `Ask(10)`, it pauses at that call. If the handler returns 12, the call evaluates to 12 and the body continues exactly once.

```shiki
effect Ask(x: Int) -> Int

fn body() -> Int effects { Ask, Console } {
  defer { println("body done") }
  Ask(10) + 1
}

fn main() effects { Console } {
  println(Ask.handle(body, fn(x: Int) effects { Console } {
    defer { println("handler done") }
    x + 2
  }))
}
```

This prints `handler done`, `body done`, then `13`. Only the selected binding is hidden while the handler runs, so another call to the same operation forwards to the outer handler. The body's `defer` can still call the operation. You cannot save or explicitly resume the continuation.

Returning a fallback with `return` still resumes the body. If the handler returns `Err`, the body can propagate it with `?`. A trap in the handler skips the rest of the body and runs cleanups in reverse registration order, from the handler through the body to its caller. An `errdefer` runs only when its scope exits with `Err` or a trap.

See [ADR 0280](https://github.com/ks250206/shiki-lang/blob/main/specification/0280-effect-handler-suspension-cleanup-and-stack-switching.md) for the suspension and resumption rules.

## Group related operations

The syntax below needs the distributed CLI, which includes Stage 2.

Operations that belong together, such as reading and writing a value, can form one effect. `Store[T]` takes a type argument, so `Store[Int]` and `Store[String]` are different effects.

```text title="store.shiki"
effect Store[T] {
  fn get() -> T
  fn put(v: T)
}

fn add(n: Int) -> Int effects { Store[Int] } {
  Store[Int].put(Store[Int].get() + n)
  Store[Int].get()
}

fn with_cell[R](start: Int, body: fn() -> R effects { Store[Int] | e }) -> R effects { State | e } {
  let cell = Cell.new(start)
  Store[Int].handle(body, {
    get: fn() effects { State } { cell.get() },
    put: fn(v: Int) effects { State } { cell.set(v) },
  })
}

fn main() effects { Console, State } {
  println(with_cell(40, fn() effects { Store[Int] } { add(2) }))
}
```

```text title="Output"
42
```

`Store[Int].handle` takes one clause for every operation. Leaving out `put`, or naming a clause twice, is an `SHK-E001` error. If your variables have the names of the operations, write `{ get, put }`.

While a clause runs, the handler of the whole group is hidden. A call to `Store[Int].get()` inside the `put` clause reaches the `Store[Int]` handler outside, not the `get` clause beside it. Without an outer handler, the effect remains in the row up to `main`, and the program does not compile.

Group handlers are synchronous only. An effect with one operation is written `effect Ask[T](prompt: String) -> T` and performed as `Ask[Int]("n")`.

## Name a set of effects

`effect group` gives a name to effects that you often declare together:

```text
effect group Audit = { Console, Store[Int] }

fn audited(n: Int) -> Int effects { Audit } {
  println(n)
  add(n)
}
```

The name does not survive in the type of `audited`: it declares `Console` and `Store[Int]`. `shiki.lock`, the SBOM and `shiki add` show the expanded names too, so a dependency that uses a group with `Network` is listed with `Network`.

See [ADR 0398](https://github.com/ks250206/shiki-lang/blob/main/specification/0398-generic-effects-and-effect-groups.md) for the design.
