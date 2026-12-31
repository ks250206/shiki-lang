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

`Config { port: 9000, .. }` fills the other fields with their defaults. If you leave out the `..`, the error names a missing field and tells you how to fix it: `missing field 'host'; it has a default, add '..' to use it` (`SHK-T002`). A field without a default must always be written.

A `match` must cover every case. If you remove the `Shape.Rect` arm, `shiki check`, `shiki lint` and the editor report `SHK-M001` with one missing case, ``missing `Rect { .. }` ``.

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

## Naming the methods of a builder

A method cannot have the name of a field of the same struct (`SHK-T007`).
Fields and methods share one table of names. A field that holds a function is
called directly, as in `c.on_done(3)`. If a method could have the same name,
that expression could mean either of them.

Give the methods that set a value the prefix `with_`. The update syntax keeps
the other settings.

```shiki title="command.shiki"
struct Command { url: String, key: String, on_done: fn(Int) -> Int }

fn get(url: String) -> Command { Command { url, key: "", on_done: fn(n: Int) { n } } }

impl Command {
  fn with_key(self: Self, key: String) -> Command { Command { key, ..self } }
  fn with_done(self: Self, on_done: fn(Int) -> Int) -> Command { Command { on_done, ..self } }
}

fn main() effects { Console } {
  let c = get("/items").with_key("a").with_done(fn(n: Int) { n + 1 })
  let done = c.on_done
  println((c.url, c.key, done(3)))
}
```

```text title="Output"
("/items", "a", 4)
```

## Choosing a decode type

Use `Json.decode[Config](text)?` inside a function returning a compatible
`Result`, or match directly on `Json.decode[Config](text)`. You can omit
`[Config]` when the surrounding code supplies the type. TOML and YAML follow
the same rule. For CSV, specify the row type. `Csv.decode[Row](text)` returns
`Result[Array[Row], String]`, and `Csv.encode[Row](rows)` accepts an array.
Under `--target native --pipeline core`, Stage 2 generates static typed
serializers and deserializers for each concrete type at compile time, matching
the interpreter's field attributes and diagnostics across supported types.
JSON, TOML and YAML encode an `EnumSet[E]` field as an array of variant
names in declaration order. Core and the interpreter may count nested
wrappers slightly differently when checking the depth limit.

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

### Checks the compiler removes

When the surrounding code already proves the condition, the compiler leaves the
check out of the generated code. You write the same code and get the same result.

```shiki
newtype Percent = Int where self >= 0 && self <= 100

fn next(x: Int) -> Result[Percent, String] {
  if 0 <= x && x < 100 {
    Percent.try_from(x + 1)
  } else {
    Percent.try_from(x)
  }
}

fn main() effects { Console } {
  println(next(41).is_ok())
  println(next(-1).is_ok())
}
```

```text title="Output"
true
false
```

`shiki build percent.shiki --target native --explain -o percent` prints one
`SHK-B008` note for each check:

```text
percent.shiki:5:5: note[SHK-B008]: check of 'Percent' elided: proven by contextual linear facts (trap-free)
percent.shiki:7:5: note[SHK-B008]: check of 'Percent' retained: unproven
```

On line 5, `0 <= x && x < 100` puts `x + 1` between 1 and 100, so no check
remains. On line 7, `x` is out of range. The check stays and returns `Err`.

The compiler uses branch conditions and their negations, `requires`, `assert`,
values of other checked types, fields of structs with an `invariant`, integer
literals, `const N: Nat` values and sums such as `x + 1`. It handles addition,
subtraction, multiplication by a constant, and division when the sign of the
divisor is known.

A true condition is not enough: evaluating it must not trap either. With
`newtype Next = Int where self + 1 > 0`, the check stays after `x > 0`, because
`self + 1` overflows for the largest `Int`. The program then stops with
`SHK-R001`, as written. Test `x < 9223372036854775807` as well to remove it.

| After `retained:` | What to do |
| --- | --- |
| `unproven` | Test the condition before the call, or keep the check if you need it |
| `potential Int overflow in predicate` | Bound the value first |
| `potential division by zero or overflow in predicate` | Test that the divisor is positive |
| `non-linear / unsupported expression` | Products of variables and text conditions are never removed |
| `function call in predicate` | Write the condition as an expression |
| `solver budget exceeded` | The condition is too long to prove. The check works as usual |
| `in recursion, …` | Recursive code keeps its checks, so that the call depth does not change |
| `a field can hold a value of any depth, …` | A type with a recursive or function field keeps its checks, so that the value depth does not change |
| `the failure branch uses …` | The check stays because some targets reject that branch |

`unreachable: no path runs this code` marks a check that only the failure of a
removed check could reach. The notes describe native code. Core JS and
`--target interpreter` follow the same rules. The Wasm targets keep every check,
because each function there also tests how much stack is left.

The decision uses neither Z3 nor results of `shiki prove`, and the same source
always gives the same decision. Set `SHIKI_OPT_DISABLE=refinement-elision` to
keep every check. [ADR 0404](https://github.com/ks250206/shiki-lang/blob/main/specification/0404-deterministic-refinement-elision.md) has the full rules.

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

To compute over contiguous ranges, such as the rows of an image, use
`collections.par_flat_map_chunks(count, size, f)` from `std.collections`.
It splits the indices from 0 up to `count` into chunks of `size` and
concatenates the arrays returned by `f(start, end)` in increasing order of
`start`. The number of threads and the order in which they finish do not
change the result. Both bounds are positions in the whole input, and `end`
is exclusive. The last chunk may be shorter than `size`. The returned arrays
may differ in length or be empty.

A `count` or `size` of zero or less is not an error: the result is an empty
array and `f` is never called. Check a computed `size` first. The callback
follows the rules of `par_map`. Pass the name of a pure function or an inline
closure directly. Result elements and captures must be reusable and `Send`.
Captures are copied, so `Sync` is not required. Capturing a `Cell` is
`SHK-T007`. The [module reference](../../reference/std/collections/) has an
example that thresholds an image row by row.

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

## Writing a bidirectional codec in a package

Use Stage 2. Define a public trait and its template together in the library. Supply ordinary implementations for leaf and container types. The [mini-CBOR library](https://github.com/ks250206/shiki-lang/blob/main/crates/shiki-cli/tests/derive_cbor/lib.shiki) uses `Int`, `Option[A]` and `Array[A]`. Its [consumer](https://github.com/ks250206/shiki-lang/blob/main/crates/shiki-cli/tests/derive_cbor/main.shiki) only needs the trait and the generic entry points.

```text
import wire.{CborCodec, encode, decode}

@derive(CborCodec)
struct User { @attr(CborCodec, rename = "id") number: Int }
```

Declare each key and its literal default in the template header. Fields and variants have separate declarations, so the same key can have different defaults.

```text
pub derive CborCodec for T: CborCodec attributes(field rename: String = "", variant rename: String = "") {
  // Implement the trait's pure methods here.
}
```

In the encoder, iterate over `T.fields` and pass `f.get(self)` to a generic helper. The example uses `key(f.name, f.attr.rename)` to fall back to the field name when the override is empty. To decode a map called `fields`, build the record in declaration order.

```text
Ok(construct(comptime for f in T.fields {
  read[f.Type](fields, key(f.name, f.attr.rename))?
}))
```

`f.Type` supplies the declared type, including any type arguments. Lowercase `f.type` gives its source spelling. The helper `read[A: CborCodec]` looks up the key and calls the decoder for `A`. The ordinary `?` operator propagates missing keys and invalid payloads.

For a template covering both shapes, use `by_shape(struct_expression, enum_expression)`. Only the selected expression expands. Encode an enum with `match_variants(self, comptime for v in T.variants { ... })`. Inside each arm, iterate over `v.fields` and encode `f.value`. Use `v.name` or `v.attr.rename` as the tag. To decode, loop over `T.variants`, compare the input tag and return `Ok(construct(comptime for f in v.fields { ... }))` on a match. Unit variants supply no fields. Positional keys start at `"0"`. Named payloads preserve their field names. Return an error if no tag matches.

Keys accept `String`, `Int` and `Bool` literals. Attach them to named fields or variants using the same trait spelling as in `@derive`. The compiler checks placement, type and uniqueness. Keep validation in `try_from` for refined types. The example rejects duplicate field keys and variant tags after renaming, including collisions with unchanged names. It limits integers, ASCII key lengths and container sizes to 0–23. It encodes `None` as null, so nested options cannot distinguish `Some(None)` from `None`. These choices belong to the library. Standard derives and `@serde` remain independent.
