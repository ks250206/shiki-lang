---
title: Zero-Copy Views & local
description: Read parts of arrays and strings without copying through Slice[T] and StrView, and let the type checker prove that a local value never leaves its function or block.
---

Lexers, CSV splitters and search loops read small parts of their input again and again. Creating a new `String` or `Array` with `substring` or `slice` each time adds up to copies and allocations. The views `Slice[T]` and `StrView` are read-only values that share the storage of the original `Array[T]` or `String` and keep only a range. A parameter or binding marked `local` is checked never to leave the scope that declares it, together with every value borrowed from it.

## Creating and Reading Views

<!-- shiki-guide views: Read arrays and strings without copying via Slice and StrView -->

`as_view()` and `as_slice()` view the whole value, `view(lo, hi)` the positions `lo..<hi`. Narrowing, trimming and splitting a view return views too, so no element or character is copied.

```shiki
fn main() effects { Console } {
  let line = "  alpha, beta ,gamma  "
  let v = line.as_view().trim()
  println((v, v.len(), v[0], v.view(0, 5)))
  for part in v.split(",") {
    println(part.trim())
  }
  let xs = [3, 1, 4, 1, 5, 9]
  let s = xs.view(1, 5)
  println((s, s.len(), s[0], s.contains(5)))
  let (head, tail) = s.split_at(2)
  println((head, tail, s.iter().fold(0, fn(acc: Int, x: Int) -> Int { acc + x })))
}
```

```text title="Output"
("alpha, beta ,gamma", 18, 'a', "alpha")
alpha
beta
gamma
([1, 4, 1, 5], 4, 1, true)
([1, 4], [1, 5], 11)
```

- A `StrView` counts characters like a `String`. `len`, `find`, `trim`, `split_once`, `strip_prefix`, `lines`, `split_whitespace` and the other searches return what the `String` method of the same name returns, and accept a `String`, `StrView` or `Char` pattern.
- A `Slice[T]` has `len`, `v[i]`, `get`, `first`, `last`, `contains`, `index_of`, `starts_with`, `ends_with`, `split_at`, `iter` and `for x in v`.
- Only `to_string()` and `to_array()` copy. A view keeps the whole original storage alive, so copy a small part of a large input that you keep for long.
- `view(lo, hi)` out of range traps with `SHK-R007`; `slice(lo, hi)` returns `None`.
- Views print and compare like the original type, and a `StrView` orders like a `String` (`<`, `sorted()`). Views are not `Map`/`Set` keys or data-exchange types, and cannot be sent to tasks or stored in a `Cell`.

## Keeping Values `local`

Write `local name: Type` for a parameter and `let local name = expr` (or `let local mut`) for a binding. The type checker then proves that the value and everything borrowed from it (parts of a view, closures that capture it, structs and tuples that contain it) stay inside the function or block. Values that cannot hold a borrow, such as numbers, `String`, `len()` or `to_string()`, are free to leave.

```shiki
struct Field { name: StrView, value: StrView }

fn parse(local line: StrView) -> Int {
  let local mut total = 0
  for part in line.split(";") {
    match part.split_once("=") {
      Some((k, v)) => {
        let f = Field { name: k.trim(), value: v.trim() }
        total += f.value.to_int().unwrap_or(0)
      },
      None => {},
    }
  }
  total
}

fn main() effects { Console } {
  let local input = "a = 1; b = 20; c = 300".as_view()
  println(parse(input))
}
```

```text title="Output"
321
```

Returning a `local` value, storing it in a variable that is not `local`, or passing it to a parameter that is not `local` is rejected with `SHK-T016`:

```text
fn first(local xs: Slice[Int]) -> Slice[Int] { xs }
```

```text
error[SHK-T016]: local 'xs' cannot be returned from 'first': a local value must not outlive the call
error[SHK-T016]: a value borrowed from local 'v' cannot be stored in 'out', which is not local; declare it with `let local mut out`
error[SHK-T016]: local 'v' is passed to parameter 'v' of 'keep', which is not local; declare it `local v`
error[SHK-T016]: local 't' escapes the block that declares 't'
```

- The result of a call to a user function never borrows its arguments, because a function cannot return its `local` parameters.
- Function values, effect operations, shared values such as `Cell`, and `yield` never receive `local` values. Parameters of `async fn`, `generator fn` and `extern "C" fn` cannot be `local`.
- When a trait method declares a `local` parameter, every implementation must declare it `local` too; calls through bounds and trait objects use the trait's declaration.
- The check is conservative. Fix a rejection by copying with `to_string()`/`to_array()` or by marking the receiving parameter or variable `local`. `local` only adds a check and never changes what a program prints.

`local` is not a reserved word: `let local = 1` and `fn f(local: Int)` keep working.

## Views in `@no_alloc` Functions

Creating, narrowing and trimming views allocates nothing, so views work inside [`@no_alloc` functions](../no-alloc/).

```shiki
@no_alloc
fn count(local text: StrView, c: Char) -> Int {
  let mut n = 0
  for x in text.trim() {
    if x == c { n += 1 }
  }
  n
}

@no_alloc
fn sum(local xs: Slice[Int]) -> Int {
  let mut s = 0
  for x in xs { s += x }
  s
}

fn main() effects { Console } {
  let text = "  banana  "
  let xs = [1, 2, 3, 4, 5]
  println((count(text.as_view(), 'a'), sum(xs.view(1, 4))))
}
```

```text title="Output"
(3, 9)
```

Methods that return an `Option` or an array (`get`, `find`, `split`, ...) still count as allocations. The interpreter, Native AOT, WASI and JavaScript targets print the same results; on Native and WASI, view methods and indexes on local variables run on borrowed values without reference-count traffic. See [ADR 0252](https://github.com/ks250206/shiki-lang/blob/main/specification/0252-local-borrows-and-zero-copy-views.md) for the full rules.

## Views on the Core Pipeline

`shiki run --pipeline core` lowers arrays, strings and views of programs without output to Core IR, verifies them and then runs them. An escaping `local` view is stopped by the type checker (`SHK-T016`) first, so every pipeline reports the same diagnostic. The Core verifier also rejects IR that returns a value borrowed from a `local` parameter, or passes one to a parameter that is not `local`. Out of range, `view(lo, hi)` stops with `SHK-R007` "view lo..<hi out of bounds for length n" at the whole call. Positions count chars, so `"🍎式ABC".view(1, 3)` is `"式A"` (4 bytes). An element assignment `a[i] = v` defines an updated copy, so an alias or a view taken earlier keeps the old elements. Storage is copied only when it is shared. See [ADR 0268](https://github.com/ks250206/shiki-lang/blob/main/specification/0268-core-arrays-strings-and-views.md).

## `affine + invariant` and Direct Synchronous `local` Borrows (Stage 2)

With the Stage 2 compiler, `affine struct` declarations may include `invariant` clauses whose predicates purely observe copyable fields (consuming or referencing non-copy affine fields or performing effects inside an `invariant` is rejected with `SHK-T013` / `SHK-E001`). Calling `T.try_from(...)` always moves ownership of its affine arguments: on `Ok(v)` ownership transfers to `v`, and on `Err(msg)` the moved inputs are dropped and cannot be reused by the caller.

Direct synchronous functions and methods may also take `affine` values by read-only non-moving `local` borrow (`local s: Session` or `local self: Self`), allowing multiple inspections before a final move/consume:

```shiki stage2
affine struct Session {
  id: Int,
  invariant id > 0,
}

fn inspect(local s: Session) -> Int { s.id }
fn consume(s: Session) -> Int { s.id * 10 }

fn main() effects { Console } {
  let s = Session { id: 7 }
  let a = inspect(s)
  let b = inspect(s)
  let c = consume(s)
  println(a + b + c)
}
```
```text title="Output"
84
```

Borrow safety is enforced across the move checker (`SHK-T013`), local escape checker (`SHK-T016`), and Core IR verifier (`LocalEscape`):
- Inside a callee, a borrowed `local` affine parameter may only have copyable fields read or be forwarded to another direct synchronous `local` parameter. Moving out of it, extracting owned (affine) fields, reassigning it, passing it to a non-`local` parameter, or returning/escaping it are all rejected.
- Same-call borrow/consume aliasing conflicts such as `inspect(h, consume(h))` and `pair(consume(h), h)` are rejected.
- Dynamic dispatch (`dyn`), `extern "C"` FFI functions, `@generator`, and `async` functions are excluded from non-moving affine borrows.
- Stage 0-only builds fail closed with `SHK-B002` on `affine struct ... invariant` and `local` affine borrows. See [ADR 0401](https://github.com/ks250206/shiki-lang/blob/main/specification/0401-affine-invariant-local-borrow-result-lint.md).

## Borrowing Outer Handles in Callbacks and `use <-` (Stage 2)

How a parameter is declared promises how its callback is used, and that decides what a closure passed to it may do with `affine` and `linear` values from outside:

| Parameter | What the closure may do |
| --- | --- |
| `f: fn(Int) -> Int` | It cannot use outer handles. |
| `local f: fn(Int) -> Int` | Read-only borrows. The callback does not escape and runs synchronously, any number of times. |
| `local once f: fn() -> Int` | Borrows, and one consumption: the callback runs exactly once. |

The rest of a block after `use x <- f(...)` is such a closure:

```shiki stage2
affine struct Session { id: Int }

fn inspect(local s: Session) -> Int { s.id }
fn close(s: Session) -> Int { s.id * 10 }

fn each(n: Int, local f: fn(Int) -> Int) -> Int { f(n) + f(n + 1) }
fn run(local once f: fn() -> Int) -> Int { f() }

fn main() effects { Console } {
  let s = Session { id: 7 }
  let sum = {
    use x <- each(1)
    inspect(s) + x
  }
  println(sum)
  let last = {
    use <- run()
    close(s)
  }
  println(last)
}
```
```text title="Output"
17
70
```

- The caller keeps ownership of a borrowed handle and can use it after the block. A handle consumed in a `local once` callback is moved once the call returns.
- A `local` parameter cannot be returned, stored or handed to a task, so nothing can call it after the function returns (`SHK-T016`).
- A function with a `local once` parameter must call it exactly once on every path, including `?` and `return`, or pass it directly to another `local once` parameter. Anything else is `SHK-T016`. The parameter needs a name: `local once _` is rejected.
- The callback runs after every argument is evaluated. If the `?` in `run(fn() { close(s) }, step()?)` leaves, `s` is not consumed, so a `linear` `s` is rejected there.
- A closure cannot capture a value with a WIT resource yet (`SHK-B001`). Pass it as an argument.
- Only a closure literal or `use` in a direct call to a synchronous function qualifies. Closures stored in variables, `async` functions, `dyn` methods, `extern "C"` functions and built-in operations such as `Console.capture` or `map` still reject captured handles with `SHK-T013`.
- Stage 0-only builds stop with `SHK-B002`. See [ADR 0405](https://github.com/ks250206/shiki-lang/blob/main/specification/0405-linear-types-and-non-escaping-use-borrow.md).
