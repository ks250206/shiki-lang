---
title: Syntax Quick Reference
description: Concise grammar and construct reference for Shiki Edition 2026.
---

## Declarations

| Construct | Syntax |
| :--- | :--- |
| Module & Imports | `module a.b`, `import std.http`, `import std.numpy as np`, `import a.b.{X, y}`, `pub import a.b.{X}` |
| Visibility | *(private)*, `pub(pkg)` (package-internal), `pub` (public) |
| Functions | `[pub \| pub(pkg)] [@no_alloc] [async] fn name[T: Bound]([local] x: T) -> R effects { ... } { ... }` |
| Structs & Newtypes | `pub struct Point { pub x: F64 = 0.0, y: F64 }`, `pub newtype Port = Int where self >= 1 && self <= 65535` |
| Enums | `pub enum Msg { Ping, Data(Array[U8]), Err { code: Int, text: String } }` |
| Traits & Associated Consts | `pub trait Lim: Base { const MAX: Int; type Item; fn check(self: Self) -> Bool }`, `trait Holder[T: Eq] { fn map[U: Clone](self: Self, x: U) -> U }` |
| Impls & Blanket Impls | `impl Type { ... }`, `impl Trait for Type { ... }`, `impl[T: Show] Banner for T { ... }`, `impl Show for Box[Int] { ... }` |
| Constants & Macros | `pub const LIMIT: Int = 1024`, `pub(pkg) macro twice(x: Int) -> Int { x + x }` |
| Effects & Contracts | `effect Log(msg: String)`, `requires cond`, `ensures cond`, `decreases expr`, `invariant cond` |
| Tests | `@test fn my_test() { assert 1 + 1 == 2 }` |

## Expressions & Control Flow

- Immutable binding: `let x = 10` · Mutable binding: `let mut x = 10`
- Non-escaping bindings: `fn len(local v: StrView) -> Int`, `let local w = v.trim()`, `let local mut rest = w` ([Zero-copy views and `local`](../../guide/local-views/))
- Callback contracts (Stage 2): `local f: fn(Int) -> Int` may borrow outer handles, `local once f: fn() -> Int` runs exactly once and may consume them ([Borrowing in callbacks](../../guide/local-views/#borrowing-outer-handles-in-callbacks-and-use---stage-2))
- Values that must be consumed exactly once (Stage 2): `linear struct Tx { id: Int }`, `linear enum` ([`linear` types](../../guide/errors/#linear-types-cleanup-you-cannot-forget-stage-2))
- One-shot nominal wrappers and standard prelude wrappers (Stage 2): `affine newtype Nonce = String where self.len() > 0`, `linear newtype Token[T] = T`, `Oneshot[T]`, `MustConsume[T]` ([`affine newtype` and `Oneshot[T]`](../../guide/errors/#affine-newtype-linear-newtype-and-oneshott-stage-2))
- Zero-copy views: `xs.as_slice()`, `xs.view(1, 3)` (`Slice[T]`), `s.as_view()`, `s.view(0, 5)` (`StrView`)
- Branches: `if cond { a } else { b }`, `if let Some(v) = opt { ... }`, `let Some(v) = opt else { return }`
- Simultaneous assignment: `(a, b) = (b, a)`, `(xs[i], xs[j]) = (xs[j], xs[i])` ([Array syntax](../../guide/values/#slices-spreads-and-swaps))
- Slices & spreads: `xs[1..<3]`, `xs[0..=2]`, `xs[1..]`, `xs[..<2]`, `xs[..=2]`, `[0, ..xs, 3]`
- Loops: `for i in 0..<n { ... }`, `for x in items { ... }`, `while cond { ... }`, `loop { break value }`
- Pattern matching & predicates: `match expr { .Variant(x) => ..., "Bearer " .. tok => ..., _ => ... }`, `expr is .Pending | .Running`
- Chained comparisons & membership: `0 <= i < n`, `c in 'a'..='z'`, `role in [.Admin, .Editor]`
- Optional chaining, coalescing & error propagation: `user?.profile?.name ?? "guest"`, `expr?`, `await task`, `async fn(x) effects { Async } { ... }`
- Pipelines, cleanup & callbacks: `x |> f() |> g(1, _)`, `defer { ... }`, `errdefer { ... }`, `use x <- with_res(arg)`
- Compile-time evaluation: `comptime { pure_fn(LIMIT) }` (pure functions, structs, tuples, fixed-width ints, arrays)
- Closures: `fn(x: Int) -> Int { x + 1 }`, `fn(x) { x + 1 }`
- Struct defaults & update: `Config { port: 9000, .. }`, `Config { tls: true, ..base }`
