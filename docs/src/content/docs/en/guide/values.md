---
title: Values, Types, Expressions & Functions
description: Primitive types, fixed-width integers and floats, immutability, control flow, pipelines, functions, and closures in Shiki.
---

## Primitive & Fixed-Width Types

| Type | Description | Example |
| :--- | :--- | :--- |
| `Int` | 64-bit signed integer (overflow-checked) | `42`, `1_000_000`, `0xff` |
| `I8`, `I16`, `I32`, `I128` | Signed fixed-width integers | `12i8`, `-300i16`, `100i128` |
| `U8`, `U16`, `U32`, `U64`, `U128` | Unsigned fixed-width integers | `255u8`, `4096u32` |
| `F64` | 64-bit IEEE-754 float | `3.14`, `1.5e-3` |
| `F16`, `BF16`, `F32` | Narrow IEEE/Brain floats | `1.5f32`, `0.5f16` |
| `Bool` | Boolean | `true`, `false` |
| `Char` | Unicode scalar value | `'a'`, `'式'` |
| `String` | Immutable UTF-8 string | `"hello"`, `r#"raw"#` |
| `Unit` | Empty tuple / void value | `()` |

## Bindings, Expressions, Functions & Pipelines

<!-- shiki-guide values: Bindings, expressions, functions, and pipelines -->

Everything is an expression. `let` bindings are immutable by default; opt into local rebinding with `let mut`.

```shiki
fn double(x: Int) -> Int { x * 2 }

fn classify(n: Int) -> String {
  if n > 0 { "positive" } else if n < 0 { "negative" } else { "zero" }
}

fn main() effects { Console } {
  let base = 21
  let result = base |> double()
  let add_one = fn(x: Int) -> Int { x + 1 }
  println((result, add_one(result), classify(result)))
}
```

```text title="Output"
(42, 43, "positive")
```

## Generic functions

<!-- shiki-guide generics: Reuse a function across types -->

Declare a type parameter after the function name with `[T]`. Each call to `first` infers its own type for `T`. Both arguments in that call must have the same type.

```shiki
fn first[T](a: T, b: T) -> T { a }

fn main() effects { Console } {
  println(first(1, 2))
  println(first("spring", "summer"))
}
```

```text title="Output"
1
spring
```

## Slices, Spreads and Swaps

A range in brackets copies part of an array or a string. Leave out one end to start at the beginning or to stop at the end. `..xs` in an array literal inserts the elements of `xs`. A list of places in parentheses assigns to all of them at once.

```text title="slices.shiki"
fn main() effects { Console } {
  let mut xs = [10, 20, 30, 40]
  println((xs[1..<3], xs[1..], xs[..<2], xs[..=2]))
  println([0, ..xs[2..], 50])
  (xs[0], xs[3]) = (xs[3], xs[0])
  println(xs)
}
```

```text title="Output"
([20, 30], [20, 30, 40], [10, 20], [10, 20, 30])
[0, 30, 40, 50]
[40, 20, 30, 10]
```

- An upper end always says whether it is included: `..<` or `..=`. `xs[1..3]`, `xs[..]` and a range without an end outside brackets are syntax errors (`SHK-P001`). A range outside the value stops with `SHK-R003`.
- `..e` needs an `Array[T]`, so call `collect()` on an iterator first. The elements are evaluated from left to right and the result is allocated once. A `const` cannot contain a spread (`SHK-C001`).
- A simultaneous assignment evaluates the indices on the left, then the whole right side, and then writes from left to right. An index out of bounds stops with `SHK-R007` before anything changes. Swapping two elements does not copy an array that has no other owner.
- The targets are `let mut` variables, their fields and their elements. The right side is a tuple of the same length (`SHK-T001` otherwise). The same variable or field cannot appear twice (`SHK-N002`). Nested groups and `(a, b) += ...` are not allowed.

## Pattern Matching and Guard Order

`match` evaluates its scrutinee exactly once, then tries the arms from top to bottom. A guard (`pattern if condition`) runs only after its pattern matched and bound its names; when it is false, matching continues with the arms below on the values already taken apart. A guard below the chosen arm never runs, so it cannot trap; a guard that is reached and traps reports its own span.

```shiki
struct Point { x: Int, y: Int }
enum Shape { Dot, Circle(Int), Rect { w: Int, h: Int } }

fn size(s: Shape, k: Int) -> Int {
  match s {
    .Dot => 0,
    .Circle(r) if r > 100 => -1,
    .Circle(r) if r / k > 2 => r,
    Shape.Circle(r) => 2 * r,
    Rect { w, h: 0 } => w,
    Rect { w, h } => w * h,
  }
}

fn main() effects { Console } {
  let Point { x, y } = Point { x: 2, y: 3 }
  println((size(.Circle(200), 0), size(.Circle(9), 1), size(Shape.Rect { w: x, h: y }, 0)))
  let o: Option[Int] = Some(1)
  println(o is Some(1))
}
```

```text title="Output"
(-1, 9, 6)
true
```

Within the supported subset, `shiki run --pipeline core` lowers `match`, `is` and `let ... else` to decision trees in Core IR (ADRs 0266 and 0428). An enum is tested by one `switch` whose case blocks receive the payload as block parameters, structs and tuples are only read field by field, and `Bool` and integer literals are branches.

You can nest or-patterns such as `Some(1 | 2) | None`. Each alternative must bind the same names with the same types. The first matching alternative supplies the bindings for the guard. If the guard is false, execution continues with the next arm. Use `shiki build <file> --target core-ir` to inspect the tree. For patterns outside the Core subset, including ranges, `name @ pattern`, slices and string prefixes, `--pipeline auto` can use the evaluator.

For full operator precedence and grammar details, see [Syntax Quick Reference](../../reference/syntax/).
