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

## Bounds on Trait and Method Type Parameters

The type parameters of a trait (`trait Holder[T: Eq]`) and of its methods (`fn map[U: Clone]`) take bounds, including several joined with `+` and generic ones such as `U: Conv[T]`. A default body may use only what the declared bounds provide.

```text title="trait-bounds.shiki"
trait Clone { fn clone(self: Self) -> Self }
impl Clone for Int { fn clone(self: Self) -> Self { self } }

trait Mapper {
  fn map[U: Clone](self: Self, x: U) -> U
  fn both[U: Clone + Eq](self: Self, x: U) -> Bool { self.map(x) == x.clone() }
}
trait Holder[T: Eq] {
  fn item(self: Self) -> T
  fn holds(self: Self, x: T) -> Bool { self.item() == x }
}

struct Cup { v: Int }
impl Mapper for Cup { fn map[U: Clone](self: Self, x: U) -> U { x.clone() } }
impl Holder[Int] for Cup { fn item(self: Self) -> Int { self.v } }

fn main() effects { Console } {
  let c = Cup { v: 3 }
  println(c.both(5).to_string())
  println(c.holds(3).to_string())
}
```

```text title="Prints"
true
true
```

- A call whose type argument does not meet the bound is `SHK-T007`, both directly and through a bound such as `T: Mapper`.
- In `impl Holder[X] for P` and in a bound `H: Holder[X]`, `X` must implement `Eq`.
- A method of an impl must not require more than the trait declares. It may require less.

## Implementing a Trait for Certain Type Arguments

`impl Tag for Box[Int]` implements a trait for one instance of a generic type. Patterns such as `Box[Array[T]]` and `Pair[A, A]` work too. A call selects the impl that matches the type of the value, and `self` in an inherited default body has that type.

```text title="specialized-impls.shiki"
trait Tag {
  fn tag(self: Self) -> String
  fn twice(self: Self) -> String { self.tag() + self.tag() }
}
struct Box[T] { v: T }

impl Tag for Box[Int] { fn tag(self: Self) -> String { "n" + self.v.to_string() } }
impl Tag for Box[String] { fn tag(self: Self) -> String { self.v } }
impl[T: Tag] Tag for Box[Box[T]] { fn tag(self: Self) -> String { "[" + self.v.v.tag() + "]" } }

fn show[T: Tag](x: T) -> String { x.twice() }

fn main() effects { Console } {
  println(show(Box { v: 1 }))
  println(show(Box { v: "ab" }))
  println(Box { v: Box { v: Box { v: 2 } } }.tag())
}
```

```text title="Prints"
n1n1
abab
[n2]
```

- At most one impl may match a type. `impl[T] Tag for Box[T]` and `impl Tag for Box[Int]` overlap, so they are `SHK-T007` in any order and whatever bounds they have. **No impl takes priority over another**, not even a more specific one. `Pair[A, Int]` and `Pair[B, String]` do not overlap and can coexist.
- **Orphan rule**: the trait or the type must be declared in the module of the impl. For a specialized receiver, the types among its arguments count as well: with `Tag` and `Box` from another module, `impl Tag for Box[Local]` is allowed and `impl Tag for Box[Int]` is not.
- The receiver must name the type itself, not an alias of it.

Only the distributed Shiki CLI (Stage 2) accepts these two forms. A build with Stage 0 alone stops with `SHK-B002`, and unsupported routes such as `shiki lint` or `--pipeline legacy` stop with `SHK-B001`; neither runs the program with another meaning. See [ADR 0391](https://github.com/ks250206/shiki-lang/blob/main/specification/0391-trait-orthogonalization.md).
