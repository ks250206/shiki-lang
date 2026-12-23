---
title: Data Types, Invariants & Pattern Matching
description: Structs with default fields and invariants, enums with payloads, generic types, and exhaustive pattern matching in Shiki.
---

## Structs, Defaults & Update Syntax

<span id="一部のフィールドだけ変えた値を作る"></span>

```shiki
struct Config {
  pub host: String = "127.0.0.1",
  pub port: Int = 8080,
  pub tls: Bool = false,
}

enum Shape {
  Circle(F64),
  Rect { width: F64, height: F64 },
}

fn area(s: Shape) -> F64 {
  match s {
    Shape.Circle(r) => 3.14 * r * r,
    Shape.Rect { width, height } => width * height,
  }
}

fn main() effects { Console } {
  let cfg = Config { port: 9000, .. }
  let prod = Config { tls: true, ..cfg }
  println((prod.host, prod.port, prod.tls))
  println((area(Shape.Circle(2.0)), area(Shape.Rect { width: 3.0, height: 4.0 })))
}
```

```text title="Output"
("127.0.0.1", 9000, true)
(12.56, 12)
```

## Updating fields, elements and Map entries

A `let mut` variable accepts assignments to a place inside it: `p.x = v`,
`p.xs[i] += v`, `t.0 = v`. For a `Map`, write a key as the index. `m[k] = v`
inserts or replaces an entry. `m[k] += v` and `m[k] .= push(x)` update an
existing one.

```text title="map-updates.shiki"
struct Shelf { name: String, stock: Map[String, Int] }

fn count(words: Array[String]) -> Map[String, Int] {
  let mut counts: Map[String, Int] = Map.new()
  for w in words { counts = counts.update_or(w, 0, fn(n) { n + 1 }) }
  counts
}

fn main() effects { Console } {
  let mut s = Shelf { name: "A", stock: Map.new() }
  s.stock["pen"] = 3
  let before = s
  s.stock["pen"] += 2
  s.stock["ink"] = 1
  println((before.stock, s.stock))

  let mut lines: Map[String, Array[Int]] = Map.new()
  for (i, w) in ["a", "b", "a"].iter().enumerate() {
    if !lines.contains_key(w) { lines[w] = [] }
    lines[w] .= push(i + 1)
  }
  println((lines, count(["a", "b", "a"])))
}
```

```text
(Map{"pen": 3}, Map{"ink": 1, "pen": 5})
(Map{"a": [1, 3], "b": [2]}, Map{"a": 2, "b": 1})
```

- Assignments that use the old value, such as `+=`, `.=` and `m[k].x = v`, trap
  with `SHK-R007` (`key ... not found in Map`) when the key is absent. Only `=` on
  the last index inserts.
- Read a value with `m.get(k)`. Reading `m[k]` is `SHK-T001`, because a missing key
  is an ordinary case that `Option` makes you handle.
- `update_or(k, init, f)` applies `f` on the first insertion too. `upsert(k, init, f)`
  stores `init` as it is and does not call `f` when the key is absent, so counting with
  `upsert(w, 0, fn(n) { n + 1 })` misses the first word.

Assignments change only the variable. Copies made earlier, like `before` above,
keep their value. See [ADR 0355](https://github.com/ks250206/shiki-lang/blob/main/specification/0355-map-element-update-syntax.md).

## Choosing a decode type

Use `Json.decode[Config](text)?` inside a function returning a compatible
`Result`, or match directly on `Json.decode[Config](text)`. You can omit
`[Config]` when the surrounding code supplies the type. TOML and YAML follow
the same rule. For CSV, specify the row type. `Csv.decode[Row](text)` returns
`Result[Array[Row], String]`, and `Csv.encode[Row](rows)` accepts an array.
Under `--target native --pipeline core`, Stage 2 generates static typed
serializers and deserializers for each concrete type at compile time, matching
the interpreter's field attributes and diagnostics across supported types
(`EnumSet`/`EnumMap` fields and minor wrapper-depth counting differences remain
outside the Core subset).

## Checked Records (`newtype ... where` & `invariant`)

Attach predicates directly to types so invalid states cannot be constructed without passing `Type.try_from(...)`:

```shiki
newtype Port = Int where self >= 1 && self <= 65535

fn main() effects { Console } {
  println(Port.try_from(8080).is_ok())
  println(Port.try_from(0).is_err())
}
```

```text title="Output"
true
true
```

## Parallel array operations

`par_map` preserves input positions and `par_filter` preserves the order of
matches. This pure function returns 20 for `[1, 2, 3, 4]`.

```shiki
fn even_squares(xs: Array[Int]) -> Int {
  let evens = xs.par_filter(fn(x) { x % 2 == 0 })
  evens.par_map(fn(x) { x * x }).par_reduce(0, fn(a, b) { a + b })
}
```

Use a pure function or inline closure. Elements, results and captures
must be reusable and `Send`. No `await` is needed.
The equivalent calls are `Parallel.map(xs, f)`, `Parallel.filter(xs, p)`
and `Parallel.reduce(xs, init, op)`.

Reduction left-folds blocks of 256 items, then combines neighboring
partials in pairs, carrying an odd last item to the next level. It calls
`op(init, root)` once at the end and returns `init` for empty input.
Subtraction and other non-associative operations can differ from a
sequential left fold.

Native executables split inputs of 512 or more elements across worker
threads. For `Int`, `Bool`, `F64`, `F32`, `Complex` and arrays of any
other element type, each worker reads its range of the original array in place
instead of copying it. If a callback updates a captured copy of the input,
that update copies the array, so the caller's array stays unchanged.
Nullable and text columns that come from data frame operations are still
copied per range. With `SHIKI_NATIVE_COUNTS=1`, each split call reports
`parallel_workers=N` and `parallel_input=window input_allocs=0 input_bytes=0`
(or `copy` with the copied allocations and bytes) on stderr
([ADR 0327](https://github.com/ks250206/shiki-lang/blob/main/specification/0327-deterministic-data-parallel-array-operations.md)).
