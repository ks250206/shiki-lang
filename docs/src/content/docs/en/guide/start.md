---
title: First Program
description: Write, check, and run your first Shiki program.
---

For full installation and project scaffolding instructions, see [Project Setup & Complete Toolchain Guide](../getting-started/).

Save the following as `hello.shiki`:

```shiki
fn area(radius: F64) -> F64 {
  3.14 * radius * radius
}

fn main() effects { Console } {
  println("Hello, Shiki!")
  println(area(2.0))
}
```

```text title="Output"
Hello, Shiki!
12.56
```

Run it with:

```sh
shiki check hello.shiki
shiki run hello.shiki
```

- Every function is pure by default; printing requires `effects { Console }`.
- The final expression in a block is its return value.
- Numeric conversions are explicit: passing `Int` (`2`) where `F64` (`2.0`) is expected produces a compile-time `SHK-T001` error.
