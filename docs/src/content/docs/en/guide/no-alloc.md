---
title: Allocation-Free Functions
description: "@no_alloc lets the type checker prove that a function never creates a new string, array or other heap value on any path."
---

A function called from an inner numeric loop slows down when every call allocates. [Profiling](../../../guide/profile/) measures the inputs you ran; `@no_alloc` makes the type checker prove that no execution path allocates.

## Marking a Kernel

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
