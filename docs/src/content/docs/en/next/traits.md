---
title: Traits, Generics, Associated Constants & Blanket Impls
description: Define traits, associated constants, blanket implementations, From/TryFrom generic bounds, standard derives, and dyn Trait objects in Shiki.
---

## Traits, Associated Constants & Blanket Impls

Shiki supports user-defined traits, supertraits, associated types, **associated constants**, **blanket implementations** (`impl[T: Bound] Trait for T`), and object-safe `dyn Trait` dispatch across Interpreter, Native, WASM, and JavaScript.

```shiki
trait Show {
  fn show(self: Self) -> String
}

trait Banner {
  fn banner(self: Self) -> String
}

impl[T: Show] Banner for T {
  fn banner(self: Self) -> String {
    "[" + self.show() + "]"
  }
}

trait Bounded {
  const MAX: Int
}

struct Score {
  pub value: Int,
}

impl Show for Score {
  fn show(self: Self) -> String { "Score(" + self.value.to_string() + ")" }
}

impl Bounded for Score {
  const MAX: Int = 100
}

fn clamp_max[T: Bounded](x: Int) -> Int {
  if x > T.MAX { T.MAX } else { x }
}

fn main() effects { Console } {
  let s = Score { value: clamp_max[Score](150) }
  println((s.banner(), Score.MAX))
}
```

```text title="Output"
("[Score(100)]", 100)
```

## Generic `From[T]` / `TryFrom[T]` Bounds & `?` Auto-Conversion

Functions can abstract over error or value conversions with `From[S]` and `TryFrom[S, Error = E]` bounds, including automatic `?` error conversion:

```shiki
struct AppErr {
  pub msg: String,
}

impl From[String] for AppErr {
  fn from(s: String) -> AppErr { AppErr { msg: s } }
}

fn parse_pos[E: From[String]](raw: String) -> Result[Int, E] {
  match raw.to_int() {
    Some(n) if n > 0 => Ok(n),
    _ => Err(E.from("expected positive int: " + raw)),
  }
}

fn run_calc() -> Result[Int, AppErr] {
  let a = parse_pos[AppErr]("12")?
  Ok(a * 2)
}

fn main() effects { Console } {
  println(run_calc())
}
```

```text title="Output"
Ok(24)
```

## Standard Traits & `@derive`

- Built-in derivable traits: `@derive(Eq, Hash, Ord, Display, Default)`
- Built-in conversion & operator traits: `From[T]`, `TryFrom[T]`, `Parse`, `Add`, `Sub`, `Mul`, `Div`, `Rem`, `Neg`, `Index[Idx]`, `Iterator`, `Codec` (structural for `Json`/`Toml`/`Yaml`), `Send`, `Sync`.
- Local source traits can also be implemented directly for built-in types (`impl Show for Int`, `impl[T: Show] Show for Array[T]`, tuples, `Option`, `Result`, `Map`, `Set`).
