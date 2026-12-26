---
title: Traits, Generics, Associated Constants & Blanket Impls
description: Define traits, associated constants, blanket implementations, From/TryFrom generic bounds, standard derives, and dyn Trait objects in Shiki.
---

## Defining a trait

<!-- shiki-guide traits: Require methods on a type -->

A `trait` declares the methods a type must provide. Use `impl` to define them for a specific type. The bound `T: Area` lets `measure` call `area` on any type that implements `Area`.

```shiki
trait Area {
  fn area(self: Self) -> Int
}

struct Rect { width: Int, height: Int }

impl Area for Rect {
  fn area(self: Self) -> Int { self.width * self.height }
}

fn measure[T: Area](shape: T) -> Int { shape.area() }

fn main() effects { Console } {
  println(measure(Rect { width: 6, height: 7 }))
}
```

```text title="Output"
42
```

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

## Deriving a trait from a declaration

With the Stage 2 CLI you can define a template alongside a trait. Here both calls print `Pair/left=A/right=Int`. The compiler expands the template once for the declaration of `Pair[A]`, so the field type keeps its written name `A`.

```text title="labels.shiki"
pub trait Label { fn label(self: Self) -> String }

pub derive Label for T {
  fn label(self: T) -> String {
    let mut result = T.name
    comptime for f in T.fields {
      result += "/" + f.name + "=" + f.type
    }
    result
  }
}

@derive(Label)
struct Pair[A] { left: A, right: Int }

fn main() effects { Console } {
  println(Pair { left: "abc", right: 1 }.label())
  println(Pair { left: 42, right: 2 }.label())
}
```

Put both public declarations in a module named `labels` and use `import labels.{Label}` to bring the trait and its template into another module. You can also write the template below the type that uses it. Helpers come from the template's module. The receiver, field types and defaults come from the annotated type.

Use `import labels as l` and `@derive(l.Label)` to distinguish traits with the same name. Pass every helper argument explicitly in positional order. Templates reject named arguments and omitted defaults. Use `try_from` for structs with invariants and newtypes with a `where` refinement.

- `T.name` gives the type name. `comptime for f in T.fields` visits struct fields in declaration order. Read `f.name`, `f.type` and `f.attributes` as strings. Use `f.get(self)` for the typed value.
- `f.has_default` tells you whether the field declares a default. `f.default` uses that expression or falls back to the field type's `Default`. Both branches of an ordinary `if` undergo type checking.
- `comptime for v in T.variants` visits enum variants. Each has `v.name`, `v.attributes` and a nested `v.fields` list. An inapplicable list is empty.
- Write `derive Label for T: Display + Eq` to require both traits on each type parameter of the target. The generated methods must satisfy the original trait.

Templates can emit only pure methods for this implementation. They cannot inspect byte offsets, `T.size` or `T.align`, run host I/O, generate imports or declarations, or request another derive. The diagnostic points to the argument of `@derive` and notes the template body. A Stage 0-only CLI reports `SHK-B002`.

### Typed reflection for codecs

| Template expression | Meaning |
| --- | --- |
| `f.Type` | The declared field type in a type position, as in `read[f.Type](input)?`. Lowercase `f.type` gives the source spelling. |
| `f.attr.rename`, `v.attr.rename` | A typed field or variant option declared in `attributes(...)`. An omitted key uses the declared literal default. |
| `by_shape(record, enumeration)` | Expand only the expression for the target's shape. A function or local value named `by_shape` in the template's scope takes precedence. |
| `match_variants(self, comptime for v in T.variants { ... })` | Evaluate the subject once and generate one match arm per variant. |
| `f.value` | Read a bound payload field inside a matched variant's `v.fields` loop. |
| `construct(comptime for f in v.fields { ... })` | Build the selected variant. Unit variants need no values. Positional and named fields use declaration order. |

See [Writing a bidirectional codec in a package](../../guide/data/#writing-a-bidirectional-codec-in-a-package) for the attribute syntax, tag selection and error propagation.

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

<span id="型引数ごとにトレイトを実装する"></span>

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

Only the distributed Shiki CLI (Stage 2) accepts these two forms. A build with Stage 0 alone stops with `SHK-B002`, and unsupported routes such as `shiki lint` or `--pipeline legacy` stop with `SHK-B001`; neither runs the program with another meaning. See [ADR 0393](https://github.com/ks250206/shiki-lang/blob/main/specification/0393-trait-orthogonalization.md).

## Objects of a Generic Trait

`dyn Source[Int]` is an object of one instance of a generic trait. The trait can come from any module, as in `dyn m.Source[Int]`, and the same module can also use it as a bound.

```text title="generic-objects.shiki"
trait Named { fn name(self: Self) -> String }
trait Source[T: Eq] {
  fn next(self: Self) -> T
  fn gives(self: Self, x: T) -> Bool { self.next() == x }
}
trait Sensor[T]: Source[T] + Named { fn unit(self: Self) -> String }

struct Thermo { celsius: Int }
struct Label { text: String }
impl Named for Thermo { fn name(self: Self) -> String { "thermo" } }
impl Source[Int] for Thermo { fn next(self: Self) -> Int { self.celsius } }
impl Sensor[Int] for Thermo { fn unit(self: Self) -> String { "C" } }
impl Source[String] for Label { fn next(self: Self) -> String { self.text } }

fn read(s: dyn Source[Int]) -> Int { s.next() }
fn same[T: Eq, S: Source[T]](s: S, x: T) -> Bool { s.gives(x) }

fn main() effects { Console } {
  let sensors: Array[dyn Sensor[Int]] = [Thermo { celsius: 20 }, Thermo { celsius: 25 }]
  for s in sensors { println(s.name() + " " + read(s).to_string() + s.unit()) }
  let label: dyn Source[String] = Label { text: "ok" }
  println(label.gives("ok"))
  println(same(sensors[0], 21))
}
```

```text title="Prints"
thermo 20C
thermo 25C
true
false
```

- `dyn Source[Int]` and `dyn Source[String]` are different types. An object converts to its supertraits with the arguments filled in: `dyn Sensor[Int]` becomes `dyn Source[Int]` or `dyn Named`, never `dyn Source[String]` (`SHK-T001`).
- The arguments must meet the bounds of the trait. `dyn Source[X]` is `SHK-T007` when `X` does not implement `Eq`.
- `+ Send` and `+ Sync` work as for other objects: `dyn Source[Int] + Send` accepts only a value that is `Send`.
- The arguments must be closed. Inside `fn f[T]`, write a bound such as `S: Source[T]` instead of `dyn Source[T]`. An associated type of a parameter, as in `dyn Source[S.Item]`, is not closed either.
- A generic trait whose methods have type parameters of their own, return `Self`, or that has an associated type cannot be an object (`SHK-T007`).
- If an object has two instances of one supertrait, name the one you mean: `Source[Int].next(x)`.

This form, and a supertrait with type arguments, need the distributed Shiki CLI (Stage 2) as described above. See [ADR 0395](https://github.com/ks250206/shiki-lang/blob/main/specification/0395-structural-dyn-generic.md).
