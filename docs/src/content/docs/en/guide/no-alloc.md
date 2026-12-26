---
title: Allocation-Free Functions
description: "@no_alloc lets the type checker prove that a function never creates a new string, array or other heap value on any path."
---

A function called from an inner numeric loop slows down when every call allocates. [Profiling](../../../guide/profile/) measures the inputs you ran; `@no_alloc` makes the type checker prove that no execution path allocates.

## Marking a Kernel

<!-- shiki-guide performance: Keep heap allocations out of a loop -->

Use `@no_alloc` to catch possible heap allocations during type checking. Here `dot` only reads the arrays it receives. The caller can still allocate the input arrays.

```shiki
@no_alloc
pub fn dot(a: Array[F64], b: Array[F64]) -> F64
  requires a.len() == b.len()
{
  let mut s = 0.0
  for i in 0..<a.len() {
    s += a[i] * b[i]
  }
  s
}

// Callees without the attribute are inferred from their bodies.
fn square(x: F64) -> F64 { x * x }

@no_alloc
fn norm(xs: Array[F64]) -> F64 {
  let mut m = 0.0
  for x in xs { m = m.max(x.abs()) }
  square(m).sqrt()
}

fn main() effects { Console } {
  println(dot([1.0, 2.0], [3.0, 4.0]))
  println(norm([-3.0, 2.0]))
}
```

```text title="Output"
11
3
```

The body may use:

- Scalar arithmetic on integers, floats, booleans and characters, and scalar built-in methods such as `x.abs()`, `a.max(b)` and `n.to_f64()`
- Arithmetic, comparison and compound assignment of `Quantity[F64, U]`, and its scalar methods such as `value()` and `powi(2)` ([ADR 0206](https://github.com/ks250206/shiki-lang/blob/main/specification/0206-lossless-widening-and-quantity-no-alloc.md)); complex numbers and tensors count as allocations
- Reads of variables, fields and array elements, and returning or passing on a received string or array unchanged
- `if`, `match`, `while`, `loop`, `for i in 0..<n` and `for x in xs` (`xs` an array or a view)
- Built-in methods that read an existing value and return a scalar, such as `len`, `is_empty` and `is_some`
- Calls of allocation-free functions and methods, including recursion
- Creating, narrowing and trimming the views `Slice[T]` and `StrView` (`as_slice`, `as_view`, `view`, `trim`), and a view's index, `len`, `contains`, `starts_with` and `ends_with` ([Zero-Copy Views & local](../local-views/))

## Rejected Operations

This function concatenates strings, so `shiki check`, `shiki run` and `shiki build` all reject it at the same place:

```text
@no_alloc
fn label(name: String, n: Int) -> String { name + n.to_string() }
```

```text
error[SHK-T014]: @no_alloc function 'label' may allocate: string concatenation allocates a new String
```

Creating strings or arrays (literals, concatenation, `format`, `push`, `concat`), constructing structs, tuples, `Some`, `Ok` and `Err`, creating closures, assigning array elements (a shared array needs a copy), host calls such as `print`, and calls of function values all count as allocations. When a callee allocates, the error at the call shows the path to the allocation and its reason:

```text
error[SHK-T014]: @no_alloc function 'f' calls 'middle', which may allocate (through 'middle' -> 'helper'): 'Int.to_string' builds a new String
```

## Reporting Failure

Traps such as out-of-bounds indexes, division by zero and failed `requires` or `assert` stop the program, so their messages do not count. `Err("...")` and `None` are ordinary return values and are rejected even on rare paths. State failures as `requires`, or return a sentinel such as NaN or `-1`, and leave building a `Result` to the caller.

## Calls Through Traits

Calls through a bound or a trait object pick the implementation at run time. Marking the trait method declaration `@no_alloc` allows such calls, and in exchange every implementation must be `@no_alloc` too.

```shiki
trait Shape {
  @no_alloc
  fn area(self: Self) -> F64
}

struct Circle { r: F64 }

impl Shape for Circle {
  @no_alloc
  fn area(self: Self) -> F64 { 3.0 * self.r * self.r }
}

@no_alloc
fn total[T: Shape](a: T, b: T) -> F64 { a.area() + b.area() }

@no_alloc
fn one(s: dyn Shape) -> F64 { s.area() }

fn main() effects { Console } {
  println(total(Circle { r: 1.0 }, Circle { r: 2.0 }))
  println(one(Circle { r: 1.0 }))
}
```

```text title="Output"
15
3
```

Converting a value to a trait object (for example returning a concrete value from a function that returns `dyn Shape`) boxes it and is rejected. In the standard library, `Matrix.row_count`, `Matrix.frobenius_norm` and others in `std.linalg`, and polynomial evaluation in `std.signal`, are `@no_alloc`. See [ADR 0106](https://github.com/ks250206/shiki-lang/blob/main/specification/0106-no-alloc.md) for the full rules.

## Core IR Dead-Allocation Elimination and Pass Control

`@no_alloc` is enforced during static type checking before Core IR lowering and optimization, so an unused allocation inside an `@no_alloc` function is still rejected with `SHK-T014` regardless of which optimizer passes are enabled.

In ordinary functions without `@no_alloc`, the Core IR optimizer ([ADR 0276](https://github.com/ks250206/shiki-lang/blob/main/specification/0276-core-ir-pass-manager-const-fold-and-dce.md), [ADR 0282](https://github.com/ks250206/shiki-lang/blob/main/specification/0282-core-ir-iterator-fusion-and-bounds-check-elimination.md), [ADR 0284](https://github.com/ks250206/shiki-lang/blob/main/specification/0284-escape-analysis-and-closure-environment-elision.md)) runs `ir::verify` before and after each pass (`inline`, `tail-rec`, `iterator-fusion`, `bounds-check-elim`, `const-fold`, `unreachable-blocks`, `escape-analysis`, `dead-value-elim`). `dead-value-elim` removes unused `Total` instructions and unused `MayTrap(Resource)` allocations (`Record`, `Variant`, `Array`, `Push`, `Concat`, `Own`, `Environment`, `Closure`, `MakeDyn`), reducing `resource_alloc_ops` and generated Core IR byte size while preserving cleanup handlers (`defer` / `errdefer`), every `MayTrap(Semantic)` check (`SHK-R001`, `SHK-R002`, `SHK-R007`, and call divergence/`SHK-R005`), and every `Effectful` operation, without pre-empting exceptions in untaken branches. Individual passes can be disabled via `SHIKI_OPT_DISABLE` (for example `SHIKI_OPT_DISABLE=iterator-fusion,bounds-check-elim`, `SHIKI_OPT_DISABLE=const-fold,dce`, or `SHIKI_OPT_DISABLE=all`) on `shiki run` and `shiki build --target core-ir` when comparing allocation counts, IR size, and execution time ([Profiling](../../../guide/profile/)).

[`inline` and `tail-rec`](https://github.com/ks250206/shiki-lang/blob/main/specification/0281-core-ir-inlining-and-tail-recursion.md) run first. The former expands small straight-line leaf calls from root functions. The latter reuses a VM frame for selected countdowns while counting logical calls for depth errors and backtraces. Both skip callees with cleanup handlers or contract traps. Compare with `SHIKI_OPT_DISABLE=inline,tail-rec` (`tco` also names `tail-rec`). The `call_ops` metric counts physical IR call sites, not executed calls.

## Intermediate arrays and bounds checks

For example, Core can evaluate `a.iter().map(fn(x:Int){x}).collect().iter().filter(fn(x:Int){x>0}).collect()` in one traversal when only the second traversal uses the first array and both functions are proven free of effects and failures. The final array still allocates and the `@no_alloc` verdict stays the same. Reading the intermediate array elsewhere or introducing possible division by zero preserves the evaluation order of the two calls to `collect()`.

When the body of `for i in 0..<a.len()` reads `a[i]` from the same array or slice, the VM can skip redundant bounds validation if it proves the range. Compare runs with `SHIKI_OPT_DISABLE=iterator-fusion` (alias `fusion`) or `SHIKI_OPT_DISABLE=bounds-check-elim` (alias `bce`). Use `SHIKI_OPT_DISABLE=fusion,bce` to disable both. [ADR 0282](https://github.com/ks250206/shiki-lang/blob/main/specification/0282-core-ir-iterator-fusion-and-bounds-check-elimination.md) gives the eligibility rules and measurement procedure.

Native JIT and AOT (`shiki build --target native`) recompute the same proof for each function of the final verified Core. A proven `a[i]` omits only the out-of-range comparison and its diagnostic branch. Slice offsets and element widths are handled as before. The loop increment `i + 1` skips its overflow check only when it runs after a strict `i < a.len()` test against the same sequence. Inclusive ranges such as `0..=a.len()`, negative starts, the length of another array, string bytes, `view` and element updates stay checked, with the same `SHK-R007` or `SHK-R001` and location. For AOT, set `SHIKI_OPT_DISABLE=bce` at build time to generate code that keeps these checks.

## Eliminating local closure environments

Suppose a function defines `let scale = fn(x: Int) { x * factor + bias }` and uses it only as `scale(i)` in a loop. When the target is unique and every capture is an `Int`, `Bool` or `Unit`, the Core VM and native JIT/AOT can pass the values from capture time directly as arguments. This removes the environment allocation.

Returning the closure, storing it in an array, passing it to another function or merging it across branches keeps the environment. The `@no_alloc` check is unchanged. For comparison, set `SHIKI_OPT_DISABLE=escape-analysis` or `SHIKI_OPT_DISABLE=escape` when running the program (when building for AOT). Set `SHIKI_NATIVE_COUNTS=1` at execution time to see native allocation and release counts. See [ADR 0284](https://github.com/ks250206/shiki-lang/blob/main/specification/0284-escape-analysis-and-closure-environment-elision.md) for reproduction steps.

## Reducing Native Reference Counts

Native JIT and development AOT can transfer an array reference to the next block of a branch or loop without incrementing and decrementing its count when that path has no further use for the source slot. Last use alone cannot prove that an array is safe to mutate in place. For example, if you read `v` after `let v = a.view(0, 2)` and `a.push(9)`, the view still holds the original array. Push and element updates check the owner count at runtime and copy shared arrays. The `@no_alloc` check stays the same.

For comparison, set `SHIKI_OPT_DISABLE=rc-elision` when running the JIT or building the AOT executable. Set `SHIKI_NATIVE_COUNTS=1` at execution time to print allocations, frees, increments and decrements to stderr. A loop that already reuses its array buffer can perform fewer reference count operations with the same allocation count. See [ADR 0287](https://github.com/ks250206/shiki-lang/blob/main/specification/0287-reference-count-operation-elision.md) for measurements.

When `match` takes apart the last reference to an enum or struct value, and that arm builds a value with the same number of fields, native code builds the new value in the old storage. A tree update such as `Node(l, k, r) => Node(update(l), k, r)` then allocates nothing for nodes that are not shared. A value that another variable still refers to is never changed: the new value is allocated. To compare, set `SHIKI_OPT_DISABLE=reuse` in the same way. With `SHIKI_NATIVE_COUNTS=full`, `reuse_hit_count` is the number of values built in place and `reuse_shared_count` the number allocated because the old value was shared. [ADR 0348](https://github.com/ks250206/shiki-lang/blob/main/specification/0348-liveness-and-ownership.md) lists the conditions.

## Native `Option` / `Result` Representations and SIMD

On the Cranelift Native targets (`shiki run --target jit`, `shiki test --target jit`, and `shiki build --target native --pipeline core`), `Option` / `Result` representation optimization (`option-repr`, [ADR 0285](https://github.com/ks250206/shiki-lang/blob/main/specification/0285-native-option-result-representation-and-simd-evaluation.md)) is enabled by default. Scalar `Option[Int]`, `Option[Bool]`, and `Result[Int, Int]`, single-level non-null heap `Option[String]`, `Option[Array[T]]`, and struct `Option` values (null-pointer niche: `None` is a null pointer and `Some(x)` is `x`'s own pointer, so no tag is stored and `match` tests the pointer for null), and mixed `Result[Int, String]` values elide the outer `Option` / `Result` heap box, while nested `Option[Option[T]]` stays boxed to distinguish `None` from `Some(None)` (the static `@no_alloc` type-checking rules remain target-independent and unchanged). By contrast, the Cranelift `I64X2` sequence-reduction vectorization candidate (`simd`) is disabled by default because 40-byte `Slot` strided loads and software sequential signed-overflow checking (`SHK-R001`) do not outperform scalar CLIF. Individual Native passes can be toggled via `SHIKI_NATIVE_OPT_DISABLE` (for example `SHIKI_NATIVE_OPT_DISABLE=option-repr` or `SHIKI_NATIVE_OPT_DISABLE=all`) and `SHIKI_NATIVE_OPT_ENABLE` (for example `SHIKI_NATIVE_OPT_ENABLE=simd`), and inspected alongside `SHIKI_NATIVE_COUNTS=1`.
