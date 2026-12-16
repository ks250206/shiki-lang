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

For full operator precedence and grammar details, see [Syntax Quick Reference](../../reference/syntax/).
