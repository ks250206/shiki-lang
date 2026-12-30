---
title: Errors, Contracts & Static Verification
description: Handle recoverable failures with Option and Result, propagate errors with ?, enable runtime backtraces, and verify contracts statically with Z3.
---

## `Option`, `Result`, and `?`

<!-- shiki-guide errors: Propagate recoverable failures with Result and ? -->

Shiki has no null values and no unchecked exceptions. Recoverable failures use `Result[T, E]` and `Option[T]`, propagating cleanly with `?` (which converts error types via `From`):

```shiki
fn divide(a: Int, b: Int) -> Result[Int, String] {
  if b == 0 { return Err("division by zero") }
  Ok(a / b)
}

fn pipeline(x: Int) -> Result[Int, String] {
  let q = divide(100, x)?
  Ok(q + 1)
}

fn main() effects { Console } {
  println((pipeline(4), pipeline(0)))
}
```

```text title="Output"
(Ok(26), Err("division by zero"))
```

Both `Option` and `Result` provide combinators across all targets (interpreter, native, wasm, js): `map`, `and_then`, `and`, `or`, `or_else`, `map_or`, `map_or_else`, `unwrap_or`, `unwrap_or_else`, `unwrap_or_default` (for `T: Default`), `iter`, `unwrap`/`expect`, plus `flatten` and `transpose` on nested shapes (`Option[Option[T]]`, `Result[Result[T, E], E]`, `Option[Result[T, E]]`, `Result[Option[T], E]`). `Option` also provides `filter`, `ok_or`/`ok_or_else`, `xor`, and `zip`; `Result` also provides `map_err`, `ok`/`err`, and `unwrap_err`/`expect_err`. On iterators of `Option`/`Result`, `.flatten()` yields only `Some`/`Ok` values and `.try_collect()` short-circuits on the first `None`/`Err`.

## Runtime Trap Backtraces (`SHIKI_BACKTRACE`)

Unrecoverable traps (`SHK-R001` overflow, `SHK-R002` division by zero, `SHK-R003` assertion failure, `SHK-R005` recursion depth, `SHK-R012` panic) report their exact source span and — when running in a terminal or with `SHIKI_BACKTRACE=1` — a complete call stack (including dependency aliases, methods, associated constants, closures, and async tasks) in both text and `--format json`.

## Design by Contract & Z3 Proofs (`shiki prove`)

<!-- shiki-guide contracts: Check conditions on entry and return -->

`requires` checks the inputs before the body runs. On a normal return, `ensures` checks the value named `result`. Here the caller supplies ordered bounds and `clamp` keeps the result between them.

```shiki
fn clamp(x: Int, lo: Int, hi: Int) -> Int
  requires lo <= hi
  ensures result >= lo && result <= hi
{
  if x < lo { lo } else if x > hi { hi } else { x }
}

fn main() effects { Console } {
  println((clamp(-5, 0, 10), clamp(4, 0, 10), clamp(25, 0, 10)))
}
```

```text title="Output"
(0, 4, 10)
```

Run `shiki prove file.shiki` (with Z3 or cvc5 installed) to mathematically prove `requires`/`ensures`/`invariant`/`decreases` contracts before running.

## Optional Chaining (`?.`), Nullish Coalescing (`??`), and `errdefer`

On `Option[T]`, `?.` flattens nested options safely and `??` lazily evaluates its fallback only on `None`. For transactional cleanup, `errdefer { ... }` shares the LIFO stack with `defer { ... }` and runs only when the block exits via `Err(...)` (including `?`), a trap, or async cancellation.

```shiki
struct Profile { name: Option[String] }
struct User { profile: Option[Profile] }

fn step(fail: Bool) -> Result[Int, String] effects { Console } {
  defer { println("always") }
  errdefer { println("rollback") }
  if fail { return Err("failed") }
  Ok(7)
}

fn main() effects { Console } {
  let u = User { profile: Some(Profile { name: Some("shiki") }) }
  let empty = User { profile: None }
  println(u.profile?.name ?? "guest")
  println(empty.profile?.name ?? "guest")
  println(step(false))
  println(step(true))
}
```

```text title="Output"
shiki
guest
always
Ok(7)
rollback
always
Err("failed")
```

## Cleanup Order and Count at Every Exit

`defer` and `errdefer` share one stack per block, in registration order. Leaving blocks runs the blocks being left from the innermost outwards, each stack in reverse order, and every cleanup runs at most once per exit:

- Falling out of a block runs its `defer`s, and its `errdefer`s only when the block's value is an `Err(...)`. An inner block that exited normally never runs its `errdefer`, even if the function later returns an `Err`.
- `return v` and a `?` early return run the cleanups of every enclosing block of the function, the `errdefer`s when `v` is an `Err(...)`: `?` returning `None` runs none of them and `?` returning `Err(e)` always does.
- `Err` is decided by the name of the variant. `errdefer` also runs for a value of your own enum if its variant is called `Err`.
- `break` and `continue` run only the `defer`s of the blocks inside the loop they leave. A loop body's `defer` runs once per iteration (including `continue` and `break`); a function-level `defer` once when the function exits.
- A trap (`SHK-R001` overflow, `SHK-R002` division by zero, ...) runs every `defer` and `errdefer` in effect in reverse registration order before it reaches the caller. If a cleanup traps while a trap is in flight, only that cleanup is cut short: the rest still run and the first trap is reported, with its original span and backtrace.
- `requires` runs before the body; when it fails, no cleanup of the body runs and the call stops with `SHK-R004`. `ensures` runs after all of the body's cleanups, with `result` bound for every `return`, `?` and tail value.
- A cleanup should not exit with `return`, `?`, or a `break`/`continue` to an outer loop. The checker accepts such a cleanup, but Core lowering rejects it as unsupported (ADR 0269): `--pipeline core` refuses the program and `shiki run --pipeline auto` runs it on the evaluator, whose behaviour for it is not specified. A native build stops with `SHK-B001` under `auto` too. In a program with [`linear` types](#linear-types-cleanup-you-cannot-forget-stage-2) or `local once` callbacks, the checker rejects it with `SHK-T013`.

```shiki
fn step(n: Int) -> Result[Int, Int] effects { Console } {
  defer { println(1) }
  errdefer { println(2) }
  for i in 0..<3 {
    defer { println(10 + i) }
    if i == n { return Err(i) }
  }
  Ok(n)
}

fn main() effects { Console } {
  println(match step(1) { Ok(v) => v, Err(e) => 0 - e })
  println(match step(5) { Ok(v) => v, Err(e) => 0 - e })
}
```

```text title="Output"
10
11
2
1
-1
10
11
12
1
5
```

The example prints only `Int`s, so it also runs with `--pipeline core`, which runs these rules as Core IR with every exit expanded ([ADR 0269](https://github.com/ks250206/shiki-lang/blob/main/specification/0269-unified-early-exits-cleanup-and-postconditions.md)); the cleanups a trap runs are explicit per-block handlers (`unwind bN`), visible with `shiki build file.shiki --target core-ir`.

## Discarded `Result` Warning (`SHK-W011`)

Silently discarding a `Result[T, E]` returned from an effectful call or user-defined function emits a Stage 2 lint warning **`SHK-W011`** (`unused_result`), aligned with `SHK-T015` for pure expressions. Handle the `Result` with `?`, `match`, or a binding, explicitly discard it with `let _ = ...` (or a `Unit`-returning helper such as `ignore(...)`; a discarded `Task.sleep` is `SHK-W012` instead, with or without `let _ =`), or suppress a specific statement with `// shiki-allow SHK-W011 <reason>` (or `[lint]` severity settings in `shiki.toml`). See [ADR 0401](https://github.com/ks250206/shiki-lang/blob/main/specification/0401-affine-invariant-local-borrow-result-lint.md).

## `linear` Types: Cleanup You Cannot Forget (Stage 2)

An `affine` value can be dropped without being used. A `linear struct` or `linear enum` value must be consumed exactly once on every path, so a forgotten commit or a handle that is never closed is a type error:

```shiki stage2
linear struct Tx { id: Int }

fn begin(id: Int) -> Tx { Tx { id } }
fn finish(tx: Tx) -> Unit effects { Console } {
  let Tx { id } = tx
  println(f"finish {id}")
}
fn rollback(tx: Tx) -> Unit effects { Console } {
  let Tx { id } = tx
  println(f"rollback {id}")
}
fn commit(tx: Tx) -> Int effects { Console } {
  let Tx { id } = tx
  println(f"commit {id}")
  id
}
fn step(n: Int) -> Result[Int, String] {
  if n > 0 { Ok(n) } else { Err("step failed") }
}

fn always(n: Int) -> Result[Int, String] effects { Console } {
  let tx = begin(1)
  defer { finish(tx) }
  let a = step(n)?
  Ok(a + tx.id)
}

fn transaction(n: Int) -> Result[Int, String] effects { Console } {
  let tx = begin(2)
  errdefer { rollback(tx) }
  let _ = step(n)?
  Ok(commit(tx))
}

fn main() effects { Console } {
  println(always(1))
  println(always(0))
  println(transaction(1))
  println(transaction(0))
}
```
```text title="Output"
finish 1
Ok(2)
finish 1
Err("step failed")
commit 2
Ok(2)
rollback 2
Err("step failed")
```

The checker follows each exit and counts cleanups together with the body. `defer` consumes on every exit. `errdefer` consumes only when the exit carries an `Err`:

| Exit | `defer` | `errdefer` |
| --- | --- | --- |
| The block or `return` gives `Err(e)` | runs | runs |
| `?` on a `Result` that is `Err(e)` | runs | runs |
| The block or `return` gives `Ok(v)`, `Some(v)` or `None` | runs | does not run |
| `?` on an `Option` that is `None` | runs | does not run |
| `break` or `continue` | runs | does not run |

`None` is not a failure for `errdefer`. In a function that returns an `Option`, a value that only `errdefer` consumes is still unconsumed when `?` leaves with `None`, so it is rejected. Use `defer` there.

In `transaction`, only `commit` consumes `tx` on success and only `rollback` on failure. These are all rejected with `SHK-T013`:

- dropping a value: leaving the scope, `let _ = tx`, `begin(1);`, a `_` arm in `match`, or assigning over an unconsumed `let mut`
- consuming in only one branch, or leaving with `?`, `return`, `break` or `continue` before the value is consumed
- consuming only in `errdefer` when the function can return `Ok`
- consuming twice: in `defer` and again in the body, or in both `defer` and `errdefer`
- leaving a `defer` or `errdefer` block with `return` or `?`, which would replace the exit that runs it
- consuming inside a `lemma` call or an `assert` that uses a function declared with `ghost fn`, because those are erased and never run
- consuming through `?.`, as in `Some(tx)?.close()`, because `None` skips the call; use `match`

Some details to know:

- Destructuring (`let Tx { id } = tx`, or `match`) is what finally consumes a value. Reading `tx.id` does not.
- An `affine struct`, tuple, `Option` or `Result` that contains a `linear` value is itself linear. A plain `struct` cannot hold one.
- After `errdefer { rollback(tx) }`, a block cannot end with a `commit(tx)` that returns a `Result`: if it returned an `Err`, `rollback` would consume `tx` a second time. When a commit can fail, handle the earlier failures with `match` and call `rollback(tx)` there instead of using `errdefer`.
- This version does not guarantee consumption when an async task is cancelled or a trap such as `panic` cuts the function short.
- Stage 0-only builds stop with `SHK-B002`. See [ADR 0405](https://github.com/ks250206/shiki-lang/blob/main/specification/0405-linear-types-and-non-escaping-use-borrow.md).

## `affine newtype`, `linear newtype`, and `Oneshot[T]` (Stage 2)

For single-value nominal wrappers that obey `affine` (at most once) or `linear` (exactly once) ownership rules, write `affine newtype` or `linear newtype` (with optional `pub`, generics `[T]`, and `where self ...` predicates):

```shiki stage2
pub affine newtype Nonce = String where self.len() > 0
pub linear newtype Token[T] = T

fn main() effects { Console } {
  match Nonce.try_from("abc-123") {
    Ok(n) => println(n.value()),
    Err(e) => println(e),
  }
  let tok = Token(42)
  println(tok.value())
}
```
```text title="Output"
abc-123
42
```

- Without `where`, the constructor `Token(v)` is generated; with `where`, only `Nonce.try_from(v) -> Result[Nonce, String]` is generated.
- The generated `.value()` method (and pattern destructuring `let Nonce(s) = n`) consumes the wrapper and returns the inner value. Reusing it fails with `SHK-T013`, and dropping a `linear newtype` without consuming it also fails with `SHK-T013`.
- For ad-hoc one-shot wrappers without declaring a new type, use the standard prelude types `Oneshot[T]` (`affine`) and `MustConsume[T]` (`linear`, also available via `import std.oneshot`):

```shiki stage2
fn main() effects { Console } {
  let one = Oneshot(21).map(fn(x: Int) -> Int { x * 2 })
  println(one.take())

  let must = MustConsume("committed")
  println(must.take())
}
```
```text title="Output"
42
committed
```

- Construct with `Oneshot(v)` / `MustConsume(v)`, consume once with `.take()` (or `.into_inner()`, `.value()`, or `let Oneshot(x) = o`), or transform with `.map(f)` (takes a pure function `f: fn(T) -> U` with a copyable return type `U`). The linear wrapper is named `MustConsume[T]` to avoid colliding with the built-in `Linear.*` linear algebra namespace. See [ADR 0409](https://github.com/ks250206/shiki-lang/blob/main/specification/0409-affine-linear-newtype-and-oneshot.md).
