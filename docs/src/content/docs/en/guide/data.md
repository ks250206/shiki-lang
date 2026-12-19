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

## Choosing a decode type

Use `Json.decode[Config](text)?` inside a function returning a compatible
`Result`, or match directly on `Json.decode[Config](text)`. You can omit
`[Config]` when the surrounding code supplies the type. TOML and YAML follow
the same rule. For CSV, specify the row type. `Csv.decode[Row](text)` returns
`Result[Array[Row], String]`, and `Csv.encode[Row](rows)` accepts an array.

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
