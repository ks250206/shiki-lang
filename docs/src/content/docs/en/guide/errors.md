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
