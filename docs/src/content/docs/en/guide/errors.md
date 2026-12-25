---
title: Errors, Contracts & Static Verification
description: Handle recoverable failures with Option and Result, propagate errors with ?, enable runtime backtraces, and verify contracts statically with Z3.
---

## `Option`, `Result`, and `?`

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
- `break` and `continue` run only the `defer`s of the blocks inside the loop they leave. A loop body's `defer` runs once per iteration (including `continue` and `break`); a function-level `defer` once when the function exits.
- A trap (`SHK-R001` overflow, `SHK-R002` division by zero, ...) runs every `defer` and `errdefer` in effect in reverse registration order before it reaches the caller. If a cleanup traps while a trap is in flight, only that cleanup is cut short: the rest still run and the first trap is reported, with its original span and backtrace.
- `requires` runs before the body; when it fails, no cleanup of the body runs and the call stops with `SHK-R004`. `ensures` runs after all of the body's cleanups, with `result` bound for every `return`, `?` and tail value.
- A cleanup should not exit with `return`, `?`, or a `break`/`continue` to an outer loop. The checker accepts such a cleanup, but Core lowering rejects it as unsupported (ADR 0269): `--pipeline core` refuses the program and `shiki run --pipeline auto` runs it on the evaluator, whose behaviour for it is not specified. A native build stops with `SHK-B001` under `auto` too.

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

Silently discarding a `Result[T, E]` returned from an effectful call or user-defined function emits a Stage 2 lint warning **`SHK-W011`** (`unused_result`), aligned with `SHK-T015` for pure expressions. Handle the `Result` with `?`, `match`, or a binding, explicitly discard it with `let _ = ...` (or a `Unit`-returning helper such as `ignore(...)`), or suppress a specific statement with `// shiki-allow SHK-W011 <reason>` (or `[lint]` severity settings in `shiki.toml`). See [ADR 0401](https://github.com/ks250206/shiki-lang/blob/main/specification/0401-affine-invariant-local-borrow-result-lint.md).
