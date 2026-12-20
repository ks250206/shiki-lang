# ADR 0328 — Portable explicit SIMD types `Simd[T, N]`

Decision for #452 (Phase 8.3).

## Decision

Add the built-in value type `Simd[T, N]`. It holds `N` lanes of `T`. `T` is
one of `F32`, `F64`, `I8`, `I16`, `I32`, `I64`, `U8`, `U16`, `U32`, `U64`,
`Int` or `Bool`. `Bool` lanes are masks. `N` is a power of two from 1 to 64,
given as an integer literal or a `const`. Any other lane type or count is
`SHK-T002`. A `Simd` value is a `Copy`, `Send` and `Sync` value. It compares
with `==` and prints like an array.

| Group | Surface |
| --- | --- |
| Create | `Simd.iota[T, N]()` (numeric lanes from 0 through N − 1), `Simd.splat(x)`, `Simd.load(xs, offset)`, `Simd.from_array(xs) -> Result[Simd[T, N], String]` |
| Write back | `v.store(xs, offset)`, `Simd.store(xs, offset, v)` return the array |
| Read | `v[i]`, `v.len()`, `v.to_array()`, `v.replace(i, x)` |
| Arithmetic | `+ - * /`, unary `-`, `fma`, `min`, `max`, `abs`, `sqrt` (signed or float lanes for `-` and `abs`, float lanes for `sqrt`) |
| Compare | `lanes_eq`, `lanes_ne`, `lanes_lt`, `lanes_le`, `lanes_gt`, `lanes_ge` return `Simd[Bool, N]` |
| Masks | `and`, `or`, `xor`, `not`, `any`, `all`, `Simd.select(mask, a, b)` |
| Reduce | `reduce_add`, `reduce_mul`, `reduce_min`, `reduce_max` |

The lane type and count come from an annotation, from inference, or from
explicit arguments: `Simd.splat[F32, 8](x)`. `v op= w` works on variables.
Lanes do not mix with scalars. Write `v * Simd.splat(2.0)`, not `v * 2.0`.
Mask logic uses methods because the language has no bitwise operator traits.

## Semantics

Each lane follows the scalar semantics of its type. Integer lanes trap on
overflow (`SHK-R001`) and division by zero (`SHK-R002`). `load` and `store`
out of bounds are `SHK-R007`. `F32` lanes compute in `F64` and round once, and
arithmetic NaN is the canonical NaN.

`fma(b, c)` is `a * b + c` with two roundings. A fused multiply-add rounds
once, but not every CPU and JavaScript engine has one, and a C compiler may
contract or split it. Two roundings give the same bits everywhere. The C
kernels disable contraction in the source shared by AOT and JIT builds.
Reductions fold left to right from lane 0, so a float reduction is the
scalar loop. `min` and `max` follow the scalar methods. A NaN operand of
`F64.min` gives the other operand.
`==` compares lane by lane, so a vector with a NaN lane is not equal to
itself on any target.

`store` returns the array. When nothing else shares the array, the lanes are
written in place.

## Implementation

`Simd` needs no change to the frozen Stage 0 parser or checker (ADR 0310) and
none to the self-hosted compiler. Stage 2 reports an unknown name and hands
the program to the host, as for other host-only features. After linking, the
host (`crates/shiki-interpreter/src/simd.rs`) normalizes the program in two
passes:

1. It adds a generic `struct Simd[T, const N: Nat]` with operator trait impls
   and method signatures (`simd_stub.shiki`), and runs the frozen checker.
   This types every operation and checks the lane count.
2. It removes the stub, erases `Simd[T, N]` to `Array[T]`, and rewrites each
   operation as a call to a kernel such as `#simd_fma_F64`. The host parses
   the required kernels as ordinary Shiki functions in `<simd>`, then renames
   their declarations to match the generated calls. The internal `#simd_`
   prefix cannot occur in source identifiers, so user functions keep their
   own signatures and bodies.

Every backend therefore receives an ordinary program. Backends accelerate
the kernels by name and keep the Shiki body as the reference:

- The interpreter computes `F64`, `Int` and `F32` lanes and the generic
  moves in Rust loops over the array buffer. It runs the Shiki body for other
  lanes and for every trap, so the diagnostic is the reference one.
- The native backend replaces the body of an `F64`, `Int`, `I64` or `Bool`
  kernel with a call to `shiki_rt_simd` in the C runtime (`simd.c`). The C
  runtime runs the lanes in fixed-width chunks over packed buffers, which
  the C compiler vectorizes (SSE2 on x86-64, NEON on arm64). It hands
  integer overflow, bounds failures and other layouts back to the Shiki body.
- JIT and Wasm-GC lower the kernels through Core IR like any function. The
  `Int` kernels of `min`, `max` and `abs` compare instead of calling the
  methods, which Core does not have. Core
  has no `F32` or fixed-width integers, so these lanes are `SHK-B001` there,
  as their scalar programs are.
- WASI and JavaScript run the kernels as ordinary functions.

## Evidence

`crates/shiki-cli/tests/portable_simd.rs` runs every lane type on the
interpreter, native, WASI and JavaScript, and `F64`, `Int` and `Bool` lanes
on all six targets including JIT and Wasm-GC, and compares the bytes. It
checks that the traps are the same on all six targets, and the `SHK-T002` and
`SHK-T001` diagnostics. The guide test runs the documentation examples.

Benchmark: `benchmarks/simd`, a dot product of two 4,096-element `F64`
arrays, repeated 2,000 times. Every program prints `16380625`. Native
executables built with `shiki build --target native`, AMD Ryzen 7 8745H
(x86-64), GCC 15.2, wall time of the median of three runs.

| Program | Native | Interpreter |
| --- | ---: | ---: |
| `dot_scalar` (scalar loop) | 0.79 s | 0.11 s |
| `dot_simd_f64x4` (`Simd[F64, 4]`) | 0.96 s | 1.66 s |
| `dot_simd_f64x8` (`Simd[F64, 8]`) | 0.55 s | 0.85 s |
| `dot_simd_f64x16` (`Simd[F64, 16]`) | 0.34 s | 0.44 s |
| `dot_simd_f64x64` (`Simd[F64, 64]`) | 0.19 s | 0.13 s |
| `dot_simd_f32x8` (`Simd[F32, 8]`) | 1.20 s | 1.21 s |

Each lane operation is a runtime call that allocates its result. With 4 lanes
that cost exceeds the work, and the native vector is slower than the native
scalar loop. From 8 lanes the packed loops win: 1.4 times faster at 8 lanes,
2.3 times at 16 and 4.2 times at 64. The interpreter already runs the scalar
loop on its packed fast path, so it gains only from wide vectors. Native
`F32` lanes use the bundled runtime, because native Core has no `F32`.

## Limits

- `Simd[F32, 8].splat(x)` is not accepted. Use an annotation or
  `Simd.splat[F32, 8](x)`.
- Lanes do not mix with scalars, and masks have no operators.
- `xs[i] += v` on an array of `Simd` values is rejected. Assign
  `xs[i] = xs[i] + v`.
- A `@no_alloc` function cannot create `Simd` values, which are arrays at
  run time.
- A lane trap is reported in `<simd>`. The caller appears in the backtrace.
- A program that declares its own `Simd` keeps it.
