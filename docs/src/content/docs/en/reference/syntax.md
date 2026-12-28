---
title: Syntax Quick Reference
description: Concise reference for declarations, types, collections, generics, traits, async concurrency, expressions, patterns, and contracts in Shiki Edition 2026.
---

## Declarations & Bindings

| Syntax | Purpose |
| :--- | :--- |
| `module a.b` | Module header at the top of a source file |
| `import std.http`, `import std.numpy as np` | Import a module (optionally with an alias) |
| `import a.b.{X, y}` / `pub import a.b.{X}` | Selective import and re-export ([Packages & Modules](../../next/packages/)) |
| *(private)*, `pub(pkg)`, `pub` | Module-private, package-internal, and public visibility |
| `fn inc(x: Int) -> Int { x + 1 }` | [Function declaration](../../guide/values/#bindings-expressions-functions--pipelines) |
| `fn main() effects { Console } { ... }` | Entry point declaring required effects |
| `let x = 42` / `let mut x: Int = 0` | Immutable type-inferred binding and explicitly typed mutable binding |
| `fn len(local v: StrView) -> Int`, `let local w = v.trim()` | [Non-escaping `local` parameters and bindings](../../guide/local-views/#keeping-values-local) |
| `xs.as_slice()`, `xs.view(1, 3)`, `s.as_view()`, `Slice[T]`, `StrView` | [Zero-copy array and string views](../../guide/local-views/) |
| `pub const MAX: Int = 4 * 256` | Compile-time constant |
| `const PRIMES: Array[Int] = [2, 3, 5, 7]` | Constant array |
| `pub(pkg) macro twice(x: Int) -> Int { x + x }` | Typed compile-time macro |
| `struct Point { pub x: F64 = 0.0, y: F64 }` | [Struct with optional visibility and field defaults](../../guide/data/#structs-defaults--update-syntax) |
| `Point { x, y }`, `Point { x: 1.0, .. }` | Field shorthand and default-filled struct literal |
| `struct Pixel(Int, Int)` / `struct Marker` | Tuple struct and unit struct |
| `newtype Port = Int where self >= 1 && self <= 65535` | [Refined nominal newtype with checked `try_from`](../../guide/data/#checked-records-newtype--where--invariant) |
| `affine struct Token { id: Int }`, `affine enum Slot[T] { Full(T), Vacant }` | Move-at-most-once affine handles |
| `linear struct Tx { id: Int }`, `linear enum` | [Must-consume-exactly-once `linear` types](../../guide/errors/#linear-types-cleanup-you-cannot-forget-stage-2) (Stage 2) |
| `affine newtype Nonce = String where self.len() > 0`, `linear newtype Token[T] = T`, `Oneshot[T]`, `MustConsume[T]` | [One-shot / must-consume newtypes and prelude wrappers](../../guide/errors/#affine-newtype-linear-newtype-and-oneshott-stage-2) (Stage 2) |
| `fn run(local f: fn(Int) -> Int)`, `fn run(local once f: fn() -> Int) -> Int` | [Borrowing callbacks and exactly-once `local once` callbacks](../../guide/local-views/#borrowing-outer-handles-in-callbacks-and-use---stage-2) (Stage 2) |
| `enum Color { Red, Green, Blue }` | Fieldless enum |
| `enum Shape { Rect { w: F64, h: F64 }, Empty }` | Enum with named-field and unit variants |
| `@derive(Eq, Hash, Ord, Default, Display)` | [Auto-derive standard traits](../../next/traits/#standard-traits--derive) |
| `pub derive Label for T { ... }` | [Define a custom `derive` template](../../next/traits/#deriving-a-trait-from-a-declaration) |
| `@command(name = "app") struct Args { @arg(short = "n", long = "times") n: Int }` | Declarative typed CLI schema (`import std.cli as cli` and `await cli.parse[Args]()?`; supports `@arg(positional)`, `@arg(subcommand)`, `@arg(count)`) |
| `generator fn squares(n: Int) -> Iterator[Int] { for i in 1..=n { yield i * i } }` | Generator function producing a lazy `Iterator[T]` via `yield` |
| `effect Log(msg: String)` | Custom algebraic effect operation |
| `@test`, `@test(cases = [...], timeout_ms = 500, snapshot)` | Unit, parameterized, timed, and snapshot tests |
| `@describe("group") { ... }`, `@before_each`, `@after_each` | Test suites and lifecycle hooks |

`String.len()` counts Unicode scalar values and `String.byte_len()` counts UTF-8 bytes. See [Strings & Text](../../guide/text/) and [Edition 2026 Compatibility](../compatibility/).

## Async, Collections, Generics & Traits

| Syntax | Purpose |
| :--- | :--- |
| `async fn f() effects { Async } { ... }`, `await task` | [Asynchronous functions and awaiting tasks](../../guide/async/) |
| `await Task.join(f(), g())` | Wait for two same-typed tasks concurrently |
| `await Task.select(f(), g())` | Race two tasks: prefers the earliest immediately completing branch by argument order, while waiting branches race to completion ([ADR 0462](https://github.com/ks250206/shiki-lang/blob/main/specification/0462-select-order.md)) |
| `let (a, b) = await Task.zip(f(), g())` | Wait for two differently typed tasks as a tuple |
| `await Task.all(xs, 4, fn(x) { f(x) })` | [Bounded-concurrency fan-out over an array](../../guide/concurrency/#waiting-for-a-dynamic-number-of-tasks) |
| `await Fs.read_text(path)?` | [Policy-gated I/O with `?` propagation](../../guide/files/) (equivalent to `(await f())?`) |
| `Map.new().insert("k", 1)`, `Map.from([("k", 1)])` | [Ordered persistent key-value map](../../next/collections/) |
| `Set.new().insert(3)`, `Set.from([1, 2, 3])` | [Ordered persistent set](../../next/collections/) |
| `Deque.new().push_back(1)`, `BinaryHeap.min_by_key(f)` | [Double-ended queue and priority queue](../../next/collections/) |
| `EnumSet.from_array([Perm.Read])`, `EnumMap { Read: "r", Write: "w", Exec: "x" }` | [Bitset `EnumSet[E]` and total `EnumMap[E, T]` for fieldless enums](../../next/collections/#enum-collections-enumsete-and-enummape-t) |
| `Soa.new()`, `Soa.from_columns(P { x: xs, vx: vs })`, `ps.x`, `ps[i].x = v` | [Columnar struct-of-arrays `Soa[T]`](../../next/collections/#columnar-struct-storage-soat) ([`Soa` API Reference](../std/builtin/Soa/)) |
| `0..<n`, `1..=5`, `'a'..='z'`, `0u8..<10u8` | Half-open and inclusive ranges for integers and `Char` |
| `xs[1..<3]`, `s[0..=2]`, `xs[1..]`, `xs[..<2]`, `xs[..=2]` | [Array and string range slicing](../../guide/values/#slices-spreads-and-swaps) |
| `[0, ..xs, 3]` | Array spread concatenation |
| `(a, b) = (b, a)`, `(xs[i], xs[j]) = (xs[j], xs[i])` | Simultaneous tuple and element swaps |
| `struct Box[T] { value: T }`, `fn id[T](x: T) -> T { x }` | [Generic structs and functions](../../guide/values/#generic-functions) |
| `id[Int](3)`, `b.map[String](f)`, `Pair[U8, String].of(1, "a")` | Explicit type arguments on calls, methods, and associated functions |
| `Batch.try_from[Int]([1, 2])` | Checked constructor on a generic record with `invariant` |
| `@bitfield(U16Be, msb0) struct F { @bits(4) x: U8, ... }`, `@packet struct H { ... }` | Fixed-layout bitfields and network byte-order packets |
| `fn(x: Int) -> Int { x * 2 }`, `fn(x) { x * 2 }` | Explicit and type-inferred closures |
| `fn add((a, b): (Int, Int)) -> Int { a + b }` | Destructuring pattern parameters |
| `fn outer() { fn helper() { ... } ... }` | Local nested function declarations |
| `xs.iter().find(p)`, `xs.iter().try_fold(0, f)`, `xs.iter().take(2).collect()` | Lazy iterator combinators |
| `trait Lim: Base { const MAX: Int; type Item; fn check(self: Self) -> Bool }` | [Traits with supertraits, associated constants, and associated types](../../next/traits/#traits-associated-constants--blanket-impls) |
| `impl Rect { ... }`, `impl Area for Rect { ... }` | Inherent and trait implementations |
| `impl[T] Box[T] { ... }`, `impl Point[F64] { ... }`, `impl Display for Box[Int] { ... }` | [Generic and specialized `impl` blocks](../../next/traits/#implementing-a-trait-for-certain-type-arguments) |
| `impl[T: Show] Banner for T { ... }` | Blanket trait implementation |
| `trait Holder[T: Eq] { fn map[U: Clone](self: Self, x: U) -> U }` | [Bounds on trait and method type parameters](../../next/traits/#bounds-on-trait-and-method-type-parameters) |
| `impl From[Int] for Meters { ... }` | [Conversion traits (`From` / `TryFrom`) integrated with `?`](../../next/traits/#generic-fromt--tryfromt-bounds---auto-conversion) |
| `Named.name(x)`, `Conv[Int].conv(p)` | Disambiguated trait method calls |
| `impl Mul[Vec2] for F64 { type Output = Vec2 ... }` | Operator overloading via traits |
| `"42".parse[Int]()`, `T.default()` | Standard `FromStr` parsing and `Default` construction |
| `let xs: Array[dyn Area] = [Rect { ... }, Square { ... }]` | [Trait object dynamic dispatch (`dyn Trait`)](../../next/traits/#objects-of-a-generic-trait) |
| `let (v, g) = p.value_and_grad(loss)?`, `a.least_squares(b)?`, `samples.fft()?` | [Scientific computing: autodiff, linear algebra, FFT, physical units](../../guide/science/) |
| `let rows: Array[Row] = Csv.decode(text)?`, `Json.encode(v)`, `Json.decode[T](s)?` | Typed zero-boilerplate codecs (`Json`, `Csv`, `Toml`, `Yaml`) |
| `theorem same(n: Nat): n == n by { rfl }` | Dependent equality kernel theorem |

## Expressions & Control Flow

| Syntax | Purpose |
| :--- | :--- |
| `{ let a = 3; a * a }` | Block expression returning its final value |
| `if ok { 1 } else { 0 }` | Conditional expression |
| `while i < 10 { i += 1 }`, `for x in items { ... }` | `while` and `for` loops |
| `if let Some(n) = x { ... }`, `if let Some(x) = a && x > 0 { ... }` | Pattern conditions with optional guards and chained `&& let` |
| `while let Some(n) = xs.get(i) { ... }` | Loop while pattern matches |
| `let n = loop { ... break value }`, `break`, `continue` | Value-returning `loop` and loop control |
| `'outer: for ...`, `break 'outer`, `continue 'outer` | Labeled outer loop jumps |
| `Some(x) => yield x,` | Yielding values from a `match` arm inside a `generator fn` |
| `2 ** 3`, `~x`, `x.count_ones()` | Exponentiation and bitwise operations |
| `let b: U8 = 200`, `42i32`, `1.5f32` | Fixed-width integer and floating-point literals |
| `match x { Some(n) if n > 0 => n, A \| B => 0, _ => -1 }` | Exhaustive `match` with guards and or-patterns |
| `let Some(v) = x else { return }` | Diverging `let ... else` pattern binding |
| `P { x, y: 0, .. }`, `1..=9`, `'a'..='z'`, `[first, ..rest]`, `n @ 1..=9` | Struct, range, slice, and `@`-bound patterns |
| `let (mut a, mut b) = (1, 2)` | Mutable tuple destructuring |
| `"""..."""`, `r"C:\dir"`, `r#"a "b""#` | [Multiline and raw strings](../../guide/text/#multiline-and-raw-strings) |
| `x \|> f(a)`, `x \|> f(a, _, b)` | Pipe operator (`f(x, a)` / `f(a, x, b)`) |
| `.Variant`, `user?.profile?.name ?? "guest"` | Implicit enum dot, optional chaining, and nullish coalescing |
| `0 <= i < n`, `c in 'a'..='z'`, `role in [.Admin, .Editor]` | Chained comparisons and `in` membership |
| `s is .Pending \| .Running`, `"Bearer " .. token` | `is` pattern predicate and string prefix pattern |
| `defer { ... }`, `errdefer { ... }`, `use x <- with_res(arg)` | [Scoped cleanup, error-only cleanup, and callback flattening](../../guide/errors/#optional-chaining--nullish-coalescing--and-errdefer) |
| `comptime { pure_fn(LIMIT) }` | Compile-time evaluation of pure functions and values |
| `p.x`, `p.x = 3`, `s.points[i].y += 1`, `Point { y: 0, ..p }` | [Field access, copy-on-write mutation, and struct update](../../guide/data/#updating-fields-elements-and-map-entries) |

Parenthesize struct literals when used directly as an `if` / `while` condition or `match` scrutinee.

## Errors, Contracts & Verification

| Syntax | Purpose |
| :--- | :--- |
| `Option[T]` (`Some(v)` / `None`) | Optional values without null |
| `Result[T, E]` (`Ok(v)` / `Err(e)`) | Typed recoverable errors |
| `value?` | [Propagate `None` / `Err` (with `From` conversion)](../../guide/errors/#option-result-and-) |
| `?name` | Typed hole for compiler-assisted type inspection (`shiki inspect`) |
| `requires cond`, `ensures cond`, `decreases expr`, `invariant cond` | [Preconditions, postconditions, termination measures, and record/loop invariants](../../guide/errors/#design-by-contract--z3-proofs-shiki-prove) |
| `assert condition` | Runtime assertion |
| `ghost fn sum_to(n: Int) -> Int`, `lemma fn append_nil(xs: List)` | Specification-only ghost functions and inductive proof lemmas |
| `@no_alloc fn dot(a: Array[F64], b: Array[F64]) -> F64` | [Zero-heap-allocation verification](../../guide/no-alloc/) |

See [SPECIFICATION.md](https://github.com/ks250206/shiki-lang/blob/main/SPECIFICATION.md) for the complete specification, and run `shiki doctor` ([CLI Reference](../cli/)) to inspect available features in your build.
