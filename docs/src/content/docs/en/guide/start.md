---
title: First Program
description: Write, check, and run your first Shiki program.
---

Once the ZIP and local dependencies are in place, you can build and run Shiki programs offline without an internet connection or a Rust toolchain (`rustc`, `cargo`, `rustup`). This covers Native, JIT (run only), WASI, WasmGC and JS. The release includes extended standard library providers and typed Serde for Native and WASI.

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

## Return a function

The type `fn(Int) -> Int` describes a function that takes one integer and returns
an integer. Each call to `make_adder` returns a closure that keeps its own value
of `a` after the call ends.

```shiki
fn make_adder(a: Int) -> fn(Int) -> Int {
  fn(b: Int) -> Int { a + b }
}

fn main() effects { Console } {
  let a = 10
  let first = make_adder(a)
  let a = 20
  let second = make_adder(a)
  println(first(1))
  println(second(1))
}
```

```text title="Output"
11
21
```

Binding the name `a` again leaves the value captured by `first` unchanged.
You can also call the returned function immediately with `make_adder(10)(1)`.
