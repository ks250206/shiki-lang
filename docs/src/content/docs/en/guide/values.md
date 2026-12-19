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

Effect-free programs within the Core-supported subset run on the Core pipeline (`shiki run --pipeline core`, ADR 0266): each `match`, `is` and `let ... else` becomes a decision tree in Core IR. An enum is tested by one `switch` whose case blocks receive the payload as block parameters, structs and tuples are only read field by field, and `Bool` and integer literals are branches. `shiki build <file> --target core-ir` prints the tree. Or-patterns, ranges, `name @ pattern`, slices and string patterns are not lowered yet; on `--pipeline auto` such programs keep running on the evaluator.

For full operator precedence and grammar details, see [Syntax Quick Reference](../../reference/syntax/).
